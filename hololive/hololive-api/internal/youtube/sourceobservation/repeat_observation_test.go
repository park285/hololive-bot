package sourceobservation

import (
	"context"
	"fmt"
	"slices"
	"testing"
	"time"

	"github.com/jackc/pgx/v5/pgxpool"
	"github.com/stretchr/testify/require"

	dbtest "github.com/kapu/hololive-dbtest"
	contract "github.com/kapu/hololive-shared/pkg/contracts/sourceobservation"
	"github.com/kapu/hololive-shared/pkg/dbx"
)

var postApplication = Application{EntityKind: "community_post", EntityKey: "post", Decision: "APPLIED"}

var communityRepeatApplications = []Application{
	{EntityKind: communityWindowEntityKind, EntityKey: testChannelID, Decision: communityWindowDecision},
	postApplication,
}

func TestFinalizeRecordsRepeatObservationWithoutAuditRows(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	pool := dbtest.NewPool(t)
	repo := NewRepository(pool)
	proof := seedPublishLease(ctx, t, pool, contract.ProviderYouTubeJS, contract.KindCommunityPage, testChannelID, "community_collect")
	ids := publishFinalizedPosts(ctx, t, pool, repo, &proof, communityRepeatApplications, "post-a", "post-a", "post-b")

	require.Equal(t, []int64{ids[1]}, repeatObservationIDs(t, pool))
	require.Equal(t, []string{postApplication.EntityKind, communityWindowEntityKind}, applicationEntityKinds(t, pool, ids[0]))
	require.Equal(t, []string{communityWindowEntityKind}, applicationEntityKinds(t, pool, ids[1]))
	require.Equal(t, []string{postApplication.EntityKind, communityWindowEntityKind}, applicationEntityKinds(t, pool, ids[2]))
	require.Equal(t, []int64{ids[2]}, repeatHeadObservationIDs(t, pool))
}

func TestFinalizeKeepsDecisionChangesOutOfRepeats(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	pool := dbtest.NewPool(t)
	repo := NewRepository(pool)
	proof := seedPublishLease(ctx, t, pool, contract.ProviderYouTubeJS, contract.KindCommunityPage, testChannelID, "community_collect")
	first := publishFinalizedPosts(ctx, t, pool, repo, &proof, nil, "post-a")

	proof = advanceLease(ctx, t, pool, &proof, time.Minute)

	transition := publishFinalizedPosts(ctx, t, pool, repo, &proof, []Application{
		{EntityKind: "youtube_live_session", EntityKey: "video-transition", Decision: "END_CANDIDATE"},
	}, "post-a")

	proof = advanceLease(ctx, t, pool, &proof, time.Minute)

	steady := publishFinalizedPosts(ctx, t, pool, repo, &proof, nil, "post-a", "post-a")

	require.Len(t, first, 1)
	require.Equal(t, []int64{steady[1]}, repeatObservationIDs(t, pool))
	require.Equal(t, []string{"youtube_live_session"}, applicationEntityKinds(t, pool, transition[0]))
}

func TestRetentionCompactsAgedRepeatObservations(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	pool := dbtest.NewPool(t)
	repo := NewRepository(pool)
	proof := seedPublishLease(ctx, t, pool, contract.ProviderYouTubeJS, contract.KindCommunityPage, testChannelID, "community_collect")
	ids := publishFinalizedPosts(ctx, t, pool, repo, &proof, nil,
		"post-a", "post-a", "post-a", "post-a", "post-b", "post-b", "post-b")
	ageObservations(t, pool, ids, 48*time.Hour)
	ageQueueTerminal(t, pool, slices.Concat(ids[:2], ids[3:]), 48*time.Hour)
	releaseRetentionProtection(t, pool)

	_, err := pool.Exec(ctx, `INSERT INTO source_observation_subject_heads (
		provider, observation_kind, subject_key, source_observation_id, evidence_sha256, effective_at
	) VALUES ($1, $2, 'community-head', $3, repeat('c', 64), now())`,
		string(contract.ProviderYouTubeJS), string(contract.KindCommunityPage), ids[3])
	require.NoError(t, err)

	cfg := RetentionConfig{
		QueueProcessedAge:    24 * time.Hour,
		RepeatObservationAge: 24 * time.Hour,
		BatchSize:            MaxRetentionBatchSize,
	}

	result, err := repo.RunRetentionTick(ctx, cfg, time.Now().UTC())
	require.NoError(t, err)

	part := retentionTablePart(t, result, "source_observation_repeats")
	require.EqualValues(t, 2, part.Deleted)
	require.EqualValues(t, 1, part.Traversals)
	require.Equal(t, []int64{ids[0], ids[2], ids[3], ids[4], ids[6]}, observationIDs(t, pool))

	_, err = pool.Exec(ctx, `UPDATE youtube_collection_projection_generations SET status='CURRENT' WHERE generation=$1`,
		proof.ProjectionGeneration)
	require.NoError(t, err)

	proof = advanceLease(ctx, t, pool, &proof, time.Minute)

	resumed := publishFinalizedPosts(ctx, t, pool, repo, &proof, nil, "post-b")
	require.Equal(t, []int64{ids[2], ids[3], ids[6], resumed[0]}, repeatObservationIDs(t, pool))
	require.Equal(t, resumed, repeatHeadObservationIDs(t, pool))
	releaseRetentionProtection(t, pool)

	result, err = repo.RunRetentionTick(ctx, cfg, time.Now().UTC())
	require.NoError(t, err)
	require.EqualValues(t, 1, retentionTablePart(t, result, "source_observation_repeats").Deleted)
	require.Equal(t, []int64{ids[0], ids[2], ids[3], ids[4], resumed[0]}, observationIDs(t, pool))
}

