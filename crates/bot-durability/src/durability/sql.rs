use std::sync::LazyLock;

pub(super) const INBOX_OWNED: &str = include_str!("queries/inbox_owned.sql");
pub(super) const COMMAND_EXECUTION_CLAIM: &str =
    include_str!("queries/command_execution_claim.sql");
pub(super) const COMMAND_EXECUTION_COMPLETE: &str =
    include_str!("queries/command_execution_complete.sql");
pub(super) const COMMAND_EXECUTION_EXPIRE_STALE: &str =
    include_str!("queries/command_execution_expire_stale.sql");
pub(super) const COMMAND_EXECUTION_HEARTBEAT: &str =
    include_str!("queries/command_execution_heartbeat.sql");
pub(super) const COMMAND_EXECUTION_INTERRUPT: &str =
    include_str!("queries/command_execution_interrupt.sql");
pub(super) const COMMAND_EXECUTION_STATE: &str =
    include_str!("queries/command_execution_state.sql");
pub(super) const DURABLE_PRUNE_COMMAND: &str = include_str!("queries/durable_prune_command.sql");
pub(super) const DURABLE_PRUNE_INBOX: &str = include_str!("queries/durable_prune_inbox.sql");
pub(super) const DURABLE_PRUNE_OUTBOX: &str = include_str!("queries/durable_prune_outbox.sql");
pub(super) const INBOX_ABANDON: &str = include_str!("queries/inbox_abandon.sql");
pub(super) const INBOX_ADMIT: &str = include_str!("queries/inbox_admit.sql");
pub(super) static INBOX_CLAIM: LazyLock<String> =
    LazyLock::new(|| compose(include_str!("queries/inbox_claim.sql")));
pub(super) const INBOX_COMPLETE: &str = include_str!("queries/inbox_complete.sql");
pub(super) const INBOX_HEAD_ADVANCE: &str = include_str!("queries/inbox_head_advance.sql");
pub(super) const INBOX_HEAD_REMOVE: &str = include_str!("queries/inbox_head_remove.sql");
pub(super) const INBOX_HEAD_SUCCESSOR: &str = include_str!("queries/inbox_head_successor.sql");
pub(super) const INBOX_HEARTBEAT: &str = include_str!("queries/inbox_heartbeat.sql");
pub(super) const INBOX_INSTALL_HEAD: &str = include_str!("queries/inbox_install_head.sql");
pub(super) static INBOX_READY_SNAPSHOT: LazyLock<String> =
    LazyLock::new(|| compose(include_str!("queries/inbox_ready_snapshot.sql")));
pub(super) const INBOX_RECLAIM_CANDIDATES: &str =
    include_str!("queries/inbox_reclaim_candidates.sql");
pub(super) const INBOX_RECLAIM_DEAD: &str = include_str!("queries/inbox_reclaim_dead.sql");
pub(super) const INBOX_RECLAIM_RETRY: &str = include_str!("queries/inbox_reclaim_retry.sql");
pub(super) const INBOX_RELEASE_RETRY: &str = include_str!("queries/inbox_release_retry.sql");
pub(super) const INBOX_RELEASE: &str = include_str!("queries/inbox_release.sql");
pub(super) const OFFICIAL_IMAGE_GET: &str = include_str!("queries/official_image_get.sql");
pub(super) const OFFICIAL_IMAGE_PRUNE: &str = include_str!("queries/official_image_prune.sql");
pub(super) const OFFICIAL_IMAGE_PUT: &str = include_str!("queries/official_image_put.sql");
pub(super) const PING: &str = include_str!("queries/ping.sql");
pub(super) static REPLY_OUTBOX_CLAIM_CANDIDATE: LazyLock<String> =
    LazyLock::new(|| compose(include_str!("queries/reply_outbox_claim_candidate.sql")));
pub(super) static REPLY_OUTBOX_ROOM_HEADS: LazyLock<String> =
    LazyLock::new(|| compose(include_str!("queries/reply_outbox_room_heads.sql")));
pub(super) static REPLY_OUTBOX_CLAIM_POLICY: LazyLock<String> =
    LazyLock::new(|| compose(include_str!("queries/reply_outbox_claim_policy.sql")));
pub(super) const REPLY_OUTBOX_CLAIM_SAFETY_REVIEW: &str =
    include_str!("queries/reply_outbox_claim_safety_review.sql");
pub(super) const REPLY_OUTBOX_CLAIM: &str = include_str!("queries/reply_outbox_claim.sql");
pub(super) const REPLY_OUTBOX_CONFLICT: &str = include_str!("queries/reply_outbox_conflict.sql");
pub(super) const REPLY_OUTBOX_DISCARD_AUDIT: &str =
    include_str!("queries/reply_outbox_discard_audit.sql");
pub(super) const REPLY_OUTBOX_DISCARD: &str = include_str!("queries/reply_outbox_discard.sql");
pub(super) static REPLY_OUTBOX_HANDOFF_CLAIM: LazyLock<String> =
    LazyLock::new(|| compose(include_str!("queries/reply_outbox_handoff_claim.sql")));
pub(super) const REPLY_OUTBOX_HANDOFF_REQUEUE: &str =
    include_str!("queries/reply_outbox_handoff_requeue.sql");
