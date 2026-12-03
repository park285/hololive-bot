package handlers

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"slices"
	"strings"
	"time"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/bot/orchestration/transport"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
	handlercore "github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/render/schedulecard"
	"github.com/kapu/hololive-api/internal/service/scheduleposter"
	"github.com/kapu/hololive-api/internal/service/scheduleposter/cardtemplate"
	"github.com/kapu/hololive-shared/pkg/domain"
)

var schedulePosterZone = time.FixedZone("JST", 9*60*60)

const scheduleCardContentType = "image/jpeg"

type SchedulePosterCommand struct {
	handlercore.BaseCommand

	now func() time.Time
}

func NewSchedulePosterCommand(deps *handlercore.Dependencies) *SchedulePosterCommand {
	return &SchedulePosterCommand{BaseCommand: handlercore.NewBaseCommand(deps), now: time.Now}
}

func (c *SchedulePosterCommand) Name() string {
	return "schedule_poster"
}

func (c *SchedulePosterCommand) Description() string {
	return "멤버 주간 일정 포스터 조회"
}

func (c *SchedulePosterCommand) Execute(ctx context.Context, cmdCtx *botcommand.CommandContext, params botcommand.SchedulePosterParams) error {
	room := cmdCtx.Room

	if params.Member == "" {
		return c.replyError(ctx, room, messaging.ErrSchedulePosterNeedMemberName)
	}

	group, err := c.Deps().Matcher.FindGroup(ctx, params.Member)
	if err != nil {
		return fmt.Errorf("find group: %w", err)
	}

	members := group.Members
	if len(members) == 0 {
		member, err := handlercore.FindActiveMemberProfile(ctx, c.Deps(), room, params.Member, "스케쥴")
		if memberLookupHandled(err) {
			return nil
		}

		if err != nil {
			return fmt.Errorf("find member: %w", err)
		}

		if member == nil {
			return nil
		}

		members = []*domain.Member{member}
	}

	return c.replySchedules(ctx, room, members)
}

type memberSchedule struct {
	member   *domain.Member
	schedule scheduleposter.PublishedSchedule
	template cardtemplate.ID
}

func (c *SchedulePosterCommand) replySchedules(ctx context.Context, room string, members []*domain.Member) error {
	now := c.now().In(schedulePosterZone)
	day := time.Date(now.Year(), now.Month(), now.Day(), 0, 0, 0, 0, time.UTC)
	published := make([]memberSchedule, 0, len(members))

	for _, member := range members {
		schedule, template, found, err := c.Deps().SchedulePosters.PublishedMemberRows(ctx, member.ID, member.ChannelID, day)
		if err != nil {
			c.Deps().Logger.Error("Failed to load schedule poster", slog.String("channel_id", member.ChannelID), slog.Any("error", err))

			return c.replyError(ctx, room, messaging.ErrSchedulePosterQueryFailed)
		}

		if found {
			published = append(published, memberSchedule{member: member, schedule: schedule, template: template})
		}
	}

	if len(published) == 0 {
		text := c.Deps().Formatter.SchedulePosterNotFound()
		if text == "" {
			return errors.New("send schedule poster not found: message_strings misc/schedule_poster_not_found has no text")
		}

		return c.reply(ctx, room, text)
	}

	replies := make([]scheduleReply, 0, len(published))

	for i := range published {
		item := &published[i]

		reply, err := renderScheduleReply(ctx, c.Deps(), item.member, &item.schedule, item.template, nil)
		if err != nil {
			return err
		}

		replies = append(replies, reply)
	}

	return sendScheduleReplies(ctx, c.Deps(), room, replies)
}

