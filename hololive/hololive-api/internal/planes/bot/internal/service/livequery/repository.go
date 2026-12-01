package livequery

import (
	"context"
	jsonv2 "encoding/json/v2"
	"errors"
	"fmt"
	"slices"
	"strings"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/park285/shared-go/postgres/pgxdb"
)

const (
	queryBudget = time.Second
	maxChannels = 10_000
)

type Repository struct{ db pgxdb.Querier }

func New(pool *pgxpool.Pool) *Repository {
	return &Repository{db: pool}
}

func (r *Repository) Query(ctx context.Context, request Request) (Result, error) {
	if err := validateRequest(request); err != nil {
		return Result{}, fmt.Errorf("validate live query: %w", err)
	}

	queryCtx, cancel := context.WithTimeout(ctx, queryBudget)
	defer cancel()

	var (
		result          Result
		channels, items []byte
		snapshots       []channelSnapshot
	)

	if err := pgxdb.QueryRow(queryCtx, r.db, snapshotSQL, request.Scope == All, request.ChannelIDs, request.Limit+1, maxChannels+1).Scan(&result.AsOf, &channels, &items); err != nil {
		return Result{}, fmt.Errorf("read live query snapshot: %w", err)
	}

	if err := jsonv2.Unmarshal(channels, &snapshots); err != nil {
		return Result{}, fmt.Errorf("decode live query coverage: %w", err)
	}

	if err := jsonv2.Unmarshal(items, &result.Items); err != nil {
		return Result{}, fmt.Errorf("decode live query items: %w", err)
	}

	if len(snapshots) > maxChannels {
		return Result{}, errors.New("live query roster exceeds channel budget")
	}

	result.Channels = make([]Channel, len(snapshots))
	for i, snapshot := range snapshots {
		result.Channels[i] = snapshot.channel()
	}

	finishResult(&result, request)

	return result, nil
}

func validateRequest(request Request) error {
	if request.Limit < 1 || request.Limit > MaxItems {
		return errors.New("live query limit is outside 1..100")
	}

	switch request.Scope {
	case All:
		if len(request.ChannelIDs) != 0 {
			return errors.New("all live query must not specify a channel")
		}
	case Member:
		if len(request.ChannelIDs) == 0 || slices.ContainsFunc(request.ChannelIDs, func(id string) bool { return strings.TrimSpace(id) == "" }) {
			return errors.New("member live query requires resolved channels")
		}
	default:
		return errors.New("live query scope is invalid")
	}

	return nil
}

func finishResult(result *Result, request Request) {
	if len(result.Channels) == 0 {
		result.Channels = invalidTargets(request.ChannelIDs)
	}

	covered := 0

	for _, channel := range result.Channels {
		if channel.Reason == Covered {
			covered++
		}
	}

	result.Status = Unavailable
	if covered == len(result.Channels) {
		result.Status = Complete
	} else if covered > 0 || len(result.Items) > 0 {
		result.Status = Partial
	}

	result.Truncated = len(result.Items) > request.Limit
	if result.Truncated {
		result.Items = result.Items[:request.Limit]
	}

	if request.Scope == Member && request.MemberName != "" {
		for i := range result.Items {
			result.Items[i].ChannelName = request.MemberName
		}
	}
}

func invalidTargets(channelIDs []string) []Channel {
	if len(channelIDs) == 0 {
		return []Channel{{Reason: InvalidTarget}}
	}

	channels := make([]Channel, len(channelIDs))
	for i, id := range channelIDs {
		channels[i] = Channel{ChannelID: id, Reason: InvalidTarget}
	}

	return channels
}
