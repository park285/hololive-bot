use hololive_collector_core::collection::{JobKind, Revoked};
use hololive_db::postgres::Querier;
use hololive_model::contracts::sourceobservation::{CollectionErrorCode, ObservationKind as Kind};

use crate::fixture::{
    CHANNEL_A, EXPIRE_LEASE, EXPIRE_PROJECTION, SCHEDULE, Target, community, exec, fixture,
    fixture_with, official,
};

use crate::{CandidatePage, CandidateRequest, Error, JobSpec, Repository};

const CHANNEL_B: &str = "channel:b";
const CHANNEL_C: &str = "channel:c";

async fn candidates(
    repository: &Repository,
    kind: JobKind,
    excluded: &[String],
    limit: usize,
) -> Result<CandidatePage, Error> {
    let generation = repository
        .current_projection_generation()
        .await
        .expect("generation");
    repository
        .candidates_for_projection(&CandidateRequest {
            generation,
            kind,
            excluded,
            limit,
        })
        .await
}

fn subjects(page: &CandidatePage) -> Vec<&str> {
    page.jobs.iter().map(JobSpec::subject).collect()
}

const fn target(subject: &'static str, kind: &'static str, enabled: bool) -> Target<'static> {
    Target {
        subject,
        kind,
        interval_ms: 60_000,
        enabled,
    }
}

#[tokio::test]
async fn candidates_are_empty_when_targets_are_missing_or_disabled() {
    let fixture = fixture_with(&[target(CHANNEL_A, "community_page", false)]).await;
    let disabled = candidates(&fixture.repository, JobKind::CommunityCollect, &[], 4)
        .await
        .expect("disabled page");
    assert!(disabled.jobs.is_empty() && !disabled.truncated);
    let missing = candidates(&fixture.repository, JobKind::YoutubejsChannelLive, &[], 4)
        .await
        .expect("missing page");
    assert!(missing.jobs.is_empty() && !missing.truncated);
}

const fn request(generation: i64, excluded: &[String], limit: usize) -> CandidateRequest<'_> {
    CandidateRequest {
        generation,
        kind: JobKind::CommunityCollect,
        excluded,
        limit,
    }
}

#[tokio::test]
async fn candidate_requests_are_checked_before_the_query() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let stale = fixture
        .repository
        .candidates_for_projection(&request(1_000_000, &[], 4))
        .await;
    assert_eq!(
        stale.err().and_then(|error| error.revoked()),
        Some(Revoked::ProjectionStale)
    );
    for (excluded, limit) in [
        (vec![], 0),
        (vec![], 11),
        (vec![" key".to_owned()], 4),
        ((0..5).map(|index| format!("k{index}")).collect(), 4),
    ] {
        let rejected = fixture
            .repository
            .candidates_for_projection(&request(fixture.generation, &excluded, limit))
            .await;
        assert!(
            matches!(rejected, Err(Error::InvalidJob(_))),
            "{excluded:?} {limit}"
        );
    }
}

#[tokio::test]
async fn candidates_truncate_and_skip_queued_keys_without_hiding_later_ones() {
    let fixture = fixture(&[
        (CHANNEL_A, "community_page"),
        (CHANNEL_B, "community_page"),
        (CHANNEL_C, "community_page"),
    ])
    .await;
    let page = candidates(&fixture.repository, JobKind::CommunityCollect, &[], 2)
        .await
        .expect("page");
    assert_eq!((page.jobs.len(), page.truncated), (2, true));
    let excluded = [community().key().to_owned()];
    let page = candidates(&fixture.repository, JobKind::CommunityCollect, &excluded, 2)
        .await
        .expect("page");
    assert!(!subjects(&page).contains(&CHANNEL_A));
    assert_eq!(subjects(&page).first(), Some(&CHANNEL_B));
}

