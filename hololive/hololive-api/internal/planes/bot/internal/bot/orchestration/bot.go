package orchestration

import (
	"context"
	"fmt"
	"log/slog"

	"github.com/park285/shared-go/core/stringutil"

	messagingadapter "github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging/formatter"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/bot/orchestration/ingress"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/bot/orchestration/lifecycle"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/bot/orchestration/orchcmd"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/bot/orchestration/transport"
	command "github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/render"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/sharedcache"
	"github.com/kapu/hololive-api/internal/service/acl"
	"github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-shared/pkg/service/database"
	"github.com/kapu/hololive-shared/pkg/service/kakaoroom"
	"github.com/kapu/hololive-shared/pkg/service/messagestrings"
)

type Bot struct {
	irisBaseURL           string
	logger                *slog.Logger
	irisClient            BotIrisClient
	messageAdapter        *messagingadapter.MessageAdapter
	formatter             *formatter.ResponseFormatter
	messageStrings        *messagestrings.Store
	markdownReplies       bool
	cache                 BotCache
	postgres              database.Client
	acl                   *acl.Service
	calendarImageRenderer handlercore.CalendarImageRenderer
	scheduleCardRenderer  handlercore.ScheduleCardRenderer
	selfSender            string
	ingress               *ingress.MessageIngress
	commandExecutor       *orchcmd.CommandRouter
	transport             *transport.CommandTransport
	lifecycle             *lifecycle.BotLifecycle
	rooms                 *kakaoroom.Catalog
	scheduleNotices       *command.SchedulePosterNotifier
	cardPrerender         *command.CardPrerenderer
}

func NewBot(deps *Dependencies) (*Bot, error) {
	if err := validateBotDependencies(deps); err != nil {
		return nil, err
	}

	sharedCache := sharedcache.NewValkeyStore(deps.Cache)
	calendarFinder := command.NewCachedCelebrationCalendarFinder(deps.MemberRepository, sharedCache, deps.CalendarEntryCacheTTL)

	bot := &Bot{
		irisBaseURL:     deps.IrisBaseURL,
		logger:          deps.Logger,
		irisClient:      deps.Client,
		messageAdapter:  deps.MessageAdapter,
		formatter:       deps.Formatter,
		messageStrings:  deps.MessageStrings,
		markdownReplies: deps.MarkdownReplies,
		cache:           deps.Cache,
		postgres:        deps.Postgres,
		acl:             deps.ACL,
		selfSender:      stringutil.Normalize(deps.BotSelfUser),
	}
	bot.initImageRenderers(sharedCache, deps.MessageStrings)

	bot.rooms = kakaoroom.New(bot.postgres.GetPool(), kakaoroom.NewIrisLister(bot.irisClient), bot.logger)

	bot.transport = transport.NewCommandTransport(
		deps.ReplyOutbox,
		bot.formatter,
		transport.WithMarkdownReplies(bot.markdownReplies),
		transport.WithRoomChatLookup(bot.rooms),
	)
	bot.ingress = ingress.NewMessageIngress(bot.messageAdapter, bot.acl, bot.logger, bot.selfSender, ingress.WithRoomObserver(bot.rooms))
	bot.lifecycle = lifecycle.NewBotLifecycle(bot.logger, bot.cache, bot.irisClient, bot.irisBaseURL)

	if err := bot.initializeCommands(deps, calendarFinder); err != nil {
		return nil, err
	}

	return bot, nil
}

func (b *Bot) initImageRenderers(sharedCache sharedcache.Store, strings *messagestrings.Store) {
	b.calendarImageRenderer = render.NewCalendarCardRenderer(render.WithCalendarImageCache(sharedCache), render.WithCalendarStrings(strings))
	b.scheduleCardRenderer = render.NewScheduleCardRenderer(sharedCache)
}

func (b *Bot) initializeCommands(deps *Dependencies, calendarFinder handlercore.CelebrationCalendarFinder) error {
	registry := command.NewRegistry()

	schedulePosters, err := scheduleposter.NewStore(b.postgres.GetPool())
	if err != nil {
		return fmt.Errorf("initialize schedule poster store: %w", err)
	}

	view := b.commandInitView(deps, calendarFinder, schedulePosters)
	commandDeps := view.toCommandDependencies()

	for _, cmd := range view.buildCommands(commandDeps) {
		if err := cmd.CheckDependencies(); err != nil {
			return fmt.Errorf("initialize command %s: %w", cmd.Name(), err)
		}

		registry.Register(cmd)
	}

	b.scheduleNotices = command.NewSchedulePosterNotifier(commandDeps, schedulePosters, deps.ScheduleRooms)
	if err := b.scheduleNotices.CheckDependencies(); err != nil {
		return fmt.Errorf("initialize schedule poster notifier: %w", err)
	}

	b.cardPrerender = command.NewCardPrerenderer(
		calendarFinder,
		b.calendarImageRenderer,
		deps.MembersData,
		schedulePosters,
		b.scheduleCardRenderer,
		b.logger,
	)

	b.commandExecutor = orchcmd.NewCommandRouter(registry, b.logger, b.sendMessage, b.messageStrings, b.cache)
	b.logger.Info("Commands initialized", slog.Int("count", registry.Count()))

	return nil
}

func (b *Bot) Start(ctx context.Context) error {
	if err := b.lifecycle.Start(ctx); err != nil {
		return fmt.Errorf("start: %w", err)
	}

	return nil
}

func (b *Bot) RunScheduleNotices(ctx context.Context) {
	b.scheduleNotices.Run(ctx)
}

func (b *Bot) RunCardPrerender(ctx context.Context) {
	b.cardPrerender.Run(ctx)
}

func (b *Bot) TriggerCardPrerender() {
	if b == nil || b.cardPrerender == nil {
		return
	}

	b.cardPrerender.Trigger()
}

func (b *Bot) MarkScheduleChannelDirty(channelID string) {
	if b == nil || b.cardPrerender == nil {
		return
	}

	b.cardPrerender.MarkScheduleChannelDirty(channelID)
}

func (b *Bot) MarkScheduleMemberDirty(memberID int) {
	if b == nil || b.cardPrerender == nil {
		return
	}

	b.cardPrerender.MarkScheduleMemberDirty(memberID)
}

func (b *Bot) MarkMemberProfileDirty(memberID int, channelIDs ...string) {
	if b == nil || b.cardPrerender == nil {
		return
	}

	b.cardPrerender.MarkMemberProfileDirty(memberID, channelIDs...)
}

func (b *Bot) MarkCalendarMonthDirty(year, month int) {
	if b == nil || b.cardPrerender == nil {
		return
	}

	b.cardPrerender.MarkCalendarMonthDirty(year, month)
}

func (b *Bot) Shutdown(ctx context.Context) error {
	if err := b.lifecycle.Shutdown(ctx); err != nil {
		return fmt.Errorf("shutdown: %w", err)
	}

	return nil
}
