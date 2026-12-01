package handlers

import (
	"context"
	jsonv2 "encoding/json/v2"
	"fmt"
	"strings"
	"testing"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/stretchr/testify/require"

	"github.com/kapu/hololive-api/internal/planes/bot/internal/command/handlers/handlercore"
	dbtest "github.com/kapu/hololive-dbtest"
	"github.com/kapu/hololive-shared/pkg/domain"
)

const (
	historyPagingChannel = "history-paging-channel"
	historyOtherChannel  = "history-other-channel"
)

func TestPgBroadcastHistoryRepositoryPagesAcrossSortTimeFallbacks(t *testing.T) {
	pool := dbtest.NewPool(t)
	base := time.Date(2026, time.October, 1, 12, 0, 0, 0, time.UTC)
	at := func(hours int) time.Time { return base.Add(time.Duration(hours) * time.Hour) }

	seedHistorySessions(t, pool, []historySession{
		{videoID: "v-ended", channelID: historyPagingChannel, status: domain.LiveStatusEnded, scheduled: new(at(1)), started: new(at(2)), ended: new(at(5)), lastSeen: at(9), origin: observedLifecycleOrigin},
		{videoID: "v-tie-b", channelID: historyPagingChannel, status: domain.LiveStatusEnded, ended: new(at(4)), lastSeen: at(9), origin: observedLifecycleOrigin},
		{videoID: "v-tie-a", channelID: historyPagingChannel, status: domain.LiveStatusEnded, ended: new(at(4)), lastSeen: at(9), origin: observedLifecycleOrigin},
		{videoID: "v-started", channelID: historyPagingChannel, status: domain.LiveStatusEnded, scheduled: new(at(1)), started: new(at(4)), lastSeen: at(9), origin: observedLifecycleOrigin},
		{videoID: "v-other", channelID: historyOtherChannel, status: domain.LiveStatusEnded, ended: new(at(3)), lastSeen: at(9), origin: observedLifecycleOrigin},
		{videoID: "v-scheduled", channelID: historyPagingChannel, status: domain.LiveStatusEnded, scheduled: new(at(3)), lastSeen: at(9), origin: observedLifecycleOrigin},
		{videoID: "v-last-seen", channelID: historyPagingChannel, status: domain.LiveStatusEnded, lastSeen: at(2), origin: observedLifecycleOrigin},
		{videoID: "v-live", channelID: historyPagingChannel, status: domain.LiveStatusLive, started: new(at(8)), lastSeen: at(9), origin: observedLifecycleOrigin},
		{videoID: "v-before-since", channelID: historyPagingChannel, status: domain.LiveStatusEnded, ended: new(at(-2)), lastSeen: at(9), origin: observedLifecycleOrigin},
	})

	since := at(0)
	repo := &pgBroadcastHistoryRepository{pool: pool}

	for name, tc := range map[string]struct {
		channelIDs []string
		want       []string
	}{
		"all channels":   {want: []string{"v-ended", "v-tie-b", "v-tie-a", "v-started", "v-scheduled", "v-other", "v-last-seen"}},
		"one channel":    {channelIDs: []string{historyPagingChannel}, want: []string{"v-ended", "v-tie-b", "v-tie-a", "v-started", "v-scheduled", "v-last-seen"}},
		"group channels": {channelIDs: []string{historyPagingChannel, historyOtherChannel}, want: []string{"v-ended", "v-tie-b", "v-tie-a", "v-started", "v-scheduled", "v-other", "v-last-seen"}},
		"other channel":  {channelIDs: []string{historyOtherChannel}, want: []string{"v-other"}},
	} {
		t.Run(name, func(t *testing.T) {
			query := &handlercore.BroadcastHistoryQuery{ChannelIDs: tc.channelIDs}

			var (
				got           []string
				cursorAt      *time.Time
				cursorVideoID string
			)

			for range len(tc.want) + 1 {
				page, err := repo.listEndedBroadcastPage(t.Context(), query, &since, cursorAt, cursorVideoID, 2)
				require.NoError(t, err)

				if len(page) == 0 {
					break
				}

				for _, entry := range page {
					got = append(got, entry.VideoID)
				}

				last := page[len(page)-1]

				cursorAt = new(broadcastHistorySortTime(&last))
				cursorVideoID = last.VideoID
			}

			require.Equal(t, tc.want, got)
			requireHistoryListHead(t, repo, tc.channelIDs, since, tc.want[:min(3, len(tc.want))])
		})
	}
}

