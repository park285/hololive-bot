use std::collections::BTreeMap;

use super::*;

const ENDED_BOTH: &str = "UPDATE youtube_live_sessions SET status='ENDED'; UPDATE youtube_live_reconciliation_heads SET status='ENDED'";
const UPCOMING: &str = "UPDATE youtube_live_sessions SET status='UPCOMING'; UPDATE youtube_live_reconciliation_heads SET status='UPCOMING',last_upcoming_positive_at=last_live_positive_at,last_live_positive_at=NULL";
const AFTER_POSITIVE: &str = "1 second";
const END: &str = "EXPLICIT_END";
const CANCEL: &str = "EXPLICIT_CANCEL";
const OTHER: &str = "UC_other_query";

const NONE: Diagnostics = Diagnostics {
    retained_orphan_ends: 0,
    ended_pending_ends: 0,
    ended_head_mismatches: 0,
};
const ENDED: Diagnostics = Diagnostics {
    ended_pending_ends: 1,
    ..NONE
};
const ENDED_MISMATCH: Diagnostics = Diagnostics {
    ended_pending_ends: 1,
    ended_head_mismatches: 1,
    ..NONE
};

struct Retained {
    name: &'static str,
    state: &'static str,
    offset: &'static str,
    kind: &'static str,
    channel: &'static str,
    outcome: (Status, Reason, usize),
    diagnostics: Diagnostics,
}

const COVERED_LIVE: (Status, Reason, usize) = (Status::Complete, Reason::Covered, 1);
const COVERED_EMPTY: (Status, Reason, usize) = (Status::Complete, Reason::Covered, 0);
const CONFIRMING: (Status, Reason, usize) = (Status::Unavailable, Reason::ConfirmingEnd, 0);
const INCONSISTENT: (Status, Reason, usize) = (Status::Unavailable, Reason::Inconsistent, 0);

const RETAINED: [Retained; 10] = [
    Retained {
        name: "newer repeated end after terminal state",
        state: ENDED_BOTH,
        offset: AFTER_POSITIVE,
        kind: END,
        channel: CHANNEL,
        outcome: COVERED_EMPTY,
        diagnostics: ENDED,
    },
    Retained {
        name: "older end loses to live positive",
        state: "",
        offset: "-1 second",
        kind: END,
        channel: CHANNEL,
        outcome: COVERED_LIVE,
        diagnostics: NONE,
    },
    Retained {
        name: "same-time end loses to live positive",
        state: "",
        offset: "0 seconds",
        kind: END,
        channel: CHANNEL,
        outcome: COVERED_LIVE,
        diagnostics: NONE,
    },
    Retained {
        name: "newer end remains unresolved",
        state: "",
        offset: AFTER_POSITIVE,
        kind: END,
        channel: CHANNEL,
        outcome: CONFIRMING,
        diagnostics: NONE,
    },
    Retained {
        name: "upcoming positive defeats older cancel",
        state: UPCOMING,
        offset: "-1 second",
        kind: CANCEL,
        channel: CHANNEL,
        outcome: COVERED_EMPTY,
        diagnostics: NONE,
    },
    Retained {
        name: "newer cancel remains unresolved",
        state: UPCOMING,
        offset: AFTER_POSITIVE,
        kind: CANCEL,
        channel: CHANNEL,
        outcome: CONFIRMING,
        diagnostics: NONE,
    },
    Retained {
        name: "channel mismatch survives obsolete end",
        state: "",
        offset: "-1 second",
        kind: END,
        channel: "UC_other",
        outcome: INCONSISTENT,
        diagnostics: NONE,
    },
    Retained {
        name: "ended session live head",
        state: "UPDATE youtube_live_sessions SET status='ENDED'",
        offset: "-1 second",
        kind: END,
        channel: CHANNEL,
        outcome: COVERED_EMPTY,
        diagnostics: ENDED_MISMATCH,
    },
    Retained {
        name: "ended session missing head",
        state: "UPDATE youtube_live_sessions SET status='ENDED'; DELETE FROM youtube_live_reconciliation_heads",
        offset: AFTER_POSITIVE,
        kind: END,
        channel: CHANNEL,
        outcome: COVERED_EMPTY,
        diagnostics: ENDED_MISMATCH,
    },
    Retained {
        name: "live session missing head",
        state: "DELETE FROM youtube_live_reconciliation_heads",
        offset: AFTER_POSITIVE,
        kind: END,
        channel: CHANNEL,
        outcome: INCONSISTENT,
        diagnostics: NONE,
    },
];

async fn retained_count(fixture: &Fixture) -> i64 {
    let lease = fixture.db.pool().acquire().await.expect("admin lease");
    lease
        .query_one_unprepared(
            "SELECT count(*) FROM youtube_live_pending_ends WHERE video_id='livequery01'",
        )
        .await
        .expect("pending count")
        .get(0)
}

fn pending_insert(case: &Retained) -> String {
    format!(
        "INSERT INTO youtube_live_pending_ends
 (video_id,channel_id,kind,observation_id,effective_at,received_at,scheduled_for,negative_eligible,scope_covers)
 SELECT s.video_id,'{}','{}',900002,COALESCE(h.last_live_positive_at,h.last_upcoming_positive_at,now()-interval '30 seconds')+'{}'::interval,now(),now(),true,true
 FROM youtube_live_sessions s LEFT JOIN youtube_live_reconciliation_heads h USING(video_id) WHERE s.video_id='livequery01'",
        case.channel, case.kind, case.offset
    )
}

