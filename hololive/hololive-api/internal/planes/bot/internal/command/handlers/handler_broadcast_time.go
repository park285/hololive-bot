package handlers

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"log/slog"
	"time"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/adapter/messaging/formatter"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/botcommand"
	"github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
)

const (
	defaultBroadcastTimeDays = 7
	broadcastTimeMaxEntries  = maxBroadcastHistoryQueryLimit
)

type BroadcastTimeCommand struct {
	handlercore.BaseCommand
}

func NewBroadcastTimeCommand(deps *handlercore.Dependencies) *BroadcastTimeCommand {
	return &BroadcastTimeCommand{BaseCommand: handlercore.NewBaseCommand(deps)}
}

func (c *BroadcastTimeCommand) Name() string {
	return "broadcast_time"
}

func (c *BroadcastTimeCommand) Description() string {
	return "특정 멤버의 최근 방송 시각 조회"
}

func (c *BroadcastTimeCommand) Execute(ctx context.Context, cmdCtx *botcommand.CommandContext, params botcommand.BroadcastTimeParams) error {
	memberName := params.Member
	if memberName == "" {
		if err := c.Deps().SendMessage(ctx, cmdCtx.Room, c.Deps().Formatter.BroadcastTimeUsage()); err != nil {
			return fmt.Errorf("send message: %w", err)
		}

		return nil
	}

	group, err := c.Deps().Matcher.FindGroup(ctx, memberName)
	if err != nil {
		return fmt.Errorf("find group: %w", err)
	}

	name, channelIDs := group.Name, group.ChannelIDs()
	if len(group.Members) == 0 {
		channel, lookupErr := handlercore.FindActiveMemberWithCandidatesOrError(ctx, c.Deps(), cmdCtx.Room, memberName, "방송시간")
		if memberLookupHandled(lookupErr) {
			return nil
		}

		if lookupErr != nil {
			return fmt.Errorf("find member: %w", lookupErr)
		}

		name, channelIDs = channel.Name, []string{channel.ID}
	}

	days := normalizeBroadcastHistoryDays(cmp.Or(params.Days, defaultBroadcastTimeDays))
	now := time.Now()

	result, err := c.Deps().BroadcastHistory.ListEndedBroadcasts(ctx, &handlercore.BroadcastHistoryQuery{
		ChannelIDs: channelIDs,
		Limit:      broadcastTimeMaxEntries,
		Since:      now.AddDate(0, 0, -days),
	})
	if err != nil {
		c.Deps().Logger.Error("broadcast time query failed", slog.Any("channel_ids", channelIDs), slog.Any("error", err))

		if sendErr := c.Deps().SendError(ctx, cmdCtx.Room, messaging.ErrBroadcastTimeQueryFailed); sendErr != nil {
			return fmt.Errorf("send message: %w", sendErr)
		}

		return nil
	}

	message := c.Deps().Formatter.BroadcastTime(ctx, &formatter.BroadcastTimeSummary{
		MemberName:  name,
		ShowMembers: len(group.Members) > 0,
		Days:        days,
		Entries:     broadcastHistoryFormatterEntries(result.Entries),
		Partial:     result.Truncated || len(result.Entries) >= broadcastTimeMaxEntries,
		Now:         now,
	})
	if err := c.Deps().SendMessage(ctx, cmdCtx.Room, message); err != nil {
		return fmt.Errorf("send message: %w", err)
	}

	return nil
}

func (c *BroadcastTimeCommand) CheckDependencies() error {
	if err := c.EnsureBaseDeps(); err != nil {
		return fmt.Errorf("ensure base dependencies: %w", err)
	}

	if c.Deps().BroadcastHistory == nil || c.Deps().Formatter == nil || c.Deps().Matcher == nil {
		return errors.New("broadcast time services not configured")
	}

	return nil
}
