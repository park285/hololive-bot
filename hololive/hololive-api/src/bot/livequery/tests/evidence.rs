use super::*;

const NONE: Diagnostics = Diagnostics {
    retained_orphan_ends: 0,
    ended_pending_ends: 0,
    ended_head_mismatches: 0,
};

struct Evidence {
    name: &'static str,
    live: bool,
    sql: &'static str,
    status: Status,
    reason: Reason,
    items: usize,
    diagnostics: Diagnostics,
}

const CASES: [Evidence; 26] = [
    Evidence {
        name: "verified channel page without raw rows",
        live: false,
        sql: "",
        status: Status::Complete,
        reason: Reason::Covered,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "fresh canonical live",
        live: true,
        sql: "",
        status: Status::Complete,
        reason: Reason::Covered,
        items: 1,
        diagnostics: NONE,
    },
    Evidence {
        name: "positive without channel confirmation",
        live: true,
        sql: "DELETE FROM youtube_channel_live_checks",
        status: Status::Partial,
        reason: Reason::Incomplete,
        items: 1,
        diagnostics: NONE,
    },
    Evidence {
        name: "positive without check target",
        live: true,
        sql: "DELETE FROM youtube_collection_targets WHERE observation_kind='channel_live_check'",
        status: Status::Partial,
        reason: Reason::Uncollected,
        items: 1,
        diagnostics: NONE,
    },
    Evidence {
        name: "selected live needs positive confirmation",
        live: false,
        sql: "UPDATE youtube_channel_live_checks SET outcome='LIVE_VIDEO',selected_video_id='selected01'",
        status: Status::Unavailable,
        reason: Reason::Incomplete,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "unknown replaces a negative",
        live: false,
        sql: "UPDATE youtube_channel_live_checks SET outcome='UNKNOWN',unknown_reason='request_failed',channel_identity_confirmed=false",
        status: Status::Unavailable,
        reason: Reason::Incomplete,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "absence slot cannot cover a channel",
        live: false,
        sql: r#"DELETE FROM youtube_channel_live_checks;
 INSERT INTO youtube_live_absence_slots(observation_id,scheduled_for,evidence_sha256,effective_at,received_at,scope_sha256,coverage)
 VALUES(900001,now(),decode(repeat('b',64),'hex'),now(),now(),decode(repeat('c',64),'hex'),'{"requested_channel_ids":["UC_live_query"],"filters":{"statuses":["LIVE"]}}')"#,
        status: Status::Unavailable,
        reason: Reason::Incomplete,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "uncollected",
        live: false,
        sql: "DELETE FROM youtube_collection_targets",
        status: Status::Unavailable,
        reason: Reason::Uncollected,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "expired projection",
        live: false,
        sql: "UPDATE youtube_collection_projection_generations SET valid_until=now()-interval '1 second'",
        status: Status::Unavailable,
        reason: Reason::InvalidProjection,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "metadata cannot renew positive",
        live: true,
        sql: "UPDATE youtube_live_reconciliation_heads SET last_live_positive_at=now()-interval '6 minutes'",
        status: Status::Unavailable,
        reason: Reason::Stale,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "verified end after lagged positive",
        live: true,
        sql: "UPDATE youtube_live_sessions SET status='ENDED',ended_at=now()-interval '2 days';
 UPDATE youtube_live_reconciliation_heads SET status='ENDED',ended_at=now()-interval '2 days',end_reason='EXPLICIT_END',
 last_live_positive_at=now()-interval '2 days'+interval '2 minutes',last_live_positive_seen_at=now()-interval '2 days'+interval '2 minutes'",
        status: Status::Complete,
        reason: Reason::Covered,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "missing head",
        live: true,
        sql: "DELETE FROM youtube_live_reconciliation_heads",
        status: Status::Unavailable,
        reason: Reason::Inconsistent,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "pending head without session",
        live: true,
        sql: "DELETE FROM youtube_live_sessions;
 INSERT INTO youtube_live_pending_ends(video_id,channel_id,kind,observation_id,effective_at,received_at,scheduled_for,negative_eligible,scope_covers)
 VALUES('livequery01','UC_live_query','EXPLICIT_END',900002,now(),now(),now(),true,true)",
        status: Status::Unavailable,
        reason: Reason::Inconsistent,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "ended session live head",
        live: true,
        sql: "UPDATE youtube_live_sessions SET status='ENDED'",
        status: Status::Complete,
        reason: Reason::Covered,
        items: 0,
        diagnostics: Diagnostics { ended_head_mismatches: 1, ..NONE },
    },
    Evidence {
        name: "future positive",
        live: true,
        sql: "UPDATE youtube_live_reconciliation_heads SET last_live_positive_at=now()+interval '1 minute'",
        status: Status::Unavailable,
        reason: Reason::InvalidClock,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "future receive",
        live: true,
        sql: "UPDATE youtube_live_reconciliation_heads SET last_live_positive_seen_at=now()+interval '1 minute'",
        status: Status::Unavailable,
        reason: Reason::InvalidClock,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "future start",
        live: true,
        sql: "UPDATE youtube_live_sessions SET started_at=now()+interval '1 minute'",
        status: Status::Unavailable,
        reason: Reason::InvalidClock,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "nullable actual start",
        live: true,
        sql: "UPDATE youtube_live_sessions SET started_at=NULL",
        status: Status::Complete,
        reason: Reason::Covered,
        items: 1,
        diagnostics: NONE,
    },
    Evidence {
        name: "old coverage replay",
        live: false,
        sql: "UPDATE youtube_channel_live_checks SET effective_at=now()-interval '6 minutes',scheduled_for=now()-interval '6 minutes',received_at=now()",
        status: Status::Unavailable,
        reason: Reason::Incomplete,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "future coverage",
        live: false,
        sql: "UPDATE youtube_channel_live_checks SET effective_at=now()+interval '1 minute',scheduled_for=now()+interval '1 minute'",
        status: Status::Unavailable,
        reason: Reason::Incomplete,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "future coverage receipt",
        live: false,
        sql: "UPDATE youtube_channel_live_checks SET received_at=now()+interval '1 minute'",
        status: Status::Unavailable,
        reason: Reason::Incomplete,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "future checked fact",
        live: false,
        sql: "UPDATE youtube_channel_live_checks SET observed_at=now()+interval '1 minute'",
        status: Status::Unavailable,
        reason: Reason::Incomplete,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "old checked fact",
        live: false,
        sql: "UPDATE youtube_channel_live_checks SET observed_at=now()-interval '6 minutes'",
        status: Status::Unavailable,
        reason: Reason::Incomplete,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "old receipt",
        live: false,
        sql: "UPDATE youtube_channel_live_checks SET received_at=now()-interval '6 minutes'",
        status: Status::Unavailable,
        reason: Reason::Incomplete,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "pending end even after grace",
        live: true,
        sql: "INSERT INTO youtube_live_pending_ends(video_id,channel_id,kind,observation_id,effective_at,received_at,scheduled_for,negative_eligible,scope_covers)
 VALUES('livequery01','UC_live_query','EXPLICIT_END',900002,now(),now(),now(),true,true)",
        status: Status::Unavailable,
        reason: Reason::ConfirmingEnd,
        items: 0,
        diagnostics: NONE,
    },
    Evidence {
        name: "end before first positive",
        live: false,
        sql: "INSERT INTO youtube_live_pending_ends(video_id,channel_id,kind,observation_id,effective_at,received_at,scheduled_for,negative_eligible,scope_covers)
 VALUES('earlyquery','UC_live_query','EXPLICIT_END',900003,now(),now(),now(),true,true)",
        status: Status::Complete,
        reason: Reason::Covered,
        items: 0,
        diagnostics: Diagnostics { retained_orphan_ends: 1, ..NONE },
    },
];

#[tokio::test]
async fn evidence_maps_to_status_reason_items_and_diagnostics() {
    for case in CASES {
        let steps: Vec<&str> = [COVERAGE, if case.live { LIVE } else { "" }, case.sql]
            .into_iter()
            .filter(|step| !step.is_empty())
            .collect();
        let fixture = Fixture::new(&steps).await;
        let snapshot = fixture.query(Scope::All, MAX_ITEMS).await;
        let name = case.name;
        assert_eq!(snapshot.status, case.status, "{name}");
        assert_eq!(snapshot.channels.len(), 1, "{name}");
        assert_eq!(snapshot.channels[0].reason, case.reason, "{name}");
        assert_eq!(snapshot.items.len(), case.items, "{name}");
        assert_eq!(snapshot.diagnostic_counts(), case.diagnostics, "{name}");
        if name == "nullable actual start" {
            assert_eq!(snapshot.items[0].started_at, None);
        }
    }
}