func TestRepeatRetentionResumesPastProtectedPrefix(t *testing.T) {
	pool := dbtest.NewPool(t)
	ctx := t.Context()
	protected := sourceRetentionMaxWindows*1000 + 500
	seedProtectedPrefix(t, pool, protected)

	first := queryInt64s(t, pool, `SELECT min(id) FROM source_observations`)
	tail := copyObservations(t, pool, first[0], "repeat-tail", 1, observationVariant{})

	require.Len(t, tail, 1)

	_, err := pool.Exec(ctx, `INSERT INTO source_observation_repeats(observation_id)
		SELECT id FROM source_observations WHERE id > $1 ON CONFLICT DO NOTHING`, first[0])
	require.NoError(t, err)

	cfg := RetentionConfig{RepeatObservationAge: 24 * time.Hour, BatchSize: MaxRetentionBatchSize}

	result, err := NewRepository(pool).RunRetentionTick(ctx, cfg, time.Now().UTC())
	require.NoError(t, err)

	part := retentionTablePart(t, result, "source_observation_repeats")
	require.Zero(t, part.Deleted)
	require.EqualValues(t, sourceRetentionMaxWindows*1000, part.Scanned)
	require.Zero(t, part.Traversals)

	result, err = NewRepository(pool).RunRetentionTick(ctx, cfg, time.Now().UTC())
	require.NoError(t, err)

	part = retentionTablePart(t, result, "source_observation_repeats")
	require.EqualValues(t, 1, part.Deleted)
	require.EqualValues(t, 501, part.Scanned)
	require.EqualValues(t, 1, part.Traversals)
	assertTableCount(t, pool, "source_observations", protected+1)
}

func TestRepeatRetentionDeletesFullWindows(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	pool := dbtest.NewPool(t)
	repo := NewRepository(pool)
	proof := seedPublishLease(ctx, t, pool, contract.ProviderYouTubeJS, contract.KindCommunityPage, testChannelID, "community_collect")
	ids := publishFinalizedPosts(ctx, t, pool, repo, &proof, nil, "post-a", "post-a", "post-a", "post-a", "post-b")
	ageObservations(t, pool, ids, 48*time.Hour)
	releaseRetentionProtection(t, pool)

	_, err := pool.Exec(ctx, `DELETE FROM source_observation_queue WHERE observation_id = ANY($1)`, ids)
	require.NoError(t, err)

	result, err := repo.RunRetentionTick(ctx, RetentionConfig{RepeatObservationAge: 24 * time.Hour, BatchSize: 1}, time.Now().UTC())
	require.NoError(t, err)

	part := retentionTablePart(t, result, "source_observation_repeats")
	require.EqualValues(t, 3, part.Deleted)
	require.EqualValues(t, 1, part.Traversals)
	require.Equal(t, []int64{ids[0], ids[4]}, observationIDs(t, pool))
}

func TestRepeatRetentionEndsTraversalAtFreshRepeats(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	pool := dbtest.NewPool(t)
	repo := NewRepository(pool)
	proof := seedPublishLease(ctx, t, pool, contract.ProviderYouTubeJS, contract.KindCommunityPage, testChannelID, "community_collect")
	base := publishFinalizedPosts(ctx, t, pool, repo, &proof, nil, "post-a")
	releaseRetentionProtection(t, pool)

	fresh := copyObservations(t, pool, base[0], "fresh", MaxRetentionBatchSize+1, observationVariant{})
	_, err := pool.Exec(ctx, `INSERT INTO source_observation_repeats(observation_id) SELECT unnest($1::bigint[])`, fresh)
	require.NoError(t, err)

	result, err := repo.RunRetentionTick(ctx, RetentionConfig{RepeatObservationAge: 24 * time.Hour, BatchSize: MaxRetentionBatchSize}, time.Now().UTC())
	require.NoError(t, err)

	part := retentionTablePart(t, result, "source_observation_repeats")
	require.Zero(t, part.Deleted)
	require.EqualValues(t, MaxRetentionBatchSize, part.Scanned)
	require.EqualValues(t, 1, part.Traversals)
}