func requireHistoryListHead(t *testing.T, repo *pgBroadcastHistoryRepository, channelIDs []string, since time.Time, want []string) {
	t.Helper()

	result, err := repo.ListEndedBroadcasts(t.Context(), &handlercore.BroadcastHistoryQuery{ChannelIDs: channelIDs, Limit: len(want), Since: since})
	require.NoError(t, err)
	require.False(t, result.Truncated)
	require.Equal(t, want, historyVideoIDs(result.Entries))
}

const (
	historyPlanSessions = 20000
	historyPlanChannels = 40
	historyPlanPageSize = broadcastHistoryPageSize + 1
)

type historyPlanNode struct {
	NodeType      string            `json:"Node Type"`
	Relation      string            `json:"Relation Name"`
	IndexName     string            `json:"Index Name"`
	Rows          float64           `json:"Actual Rows"`
	Loops         float64           `json:"Actual Loops"`
	FilterRemoved float64           `json:"Rows Removed by Filter"`
	Plans         []historyPlanNode `json:"Plans"`
}

func TestBroadcastHistoryPageReadsSortIndexInsteadOfEndedHistory(t *testing.T) {
	pool := dbtest.NewPool(t)
	ctx := t.Context()
	now := time.Date(2026, time.October, 12, 0, 0, 0, 0, time.UTC)

	_, err := pool.Exec(ctx, `
		INSERT INTO youtube_live_sessions(video_id, channel_id, status, title, ended_at, last_seen_at, lifecycle_origin)
		SELECT 'plan-' || n, 'plan-channel-' || (n % $2), 'ENDED', 'plan',
		       $3::timestamptz - n * INTERVAL '1 minute', $3::timestamptz, 'observed'
		FROM generate_series(1, $1::int) AS n
	`, historyPlanSessions, historyPlanChannels, now)
	require.NoError(t, err)

	_, err = pool.Exec(ctx, "ANALYZE youtube_live_sessions")
	require.NoError(t, err)

	since := now.Add(-MaxBroadcastHistoryDays * 24 * time.Hour)
	cursorAt := now.Add(-time.Hour)

	for name, tc := range map[string]struct {
		channelIDs []string
		cursorAt   *time.Time
		wantIndex  string
	}{
		"all channels first page": {wantIndex: "idx_yls_ended_history_sort"},
		"all channels next page":  {cursorAt: &cursorAt, wantIndex: "idx_yls_ended_history_sort"},
		"one channel first page":  {channelIDs: []string{"plan-channel-7"}, wantIndex: "idx_yls_ended_channel_history_sort"},
		"one channel next page":   {channelIDs: []string{"plan-channel-7"}, cursorAt: &cursorAt, wantIndex: "idx_yls_ended_channel_history_sort"},
		"group first page":        {channelIDs: []string{"plan-channel-7", "plan-channel-8", "plan-channel-9"}, wantIndex: "idx_yls_ended_history_sort"},
		"group next page":         {channelIDs: []string{"plan-channel-7", "plan-channel-8", "plan-channel-9"}, cursorAt: &cursorAt, wantIndex: "idx_yls_ended_history_sort"},
	} {
		for _, mode := range []string{"force_custom_plan", "force_generic_plan"} {
			t.Run(name+"/"+mode, func(t *testing.T) {
				stats := explainHistoryPage(t, pool, mode, tc.channelIDs, since, tc.cursorAt)
				require.False(t, stats.seqScan, "history page sequentially scanned youtube_live_sessions")
				require.Contains(t, stats.indexes, tc.wantIndex)

				if len(tc.channelIDs) <= 1 {
					require.LessOrEqual(t, stats.examined, float64(historyPlanPageSize),
						"history page examined sessions outside one page")
				}
			})
		}
	}
}

