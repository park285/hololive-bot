package orchestration

import (
	"context"
	"log/slog"

	"github.com/jackc/pgx/v5/pgxpool"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging/formatter"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers"
	alarmcmd "github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/alarm"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/info"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/render"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/collabmembers"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/emoticon"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/livequery"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/matcher"
	"github.com/kapu/hololive-shared/pkg/domain"
)

type commandInitView struct {
	holodex               domain.StreamProvider
	pool                  *pgxpool.Pool
	schedulePosters       handlercore.SchedulePosterReader
	alarm                 handlercore.AlarmService
	eventGrades           handlers.EventGradeRegistrar
	matcher               *matcher.Matcher
	membersData           domain.MemberDataProvider
	formatter             *formatter.ResponseFormatter
	sendMessage           func(ctx context.Context, room, message string) error
	sendImage             func(ctx context.Context, room string, imageData []byte) error
	sendTextFile          func(ctx context.Context, room, fileName, text string) error
	sendImages            func(ctx context.Context, room string, images [][]byte) error
	sendError             func(ctx context.Context, room, message string) error
	logger                *slog.Logger
	memberRepository      handlercore.CelebrationCalendarFinder
	calendarImageRenderer handlercore.CalendarImageRenderer
	scheduleCards         handlercore.ScheduleCardRenderer
	emoticonDir           string
}

func (b *Bot) commandInitView(deps *Dependencies, calendarFinder handlercore.CelebrationCalendarFinder, schedulePosters handlercore.SchedulePosterReader) commandInitView {
	return commandInitView{
		holodex:               deps.Holodex,
		pool:                  b.postgres.GetPool(),
		schedulePosters:       schedulePosters,
		alarm:                 deps.Alarm,
		eventGrades:           deps.EventGrades,
		matcher:               deps.Matcher,
		membersData:           deps.MembersData,
		formatter:             b.formatter,
		sendMessage:           b.sendMessage,
		sendImage:             b.sendImage,
		sendTextFile:          b.transport.SendTextFile,
		sendImages:            b.sendImages,
		sendError:             b.sendError,
		logger:                b.logger,
		memberRepository:      calendarFinder,
		calendarImageRenderer: b.calendarImageRenderer,
		scheduleCards:         b.scheduleCardRenderer,
		emoticonDir:           deps.EmoticonDir,
	}
}

func (v *commandInitView) toCommandDependencies() *handlercore.Dependencies {
	return &handlercore.Dependencies{
		Holodex:             v.holodex,
		LiveQuery:           livequery.New(v.pool),
		CollabMembers:       collabmembers.New(v.pool, v.membersData),
		Alarm:               v.alarm,
		Matcher:             v.matcher,
		BroadcastHistory:    handlers.NewPgBroadcastHistoryRepository(v.pool),
		ThumbnailDownloader: handlers.NewYouTubeThumbnailDownloader(nil),
		MembersData:         v.membersData,
		Formatter:           v.formatter,
		HelpImageProvider:   render.NewHelpCardProvider(),
		SchedulePosters:     v.schedulePosters,
		ScheduleCards:       v.scheduleCards,
		Emoticons:           emoticon.NewStore(v.emoticonDir),
		SendMessage:         v.sendMessage,
		SendImage:           v.sendImage,
		SendTextFile:        v.sendTextFile,
		SendImages:          v.sendImages,
		SendError:           v.sendError,
		Logger:              v.logger,
	}
}

type checkedCommand struct {
	handlercore.Command

	CheckDependencies func() error
}

func checked[P botcommand.Params](handler interface {
	handlercore.Handler[P]
	CheckDependencies() error
},
) checkedCommand {
	return checkedCommand{Command: handlercore.Bind(handler), CheckDependencies: handler.CheckDependencies}
}

func (v *commandInitView) buildCommands(deps *handlercore.Dependencies) []checkedCommand {
	return []checkedCommand{
		checked(handlers.NewHelpCommand(deps)),
		checked(handlers.NewLiveCommand(deps)),
		checked(handlers.NewUpcomingCommand(deps)),
		checked(handlers.NewScheduleCommand(deps)),
		checked(handlers.NewSchedulePosterCommand(deps)),
		checked(handlers.NewEventGradeCommand(deps, v.eventGrades)),
		checked(alarmcmd.NewAlarmCommand(deps)),
		checked(info.NewMemberInfoCommand(deps)),
		checked(handlers.NewBroadcastHistoryCommand(deps)),
		checked(handlers.NewBroadcastThumbnailCommand(deps)),
		checked(handlers.NewBroadcastTimeCommand(deps)),
		checked(handlers.NewCalendarCommand(deps, v.memberRepository, v.calendarImageRenderer)),
		checked(handlers.NewEmoticonCommand(deps)),
	}
}