func TestFinalizeComparesEveryRepeatField(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	pool := dbtest.NewPool(t)
	repo := NewRepository(pool)
	proof := seedPublishLease(ctx, t, pool, contract.ProviderYouTubeJS, contract.KindCommunityPage, testChannelID, "community_collect")
	applications := []Application{postApplication}
	base := publishFinalizedPosts(ctx, t, pool, repo, &proof, applications, "post-a")
	eventAt := time.Now().UTC().Truncate(time.Microsecond)

	steps := []struct {
		name       string
		variant    observationVariant
		marked     bool
		suppressed bool
	}{
		{name: "identical", marked: true, suppressed: true},
		{name: "source event", variant: observationVariant{sourceEventAt: &eventAt}},
		{name: "same source event", variant: observationVariant{sourceEventAt: &eventAt}, marked: true, suppressed: true},
		{name: "contract generation", variant: observationVariant{sourceEventAt: &eventAt, generationShift: 1}},
		{name: "scope", variant: observationVariant{sourceEventAt: &eventAt, generationShift: 1, scope: "other-scope"}},
		{name: "schedule kind", variant: observationVariant{kind: contract.KindSchedule}},
		{name: "schedule repeat", variant: observationVariant{kind: contract.KindSchedule}, suppressed: true},
	}

	for i, step := range steps {
		id := copyObservations(t, pool, base[0], fmt.Sprintf("variant-%d", i), 1, step.variant)[0]
		finalizeApplicationsDirect(t, pool, id, applications)

		require.Equal(t, step.marked, slices.Contains(repeatObservationIDs(t, pool), id), step.name)
		require.Equal(t, step.suppressed, len(applicationEntityKinds(t, pool, id)) == 0, step.name)
	}
}

func TestFinalizeKeepsOutOfOrderObservationsOutOfRepeats(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	pool := dbtest.NewPool(t)
	repo := NewRepository(pool)
	proof := seedPublishLease(ctx, t, pool, contract.ProviderYouTubeJS, contract.KindCommunityPage, testChannelID, "community_collect")
	applications := []Application{postApplication}
	base := publishFinalizedPosts(ctx, t, pool, repo, &proof, applications, "post-a")
	copies := copyObservations(t, pool, base[0], "out-of-order", 2, observationVariant{})

	finalizeApplicationsDirect(t, pool, copies[1], applications)
	finalizeApplicationsDirect(t, pool, copies[0], applications)

	require.Equal(t, []int64{copies[1]}, repeatObservationIDs(t, pool))
	require.Equal(t, []int64{copies[1]}, repeatHeadObservationIDs(t, pool))
	require.Equal(t, []string{postApplication.EntityKind}, applicationEntityKinds(t, pool, copies[0]))
}

func TestFinalizeAdvancesLiveSessionHeadOnRepeat(t *testing.T) {
	t.Parallel()

	ctx := t.Context()
	pool := dbtest.NewPool(t)
	repo := NewRepository(pool)
	proof := seedPublishLease(ctx, t, pool, contract.ProviderYouTubeJS, contract.KindCommunityPage, testChannelID, "community_collect")
	ids := publishFinalizedPosts(ctx, t, pool, repo, &proof, []Application{
		{EntityKind: "youtube_live_session", EntityKey: "video-repeat", Decision: "END_CANDIDATE"},
	}, "post-a", "post-a")

	assertRepeatObservation(t, pool, ids[1])
	require.Equal(t, []int64{ids[1]}, queryInt64s(t, pool,
		`SELECT observation_id FROM youtube_live_session_application_heads WHERE video_id = 'video-repeat'`))
}

type observationVariant struct {
	kind            contract.ObservationKind
	scope           string
	sourceEventAt   *time.Time
	generationShift int64
}

