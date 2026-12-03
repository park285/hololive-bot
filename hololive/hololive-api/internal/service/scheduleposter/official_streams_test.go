package scheduleposter_test

import (
	"testing"
	"time"

	"github.com/stretchr/testify/require"

	"github.com/kapu/hololive-api/internal/service/scheduleposter"
)

const officialGuestMela = "熱千めら"

func TestStoreOfficialStreamsReturnsCollabsWithTheirChannel(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	store, pool := newRowsStore(t)
	startsAt := time.Date(2026, time.November, 17, 10, 0, 0, 0, time.UTC)

	_, err := pool.Exec(ctx, `
		INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, collabo_talent_names, updated_at)
		VALUES ('g', 'hololive_official', 'collab', 'collab', '', 'クッキーバトル', $1, '{AZKi,熱千めら}', now()),
		       ('old', 'hololive_official', 'collab', 'collab', '', '古い題', $1, '{AZKi}', now() - interval '1 day'),
		       ('g', 'holodex', 'collab', 'collab', 'UChost', 'クッキーバトル', $1, '{}', now()),
		       ('g', 'hololive_official', 'solo', 'solo', '', '歌枠', $1, '{}', now()),
		       ('g', 'holodex', 'solo', 'solo', 'UCsolo', '歌枠', $1, '{}', now()),
		       ('g', 'hololive_official', 'nohost', 'nohost', '', '公式番組', $1, '{熱千めら}', now()),
		       ('g', 'holodex', 'unlisted', 'unlisted', 'UCother', '雑談', $1, '{}', now())`, startsAt)
	require.NoError(t, err)

	streams, err := store.OfficialStreams(ctx, []string{"collab", "solo", "nohost", "unlisted", "missing"})
	require.NoError(t, err)

	for id, stream := range streams {
		stream.StartsAt = stream.StartsAt.UTC()
		streams[id] = stream
	}

	require.Equal(t, map[string]scheduleposter.OfficialStream{
		"collab": {VideoID: "collab", Title: "クッキーバトル", StartsAt: startsAt, Guests: []string{"AZKi", officialGuestMela}, ChannelID: "UChost"},
		"nohost": {VideoID: "nohost", Title: "公式番組", StartsAt: startsAt, Guests: []string{officialGuestMela}},
	}, streams, "출연자가 없거나 공식 일정에 없는 방송은 빼고, 여는 채널은 다른 출처 행에서 읽는다")
}

func TestStoreOfficialStreamsSkipsStartedStreamsAndPrefersScheduledTime(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	store, pool := newRowsStore(t)
	scheduledAt := time.Date(2026, time.December, 3, 10, 0, 0, 0, time.UTC)
	driftedAt := time.Date(2026, time.December, 3, 10, 10, 12, 0, time.UTC)
	startedAt := time.Date(2026, time.December, 3, 10, 11, 49, 0, time.UTC)
	endedAt := time.Date(2026, time.December, 3, 11, 30, 0, 0, time.UTC)

	_, err := pool.Exec(ctx, `
		INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, collabo_talent_names, updated_at)
		VALUES ('g', 'hololive_official', 'upcoming_s', 'upcoming_s', '', '予定コラボ', $2, false, NULL, '{熱千めら}', now()),
		       ('g', 'holodex', 'upcoming_s', 'upcoming_s', 'UChost', '予定コラボ', $2, false, NULL, '{}', now()),
		       ('g', 'hololive_official', 'upcoming_h', 'upcoming_h', '', 'ホロデクス予定', $2, false, NULL, '{熱千めら}', now()),
		       ('g', 'holodex', 'upcoming_h', 'upcoming_h', 'UChost', 'ホロデクス予定', $1, false, NULL, '{}', now()),
		       ('g', 'hololive_official', 'live_off', 'live_off', '', '配信中公式', $2, true, NULL, '{熱千めら}', now()),
		       ('g', 'holodex', 'live_off', 'live_off', 'UChost', '配信中公式', $1, false, NULL, '{}', now()),
		       ('g', 'hololive_official', 'live_hdx', 'live_hdx', '', '配信中HDX', $1, false, NULL, '{熱千めら}', now()),
		       ('g', 'holodex', 'live_hdx', 'live_hdx', 'UChost', '配信中HDX', $1, true, NULL, '{}', now()),
		       ('g', 'hololive_official', 'ended_sess', 'ended_sess', '', '終了配信', $2, false, NULL, '{熱千めら}', now()),
		       ('g', 'holodex', 'ended_sess', 'ended_sess', 'UChost', '終了配信', $1, false, NULL, '{}', now()),
		       ('g', 'hololive_official', 'live_sess', 'live_sess', '', '開始済み配信', $1, false, NULL, '{熱千めら}', now()),
		       ('g', 'hololive_official', 'ended_off', 'ended_off', '', '公式終了', $1, false, $3, '{熱千めら}', now()),
		       ('g', 'hololive_official', 'ended_hdx', 'ended_hdx', '', 'HDX終了', $1, false, NULL, '{熱千めら}', now()),
		       ('g', 'holodex', 'ended_hdx', 'ended_hdx', 'UChost', 'HDX終了', $1, false, $3, '{}', now()),
		       ('g', 'hololive_official', 'null_sched', 'null_sched', '', '時間未設定', $2, false, NULL, '{熱千めら}', now()),
		       ('g', 'holodex', 'null_sched', 'null_sched', 'UChost', '時間未設定', $1, false, NULL, '{}', now())`,
		scheduledAt, driftedAt, endedAt)
	require.NoError(t, err)

	_, err = pool.Exec(ctx, `
		INSERT INTO youtube_live_sessions (video_id, channel_id, status, title, scheduled_start_time, started_at, ended_at, lifecycle_origin)
		VALUES ('upcoming_s', 'UCsession', 'UPCOMING', '予定コラボ', $1, NULL, NULL, 'observed'),
		       ('ended_sess', 'UChost', 'ENDED', '終了配信', $1, $2, $3, 'observed'),
		       ('live_sess', 'UChost', 'LIVE', '開始済み配信', $1, $2, NULL, 'observed'),
		       ('null_sched', '', 'UPCOMING', '時間未設定', NULL, NULL, NULL, 'metadata_only')`,
		scheduledAt, startedAt, endedAt)
	require.NoError(t, err)

	streams, err := store.OfficialStreams(ctx, []string{
		"upcoming_s", "upcoming_h", "live_off", "live_hdx", "ended_sess", "live_sess", "ended_off", "ended_hdx", "null_sched",
	})
	require.NoError(t, err)

	for id, stream := range streams {
		stream.StartsAt = stream.StartsAt.UTC()
		streams[id] = stream
	}

	require.Equal(t, map[string]scheduleposter.OfficialStream{
		"upcoming_s": {VideoID: "upcoming_s", Title: "予定コラボ", StartsAt: scheduledAt, Guests: []string{officialGuestMela}, ChannelID: "UCsession"},
		"upcoming_h": {VideoID: "upcoming_h", Title: "ホロデクス予定", StartsAt: scheduledAt, Guests: []string{officialGuestMela}, ChannelID: "UChost"},
		"null_sched": {VideoID: "null_sched", Title: "時間未設定", StartsAt: scheduledAt, Guests: []string{officialGuestMela}, ChannelID: "UChost"},
	}, streams, "이미 시작하거나 끝난 방송은 제외하고, 예정 시각은 세션·다른 출처를 우선한다")
}