func explainHistoryPage(t *testing.T, pool *pgxpool.Pool, mode string, channelIDs []string, since time.Time, cursorAt *time.Time) historyPlanStats {
	t.Helper()

	ctx := t.Context()

	conn, err := pool.Acquire(ctx)
	require.NoError(t, err)

	defer conn.Release()

	cursor := "NULL"

	if cursorAt != nil {
		cursor = "'" + cursorAt.Format(time.RFC3339) + "'"
	}

	page, channels := broadcastHistoryPageSQL(channelIDs)
	channelType, channelLiteral := "text", fmt.Sprintf("'%s'", channels)

	if ids, ok := channels.([]string); ok {
		channelType, channelLiteral = "text[]", "'{"+strings.Join(ids, ",")+"}'"
	}

	for _, statement := range []string{
		"SET plan_cache_mode = " + mode,
		"PREPARE history_page_plan(" + channelType + ", timestamptz, timestamptz, text, text, integer) AS " + page.SQL(),
	} {
		_, err = conn.Exec(ctx, statement)
		require.NoError(t, err)
	}

	defer func() {
		_, resetErr := conn.Exec(context.WithoutCancel(ctx), "DEALLOCATE history_page_plan; RESET plan_cache_mode")
		require.NoError(t, resetErr)
	}()

	var raw []byte

	err = conn.QueryRow(ctx, fmt.Sprintf("EXPLAIN (ANALYZE, FORMAT JSON) EXECUTE history_page_plan(%s, '%s', %s, '', '', %d)",
		channelLiteral, since.Format(time.RFC3339), cursor, historyPlanPageSize)).Scan(&raw)
	require.NoError(t, err)

	var plans []struct {
		Plan historyPlanNode `json:"Plan"`
	}

	require.NoError(t, jsonv2.Unmarshal(raw, &plans))
	require.Len(t, plans, 1)

	return collectHistoryPlanStats(plans[0].Plan)
}

type historyPlanStats struct {
	seqScan  bool
	indexes  []string
	examined float64
}

func collectHistoryPlanStats(node historyPlanNode) historyPlanStats {
	var stats historyPlanStats

	if node.Relation == "youtube_live_sessions" {
		stats.seqScan = node.NodeType == "Seq Scan"
		stats.examined = (node.Rows + node.FilterRemoved) * max(node.Loops, 1)

		if node.IndexName != "" {
			stats.indexes = append(stats.indexes, node.IndexName)
		}
	}

	for _, child := range node.Plans {
		childStats := collectHistoryPlanStats(child)

		stats.examined += childStats.examined

		stats.seqScan = stats.seqScan || childStats.seqScan
		stats.indexes = append(stats.indexes, childStats.indexes...)
	}

	return stats
}

type historySession struct {
	videoID, channelID        string
	status                    domain.LiveStatus
	scheduled, started, ended *time.Time
	lastSeen                  time.Time
	origin                    string
}

func seedHistorySessions(t *testing.T, pool *pgxpool.Pool, sessions []historySession) {
	t.Helper()

	for _, session := range sessions {
		_, err := pool.Exec(t.Context(), `
			INSERT INTO youtube_live_sessions(video_id, channel_id, status, title, scheduled_start_time, started_at, ended_at, last_seen_at, lifecycle_origin)
			VALUES ($1, $2, $3, 'history', $4, $5, $6, $7, $8)
		`, session.videoID, session.channelID, string(session.status), session.scheduled, session.started, session.ended, session.lastSeen, session.origin)
		require.NoError(t, err, "insert %s", session.videoID)
	}
}