func copyObservations(t *testing.T, pool *pgxpool.Pool, sourceID int64, key string, count int, variant observationVariant) []int64 {
	t.Helper()

	return queryInt64s(t, pool, `INSERT INTO source_observations(
			provider_id,observation_kind_id,subject_key,observation_key,schema_version,contract_generation,scheduled_for,
			observed_at,received_at,scope_sha256,completeness_id,continuity_id,payload_id,evidence_sha256,source_event_at,
			provenance_id,fence_epoch,projection_generation)
		SELECT coalesce(contract.provider_id, source.provider_id), coalesce(contract.observation_kind_id, source.observation_kind_id),
			source.subject_key, sha256(convert_to($2::text || '-' || copy::text, 'UTF8')), source.schema_version,
			source.contract_generation + $4, source.scheduled_for, source.observed_at, source.received_at,
			CASE WHEN $5::text = '' THEN source.scope_sha256 ELSE sha256(convert_to($5::text, 'UTF8')) END,
			source.completeness_id, source.continuity_id, source.payload_id, source.evidence_sha256,
			coalesce($6::timestamptz, source.source_event_at),
			source.provenance_id, source.fence_epoch, source.projection_generation
		FROM source_observations AS source
		CROSS JOIN generate_series(1, $3::int) AS copy
		LEFT JOIN LATERAL (
			SELECT generation.provider_id, generation.observation_kind_id
			FROM observation_contract_generations AS generation
			JOIN source_observation_kinds AS kind ON kind.id = generation.observation_kind_id
			WHERE kind.name = $7::text
			LIMIT 1
		) AS contract ON true
		WHERE source.id = $1
		ORDER BY copy
		RETURNING id`, sourceID, key, count, variant.generationShift, variant.scope, variant.sourceEventAt, string(variant.kind))
}

func finalizeApplicationsDirect(t *testing.T, pool *pgxpool.Pool, observationID int64, applications []Application) {
	t.Helper()

	require.NoError(t, dbx.InPgxTx(t.Context(), pool, func(tx dbx.Tx) error {
		return writeFinalizeApplications(t.Context(), tx, &Observation{ID: observationID}, applications)
	}))
}

func publishFinalizedPosts(
	ctx context.Context,
	t *testing.T,
	pool *pgxpool.Pool,
	repo *Repository,
	proof *contract.LeaseProof,
	applications []Application,
	postIDs ...string,
) []int64 {
	t.Helper()

	ids := make([]int64, 0, len(postIDs))

	for i, postID := range postIDs {
		if i > 0 {
			*proof = advanceLease(ctx, t, pool, proof, time.Minute)
		}

		id := publishOne(ctx, t, repo, proof, postID)
		batch, err := repo.ClaimBatch(ctx, claimOptions())
		require.NoError(t, err)
		require.Len(t, batch.Claims, 1)

		_, err = repo.Finalize(ctx, Claim{
			ConsumerName:  batch.ConsumerName,
			ObservationID: id,
			LeaseToken:    batch.Claims[0].LeaseToken,
		}, func(context.Context, dbx.Tx, *Observation) (ReconcileResult, error) {
			return ReconcileResult{Applications: applications}, nil
		})
		require.NoError(t, err)

		ids = append(ids, id)
	}

	return ids
}

func releaseRetentionProtection(t *testing.T, pool *pgxpool.Pool) {
	t.Helper()

	_, err := pool.Exec(t.Context(), `UPDATE youtube_collection_projection_generations SET status='RETIRED';
		UPDATE youtube_collection_job_leases SET slot_state='IDLE',owner_instance=NULL,lease_expires_at=NULL,retry_not_before=NULL`)
	require.NoError(t, err)
}

func queryInt64s(t *testing.T, pool *pgxpool.Pool, query string, args ...any) []int64 {
	t.Helper()

	rows, err := pool.Query(t.Context(), query, args...)
	require.NoError(t, err)

	defer rows.Close()

	out := []int64{}

	for rows.Next() {
		var id int64

		require.NoError(t, rows.Scan(&id))

		out = append(out, id)
	}

	require.NoError(t, rows.Err())

	return out
}

func repeatObservationIDs(t *testing.T, pool *pgxpool.Pool) []int64 {
	t.Helper()

	return queryInt64s(t, pool, `SELECT observation_id FROM source_observation_repeats ORDER BY observation_id`)
}

func repeatHeadObservationIDs(t *testing.T, pool *pgxpool.Pool) []int64 {
	t.Helper()

	return queryInt64s(t, pool, `SELECT observation_id FROM source_observation_repeat_heads ORDER BY observation_id`)
}

func observationIDs(t *testing.T, pool *pgxpool.Pool) []int64 {
	t.Helper()

	return queryInt64s(t, pool, `SELECT id FROM source_observations ORDER BY id`)
}

func assertRepeatObservation(t *testing.T, pool *pgxpool.Pool, observationID int64) {
	t.Helper()

	require.Contains(t, repeatObservationIDs(t, pool), observationID)
	require.Empty(t, applicationEntityKinds(t, pool, observationID))
}

func applicationEntityKinds(t *testing.T, pool *pgxpool.Pool, observationID int64) []string {
	t.Helper()

	var kinds []string

	require.NoError(t, pool.QueryRow(t.Context(), `SELECT coalesce(array_agg(kind.name ORDER BY kind.name), '{}')
		FROM source_observation_applications AS application
		JOIN source_observation_entity_kinds AS kind ON kind.id = application.entity_kind_id
		WHERE application.observation_id = $1`, observationID).Scan(&kinds))

	return kinds
}