#[tokio::test]
async fn a_global_job_uses_its_lease_subject_and_waits_until_due() {
    let fixture = fixture(&[
        (SCHEDULE, "schedule_snapshot"),
        ("other-schedule", "schedule_snapshot"),
    ])
    .await;
    let page = candidates(&fixture.repository, JobKind::OfficialSchedule, &[], 1)
        .await
        .expect("page");
    assert_eq!(subjects(&page), [SCHEDULE]);
    assert_eq!(page.jobs[0], official());
    let lease = fixture
        .repository
        .acquire(&official(), "collector-a")
        .await
        .expect("acquire");
    lease.complete_current().await.expect("complete");
    let page = candidates(&fixture.repository, JobKind::OfficialSchedule, &[], 1)
        .await
        .expect("page");
    assert!(page.jobs.is_empty() && !page.truncated);
}

#[tokio::test]
async fn mixed_bundle_intervals_are_a_candidate_contract_failure() {
    let fixture = fixture_with(&[
        Target {
            subject: "UC_A",
            kind: "channel_profile",
            interval_ms: 120_000,
            enabled: true,
        },
        target("UC_A", "channel_photo", true),
    ])
    .await;
    let failed = candidates(
        &fixture.repository,
        JobKind::YoutubejsChannelMetadata,
        &[],
        4,
    )
    .await;
    let Err(Error::CandidateContract(error)) = failed else {
        panic!("mixed intervals accepted: {failed:?}");
    };
    assert_eq!(error.code(), CollectionErrorCode::InternalInvariant);
    assert!(
        error.to_string().contains("mixed poll intervals"),
        "{error}"
    );
}

#[tokio::test]
async fn an_exact_snapshot_returns_only_the_leased_subject() {
    let fixture = fixture(&[(CHANNEL_A, "community_page"), (CHANNEL_B, "community_page")]).await;
    let lease = fixture
        .repository
        .acquire(&community(), "collector-a")
        .await
        .expect("acquire");
    let snapshot = lease.load_targets(10).await.expect("snapshot");
    assert_eq!(
        snapshot.roster(Kind::CommunityPage).expect("roster"),
        [CHANNEL_A]
    );
    assert_eq!(snapshot.generation(), fixture.generation);
}

#[tokio::test]
async fn a_projection_snapshot_reads_every_roster_and_enforces_the_cap() {
    let fixture = fixture(&[
        ("UC_A", "live_snapshot"),
        ("UC_B", "live_snapshot"),
        ("global:holodex_schedule", "schedule_snapshot"),
    ])
    .await;
    let spec = JobSpec::new(
        JobKind::HolodexSchedule,
        "global:holodex_schedule",
        std::time::Duration::from_mins(1),
    )
    .expect("spec");
    let lease = fixture
        .repository
        .acquire(&spec, "collector-a")
        .await
        .expect("acquire");
    let snapshot = lease.load_targets(3).await.expect("snapshot");
    assert_eq!(
        snapshot.roster(Kind::LiveSnapshot).expect("live"),
        ["UC_A", "UC_B"]
    );
    assert_eq!(
        snapshot.roster(Kind::Schedule).expect("schedule"),
        ["global:holodex_schedule"]
    );
    let capped = lease.load_targets(2).await;
    let Err(Error::Collect(error)) = capped else {
        panic!("cap not enforced: {capped:?}");
    };
    assert_eq!(error.code(), CollectionErrorCode::TargetRosterTooLarge);
}

#[tokio::test]
async fn a_snapshot_fails_closed_for_a_stale_projection_or_a_lost_lease() {
    let fixture = fixture(&[(CHANNEL_A, "community_page")]).await;
    let first = fixture
        .repository
        .acquire(&community(), "collector-a")
        .await
        .expect("acquire");
    exec(&fixture.pool, &EXPIRE_LEASE, community().key()).await;
    let second = fixture
        .repository
        .acquire(&community(), "collector-b")
        .await
        .expect("takeover");
    let lost = first.load_targets(10).await;
    assert_eq!(
        lost.err().and_then(|error| error.revoked()),
        Some(Revoked::FenceLost)
    );
    fixture
        .pool
        .acquire()
        .await
        .expect("lease")
        .execute(&EXPIRE_PROJECTION, &[&fixture.generation])
        .await
        .expect("expire projection");
    let stale = second.load_targets(10).await;
    assert_eq!(
        stale.err().and_then(|error| error.revoked()),
        Some(Revoked::ProjectionStale)
    );
}