func TestPgBroadcastHistoryRepositoryReadsTimeEvidence(t *testing.T) {
	pool := dbtest.NewPool(t)
	base := time.Date(2026, time.October, 17, 12, 0, 0, 0, time.UTC)
	lastPositive := base.Add(89 * time.Minute)

	seedHistorySessions(t, pool, []historySession{
		{videoID: "v-with-head", channelID: historyPagingChannel, status: domain.LiveStatusEnded, started: new(base), ended: new(base.Add(90 * time.Minute)), lastSeen: base.Add(90 * time.Minute), origin: observedLifecycleOrigin},
		{videoID: "v-head-no-live", channelID: historyPagingChannel, status: domain.LiveStatusEnded, ended: new(base.Add(60 * time.Minute)), lastSeen: base.Add(60 * time.Minute), origin: observedLifecycleOrigin},
		{videoID: "v-legacy", channelID: historyPagingChannel, status: domain.LiveStatusEnded, started: new(base), ended: new(base.Add(30 * time.Minute)), lastSeen: base.Add(30 * time.Minute), origin: legacyLifecycleOrigin},
	})

	_, err := pool.Exec(t.Context(), `
		INSERT INTO youtube_live_reconciliation_heads(video_id, status, last_live_positive_at, last_live_positive_seen_at)
		VALUES ('v-with-head', 'ENDED', $1, $1), ('v-head-no-live', 'ENDED', NULL, NULL)
	`, lastPositive)
	require.NoError(t, err)

	_, err = pool.Exec(t.Context(), `
		UPDATE youtube_live_sessions SET times_source = 'provider' WHERE video_id = 'v-with-head';
		INSERT INTO youtube_live_time_finalizations(video_id, queue, outcome, reason, completed_at)
		VALUES ('v-with-head', 'new', 'finalized', NULL, now()),
		       ('v-legacy', 'backlog', 'exhausted', 'identity_missing', now())
	`)
	require.NoError(t, err)

	repo := &pgBroadcastHistoryRepository{pool: pool}
	query := &handlercore.BroadcastHistoryQuery{ChannelIDs: []string{historyPagingChannel}}

	page, err := repo.listEndedBroadcastPage(t.Context(), query, new(base.Add(-time.Hour)), nil, "", 10)
	require.NoError(t, err)

	got := make(map[string]handlercore.BroadcastHistoryEntry, len(page))
	for _, entry := range page {
		got[entry.VideoID] = entry
	}

	require.Len(t, got, 3)
	require.Equal(t, observedLifecycleOrigin, got["v-with-head"].LifecycleOrigin)
	require.NotNil(t, got["v-with-head"].LastLivePositiveAt)
	require.True(t, got["v-with-head"].LastLivePositiveAt.Equal(lastPositive))
	require.Equal(t, observedLifecycleOrigin, got["v-head-no-live"].LifecycleOrigin)
	require.Nil(t, got["v-head-no-live"].LastLivePositiveAt)
	require.Equal(t, legacyLifecycleOrigin, got["v-legacy"].LifecycleOrigin)
	require.Nil(t, got["v-legacy"].LastLivePositiveAt)
	require.Equal(t, "provider", got["v-with-head"].TimesSource)
	require.Equal(t, new("finalized"), got["v-with-head"].FinalizationOutcome)
	require.Nil(t, got["v-with-head"].FinalizationReason)
	require.Equal(t, "observed", got["v-head-no-live"].TimesSource)
	require.Nil(t, got["v-head-no-live"].FinalizationOutcome)
	require.Nil(t, got["v-head-no-live"].FinalizationReason)
	require.Equal(t, "observed", got["v-legacy"].TimesSource)
	require.Equal(t, new("exhausted"), got["v-legacy"].FinalizationOutcome)
	require.Equal(t, new("identity_missing"), got["v-legacy"].FinalizationReason)

	for videoID, listed := range got {
		entry, err := repo.GetEndedBroadcast(t.Context(), handlercore.BroadcastThumbnailQuery{VideoID: videoID})
		require.NoError(t, err)
		require.Equal(t, listed, *entry)
	}
}