#[tokio::test]
async fn retained_pending_evidence() {
    for case in RETAINED {
        let insert = pending_insert(&case);
        let steps: Vec<&str> = [COVERAGE, LIVE, case.state, &insert]
            .into_iter()
            .filter(|step| !step.is_empty())
            .collect();
        let fixture = Fixture::new(&steps).await;
        let snapshot = fixture.query(Scope::All, MAX_ITEMS).await;
        let (status, reason, items) = case.outcome;
        let name = case.name;
        assert_eq!(snapshot.status, status, "{name}");
        assert_eq!(snapshot.channels[0].reason, reason, "{name}");
        assert_eq!(snapshot.items.len(), items, "{name}");
        assert_eq!(snapshot.diagnostic_counts(), case.diagnostics, "{name}");
        assert_eq!(retained_count(&fixture).await, 1, "{name}");
    }
}

type Want = &'static [(&'static str, Reason, Diagnostics)];

struct Cross {
    name: &'static str,
    other_org: &'static str,
    session: (&'static str, &'static str),
    queried: Option<&'static str>,
    status: Status,
    want: Want,
}

const CROSS: [Cross; 7] = [
    Cross {
        name: "pending channel query",
        other_org: "Hololive",
        session: (OTHER, "ENDED"),
        queried: Some(CHANNEL),
        status: Status::Complete,
        want: &[(CHANNEL, Reason::Covered, ENDED)],
    },
    Cross {
        name: "session channel query",
        other_org: "Hololive",
        session: (OTHER, "ENDED"),
        queried: Some(OTHER),
        status: Status::Complete,
        want: &[(OTHER, Reason::Covered, ENDED)],
    },
    Cross {
        name: "both channels in roster",
        other_org: "Hololive",
        session: (OTHER, "ENDED"),
        queried: None,
        status: Status::Complete,
        want: &[
            (CHANNEL, Reason::Covered, ENDED),
            (OTHER, Reason::Covered, ENDED),
        ],
    },
    Cross {
        name: "canonical channel outside operational roster",
        other_org: "VSpo",
        session: (OTHER, "ENDED"),
        queried: None,
        status: Status::Complete,
        want: &[(CHANNEL, Reason::Covered, ENDED)],
    },
    Cross {
        name: "canonical channel outside roster queried directly",
        other_org: "VSpo",
        session: (OTHER, "ENDED"),
        queried: Some(OTHER),
        status: Status::Complete,
        want: &[(OTHER, Reason::Covered, ENDED)],
    },
    Cross {
        name: "same channel counted once",
        other_org: "Hololive",
        session: (CHANNEL, "ENDED"),
        queried: None,
        status: Status::Complete,
        want: &[
            (CHANNEL, Reason::Covered, ENDED),
            (OTHER, Reason::Covered, NONE),
        ],
    },
    Cross {
        name: "live channel mismatch still blocks",
        other_org: "Hololive",
        session: (OTHER, "LIVE"),
        queried: None,
        status: Status::Unavailable,
        want: &[
            (CHANNEL, Reason::ConfirmingEnd, NONE),
            (OTHER, Reason::Inconsistent, NONE),
        ],
    },
];

fn cross_channel_seed(case: &Cross) -> String {
    let (session_channel, session_status) = case.session;
    format!(
        "INSERT INTO members(slug,channel_id,english_name,org,sync_source)
 VALUES('live-query-other','UC_other_query','Other Member','{}','manual');
 INSERT INTO youtube_collection_targets(projection_generation,subject_key,observation_kind,priority,poll_interval_ms,enabled,created_at)
 SELECT projection_generation,'UC_other_query',observation_kind,priority,poll_interval_ms,enabled,created_at FROM youtube_collection_targets WHERE subject_key='UC_live_query';
 INSERT INTO youtube_channel_live_checks(channel_id,provider,outcome,channel_identity_confirmed,evidence_sha256,scheduled_for,effective_at,observed_at,received_at)
 SELECT 'UC_other_query',provider,outcome,channel_identity_confirmed,evidence_sha256,scheduled_for,effective_at,observed_at,received_at FROM youtube_channel_live_checks WHERE channel_id='UC_live_query';
 UPDATE youtube_live_sessions SET channel_id='{session_channel}',status='{session_status}' WHERE video_id='livequery01';
 UPDATE youtube_live_reconciliation_heads SET status='{session_status}' WHERE video_id='livequery01';
 INSERT INTO youtube_live_pending_ends
 (video_id,channel_id,kind,observation_id,effective_at,received_at,scheduled_for,negative_eligible,scope_covers)
 VALUES('livequery01','UC_live_query','EXPLICIT_END',900002,now(),now(),now(),true,true)",
        case.other_org
    )
}

#[tokio::test]
async fn ended_pending_diagnostics_follow_both_channels() {
    for case in CROSS {
        let seed = cross_channel_seed(&case);
        let fixture = Fixture::new(&[COVERAGE, LIVE, &seed]).await;
        let scope = case
            .queried
            .map_or(Scope::All, |channel| member(&[channel], ""));
        let snapshot = fixture.query(scope, MAX_ITEMS).await;
        let got: BTreeMap<&str, (Reason, Diagnostics)> = snapshot
            .channels
            .iter()
            .map(|channel| {
                (
                    channel.channel_id.as_str(),
                    (channel.reason, channel.diagnostics),
                )
            })
            .collect();
        let want: BTreeMap<&str, (Reason, Diagnostics)> = case
            .want
            .iter()
            .map(|&(channel, reason, diagnostics)| (channel, (reason, diagnostics)))
            .collect();
        let name = case.name;
        assert_eq!(got, want, "{name}");
        assert_eq!(snapshot.status, case.status, "{name}");
        assert!(snapshot.items.is_empty(), "{name}");
        assert_eq!(retained_count(&fixture).await, 1, "{name}");
    }
}
