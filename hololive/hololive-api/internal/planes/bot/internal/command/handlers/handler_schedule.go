package handlers

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"strings"

	"github.com/park285/shared-go/core/stringutil"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging/formatter"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/bot/orchestration/transport"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
	handlercore "github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/service/matcher"
	"github.com/kapu/hololive-shared/pkg/domain"
)

type ScheduleCommand struct {
	handlercore.BaseCommand
}

func NewScheduleCommand(deps *handlercore.Dependencies) *ScheduleCommand {
	return &ScheduleCommand{BaseCommand: handlercore.NewBaseCommand(deps)}
}

func (c *ScheduleCommand) Name() string {
	return "schedule"
}

func (c *ScheduleCommand) Description() string {
	return "특정 멤버 일정 조회"
}

func (c *ScheduleCommand) Execute(ctx context.Context, cmdCtx *botcommand.CommandContext, params botcommand.ScheduleParams) error {
	if params.Member == "" {
		if shouldSuppressSchedulePrompt(cmdCtx, params.RawCommand) {
			return nil
		}

		if err := c.Deps().SendError(ctx, cmdCtx.Room, messaging.ErrScheduleNeedMemberName); err != nil {
			return fmt.Errorf("send error: %w", err)
		}

		return nil
	}

	days := clampScheduleDays(params.Days)
	if err := c.executeMemberSchedule(ctx, cmdCtx.Room, params.Member, days); err != nil {
		return fmt.Errorf("execute member schedule: %w", err)
	}

	return nil
}

func (c *ScheduleCommand) executeMemberSchedule(ctx context.Context, room, memberName string, days int) error {
	group, err := c.Deps().Matcher.FindGroup(ctx, memberName)
	if err != nil {
		return fmt.Errorf("find group: %w", err)
	}

	if len(group.Members) > 0 {
		return c.executeGroupSchedule(ctx, room, group, days)
	}

	channel, err := handlercore.FindActiveMemberWithCandidatesOrError(ctx, c.Deps(), room, memberName, "일정")

	if memberLookupHandled(err) {
		return nil
	}

	if err != nil {
		return fmt.Errorf("find member: %w", err)
	}

	if channel == nil {
		return nil
	}

	hours := days * 24

	streams, err := c.Deps().Holodex.GetChannelSchedule(ctx, channel.ID, hours, true)
	if err != nil {
		return c.replyQueryFailed(ctx, room)
	}

	streams, err = withCollabMembers(ctx, c.Deps().CollabMembers, streams)
	if err != nil {
		return c.replyCollabFailure(ctx, room, err)
	}

	message := c.Deps().Formatter.ChannelSchedule(ctx, channel, streams, days)

	if err := c.Deps().SendMessage(ctx, room, message); err != nil {
		return fmt.Errorf("send message: %w", err)
	}

	return nil
}

func (c *ScheduleCommand) executeGroupSchedule(ctx context.Context, room string, group matcher.Group, days int) error {
	schedules := make([]formatter.ChannelStreams, 0, len(group.Members))

	for _, member := range group.Members {
		streams, err := c.Deps().Holodex.GetChannelSchedule(ctx, member.ChannelID, days*24, true)
		if err != nil {
			return c.replyQueryFailed(ctx, room)
		}

		if len(streams) == 0 {
			continue
		}

		streams, err = withCollabMembers(ctx, c.Deps().CollabMembers, streams)
		if err != nil {
			return c.replyCollabFailure(ctx, room, err)
		}

		channel := &domain.Channel{ID: member.ChannelID, Name: member.DisplayName(), Org: &member.Org}

		schedules = append(schedules, formatter.ChannelStreams{Channel: channel, Streams: streams})
	}

	messages := []string{c.Deps().Formatter.ChannelSchedule(ctx, &domain.Channel{Name: group.Name}, nil, days)}

	if len(schedules) > 0 {
		messages = c.Deps().Formatter.ChannelSchedules(ctx, schedules, days, transport.MaxMessageChars)
	}

	for _, message := range messages {
		if err := c.Deps().SendMessage(ctx, room, message); err != nil {
			return fmt.Errorf("send message: %w", err)
		}
	}

	return nil
}

func (c *ScheduleCommand) replyQueryFailed(ctx context.Context, room string) error {
	if err := c.Deps().SendError(ctx, room, messaging.ErrScheduleQueryFailed); err != nil {
		return fmt.Errorf("send error: %w", err)
	}

	return nil
}

func (c *ScheduleCommand) replyCollabFailure(ctx context.Context, room string, cause error) error {
	if ctx.Err() != nil {
		return fmt.Errorf("collab members query canceled: %w", ctx.Err())
	}

	c.Deps().Logger.Error("Failed to resolve schedule collab members", slog.Any("error", cause))

	return c.replyQueryFailed(ctx, room)
}

func clampScheduleDays(days int) int {
	if days < 1 {
		return 7
	}

	if days > 30 {
		return 30
	}

	return days
}

func (c *ScheduleCommand) CheckDependencies() error {
	if err := c.EnsureBaseDeps(); err != nil {
		return fmt.Errorf("ensure base dependencies: %w", err)
	}

	if c.Deps().Matcher == nil || c.Deps().Holodex == nil || c.Deps().Formatter == nil || c.Deps().CollabMembers == nil {
		return errors.New("schedule command services not configured")
	}

	return nil
}

func shouldSuppressSchedulePrompt(cmdCtx *botcommand.CommandContext, rawToken string) bool {
	if normalized := stringutil.Normalize(rawToken); normalized == "멤버" || normalized == "member" {
		return true
	}

	if cmdCtx == nil {
		return false
	}

	message := strings.TrimSpace(cmdCtx.Message)
	if message == "" {
		return false
	}

	message = strings.TrimLeft(message, "!/\\.")
	message = strings.TrimSpace(message)

	normalizedMessage := stringutil.Normalize(message)

	return normalizedMessage == "멤버" || normalizedMessage == "member"
}