pub(super) const REPLY_OUTBOX_HANDOFF_RESCHEDULE: &str =
    include_str!("queries/reply_outbox_handoff_reschedule.sql");
pub(super) const REPLY_OUTBOX_HANDOFF_SETTLE: &str =
    include_str!("queries/reply_outbox_handoff_settle.sql");
pub(super) const REPLY_OUTBOX_HANDOFF_TERMINAL: &str =
    include_str!("queries/reply_outbox_handoff_terminal.sql");
pub(super) const REPLY_OUTBOX_INSERT: &str = include_str!("queries/reply_outbox_insert.sql");
pub(super) const REPLY_OUTBOX_MEDIA_INSERT: &str =
    include_str!("queries/reply_outbox_media_insert.sql");
pub(super) const REPLY_OUTBOX_MEDIA_READ: &str =
    include_str!("queries/reply_outbox_media_read.sql");
pub(super) const REPLY_OUTBOX_MEDIA_LEGACY: &str =
    include_str!("queries/reply_outbox_media_legacy.sql");
pub(super) const REPLY_OUTBOX_MEDIA_UPGRADE: &str =
    include_str!("queries/reply_outbox_media_upgrade.sql");
pub(super) const REPLY_OUTBOX_MANUAL_REVIEW_LIST: &str =
    include_str!("queries/reply_outbox_manual_review_list.sql");
pub(super) const REPLY_OUTBOX_MANUAL_REVIEW_DELIVERIES: &str =
    include_str!("queries/reply_outbox_manual_review_deliveries.sql");
pub(super) const REPLY_OUTBOX_MANUAL_REVIEW_STATS: &str =
    include_str!("queries/reply_outbox_manual_review_stats.sql");
pub(super) const REPLY_OUTBOX_OPERATOR_TARGET: &str =
    include_str!("queries/reply_outbox_operator_target.sql");
pub(super) static REPLY_OUTBOX_READY_SNAPSHOT: LazyLock<String> =
    LazyLock::new(|| compose(include_str!("queries/reply_outbox_ready_snapshot.sql")));
pub(super) static REPLY_OUTBOX_RECLAIM_CANDIDATES: LazyLock<String> =
    LazyLock::new(|| compose(include_str!("queries/reply_outbox_reclaim_candidates.sql")));
pub(super) static REPLY_OUTBOX_RECLAIM_REQUEUE: LazyLock<String> =
    LazyLock::new(|| compose(include_str!("queries/reply_outbox_reclaim_requeue.sql")));
pub(super) const REPLY_OUTBOX_RECLAIM_REVIEW: &str =
    include_str!("queries/reply_outbox_reclaim_review.sql");
pub(super) const REPLY_OUTBOX_REPLAY_GRANT_AUDIT: &str =
    include_str!("queries/reply_outbox_replay_grant_audit.sql");
pub(super) const REPLY_OUTBOX_REPLAY_GRANT: &str =
    include_str!("queries/reply_outbox_replay_grant.sql");
pub(super) const REPLY_OUTBOX_SETTLE_ACCEPTED: &str =
    include_str!("queries/reply_outbox_settle_accepted.sql");
pub(super) const REPLY_OUTBOX_SETTLE_RETRY: &str =
    include_str!("queries/reply_outbox_settle_retry.sql");
pub(super) const REPLY_OUTBOX_SETTLE: &str = include_str!("queries/reply_outbox_settle.sql");
pub(super) const REPLY_OUTBOX_SETTLE_TERMINAL: &str =
    include_str!("queries/reply_outbox_settle_terminal.sql");
pub(super) const WEBHOOK_NONCE_PRUNE: &str = include_str!("queries/webhook_nonce_prune.sql");
pub(super) const WEBHOOK_NONCE_RESERVE: &str = include_str!("queries/webhook_nonce_reserve.sql");

const FRAGMENTS: [(&str, &str); 9] = [
    (
        "{{inbox_ready_relation}}",
        include_str!("queries/inbox_ready_relation.sql"),
    ),
    (
        "{{reply_ready_relation}}",
        include_str!("queries/reply_ready_relation.sql"),
    ),
    (
        "{{reply_due_relation}}",
        include_str!("queries/reply_due_relation.sql"),
    ),
    (
        "{{reply_is_head}}",
        include_str!("queries/reply_is_head.sql"),
    ),
    (
        "{{reply_active_statuses}}",
        include_str!("queries/reply_active_statuses.sql"),
    ),
    (
        "{{reply_due_statuses}}",
        include_str!("queries/reply_due_statuses.sql"),
    ),
    (
        "{{official_unconfirmed}}",
        include_str!("queries/reply_official_unconfirmed.sql"),
    ),
    (
        "{{safety_expired}}",
        include_str!("queries/reply_safety_expired.sql"),
    ),
    (
        "{{replay_window_closed}}",
        include_str!("queries/reply_replay_window_closed.sql"),
    ),
];

fn compose(template: &str) -> String {
    let composed = FRAGMENTS
        .iter()
        .fold(template.to_owned(), |sql, (marker, fragment)| {
            sql.replace(marker, fragment)
        });
    assert!(
        !composed.contains("{{"),
        "durability SQL template has an unresolved fragment"
    );
    composed
}