func sendScheduleReplies(ctx context.Context, deps *handlercore.Dependencies, room string, replies []scheduleReply) error {
	var texts []string

	albums := make([][][]byte, 0, len(replies))

	for i := range replies {
		if replies[i].text != "" {
			texts = append(texts, replies[i].text)

			continue
		}

		albums = appendScheduleAlbum(albums, replies[i].cards)
	}

	for _, cards := range albums {
		if err := sendScheduleReply(ctx, deps, room, scheduleReply{cards: cards}); err != nil {
			return err
		}
	}

	if len(texts) == 0 {
		return nil
	}

	return sendScheduleReply(ctx, deps, room, scheduleReply{text: strings.Join(texts, "\n\n")})
}

func appendScheduleAlbum(albums [][][]byte, cards [][]byte) [][][]byte {
	last := len(albums) - 1
	if last >= 0 && fitsScheduleAlbum(slices.Concat(albums[last], cards)) {
		albums[last] = append(albums[last], cards...)

		return albums
	}

	return append(albums, slices.Clip(cards))
}

func fitsScheduleAlbum(pages [][]byte) bool {
	total := 0

	for _, page := range pages {
		total += len(page)
	}

	return len(pages) <= schedulecard.MaxPages && total <= schedulecard.MaxAlbumBytes
}

type scheduleReply struct {
	cards [][]byte
	text  string
}

func renderScheduleReply(ctx context.Context, deps *handlercore.Dependencies, member *domain.Member, schedule *scheduleposter.PublishedSchedule, template cardtemplate.ID,
	changedPosts []int64,
) (scheduleReply, error) {
	var (
		pages [][]byte
		err   error
	)

	if len(changedPosts) > 0 {
		pages, err = deps.ScheduleCards.RenderScheduleChangeCards(ctx, member, *schedule, template, changedPosts)
	} else {
		pages, err = deps.ScheduleCards.RenderScheduleCards(ctx, member, *schedule, template)
	}

	if errors.Is(err, schedulecard.ErrRenderBudget) {
		if ctxErr := ctx.Err(); ctxErr != nil {
			return scheduleReply{}, ctxErr
		}

		deps.Logger.InfoContext(ctx, "sending complete schedule as text file", slog.Int64("poster_id", schedule.PosterID), slog.Int("member_id", member.ID))

		return scheduleReply{text: scheduleText(member.DisplayName(), schedule)}, nil
	}

	if err != nil {
		return scheduleReply{}, fmt.Errorf("render schedule card: %w", err)
	}

	return scheduleReply{cards: pages}, nil
}

func sendScheduleReply(ctx context.Context, deps *handlercore.Dependencies, room string, reply scheduleReply) error {
	if reply.text != "" {
		if err := deps.SendTextFile(ctx, room, "schedule.txt", reply.text); err != nil {
			return fmt.Errorf("send complete schedule file: %w", err)
		}

		return nil
	}

	if len(reply.cards) == 1 {
		ctx = transport.WithImageContentType(ctx, scheduleCardContentType)
	}

	if err := deps.SendImages(ctx, room, reply.cards); err != nil {
		return fmt.Errorf("send schedule card: %w", err)
	}

	return nil
}

func (c *SchedulePosterCommand) CheckDependencies() error {
	if err := c.EnsureBaseDeps(); err != nil {
		return fmt.Errorf("ensure base dependencies: %w", err)
	}

	if c.Deps().Matcher == nil || c.Deps().SchedulePosters == nil || c.Deps().ScheduleCards == nil || c.Deps().Formatter == nil || c.Deps().SendImages == nil || c.Deps().SendTextFile == nil {
		return errors.New("schedule poster command services not configured")
	}

	return nil
}

func (c *SchedulePosterCommand) reply(ctx context.Context, room, message string) error {
	if err := c.Deps().SendMessage(ctx, room, message); err != nil {
		return fmt.Errorf("send message: %w", err)
	}

	return nil
}

func (c *SchedulePosterCommand) replyError(ctx context.Context, room, key string) error {
	if err := c.Deps().SendError(ctx, room, key); err != nil {
		return fmt.Errorf("send error: %w", err)
	}

	return nil
}
