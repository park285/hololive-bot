use std::collections::HashMap;

use proptest::prelude::*;

use super::support::{Fixture, LEASE, broadcast, delivery};
use crate::ledger::Claim;

#[derive(Clone, Copy, Debug)]
enum Op {
    MarkNonReady { unit: usize, member: usize },
    RestoreRetry { unit: usize, member: usize },
    MakeDue { unit: usize, member: usize },
    MakeFuture { unit: usize, member: usize },
    Drain { worker: u8 },
    ReleaseLeased { worker: u8 },
    RecoverExpired,
}

fn ops_strategy(unit_count: usize, member_count: usize) -> impl Strategy<Value = Vec<Op>> {
    let op = prop_oneof![
        (0..unit_count, 0..member_count)
            .prop_map(|(unit, member)| Op::MarkNonReady { unit, member }),
        (0..unit_count, 0..member_count)
            .prop_map(|(unit, member)| Op::RestoreRetry { unit, member }),
        (0..unit_count, 0..member_count).prop_map(|(unit, member)| Op::MakeDue { unit, member }),
        (0..unit_count, 0..member_count).prop_map(|(unit, member)| Op::MakeFuture { unit, member }),
        (0u8..2).prop_map(|worker| Op::Drain { worker }),
        (0u8..2).prop_map(|worker| Op::ReleaseLeased { worker }),
        Just(Op::RecoverExpired),
    ];
    prop::collection::vec(op, 1..20)
}

struct MemberSql {
    unit: usize,
    member: usize,
    sql: &'static str,
}

fn member_sql(op: Op) -> Option<MemberSql> {
    match op {
        Op::MarkNonReady { unit, member } => Some(MemberSql {
            unit,
            member,
            sql:
                "UPDATE alarm_dispatch_deliveries SET status = 'quarantined', quarantined_at = now()
                  WHERE id = $1 AND status IN ('pending', 'retry')",
        }),
        Op::RestoreRetry { unit, member } => Some(MemberSql {
            unit,
            member,
            sql: "UPDATE alarm_dispatch_deliveries SET status = 'retry', quarantined_at = NULL
                  WHERE id = $1 AND status = 'quarantined'",
        }),
        Op::MakeDue { unit, member } => Some(MemberSql {
            unit,
            member,
            sql:
                "UPDATE alarm_dispatch_deliveries SET next_attempt_at = now() - interval '1 minute'
                  WHERE id = $1",
        }),
        Op::MakeFuture { unit, member } => Some(MemberSql {
            unit,
            member,
            sql: "UPDATE alarm_dispatch_deliveries SET next_attempt_at = now() + interval '1 hour'
                  WHERE id = $1",
        }),
        Op::Drain { .. } | Op::ReleaseLeased { .. } | Op::RecoverExpired => None,
    }
}

fn assert_claimed_valid(future_only: &[i64], already_leased: &[i64], item: &crate::ledger::Leased) {
    assert!(
        !future_only.contains(&item.delivery.unit.id),
        "claimed all-future unit {}",
        item.delivery.unit.id
    );
    assert!(
        !already_leased.contains(&item.delivery.claim.id),
        "double-claimed leased id {}",
        item.delivery.claim.id
    );
}

async fn apply_drain(fixture: &Fixture, worker: u8, held: &mut HashMap<String, Vec<Claim>>) {
    let name = if worker == 0 { "worker-a" } else { "worker-b" };
    let future_only = future_only_units(fixture).await;
    let already_leased = leased_ids(fixture).await;
    let drained = fixture
        .store
        .worker(name)
        .drain(16, LEASE)
        .await
        .expect("drain");
    assert_eq!(drained.rejected, Vec::new());
    for item in drained.leased {
        assert_claimed_valid(&future_only, &already_leased, &item);
        held.entry(name.to_owned())
            .or_default()
            .push(item.delivery.claim);
    }
}

async fn future_only_units(fixture: &Fixture) -> Vec<i64> {
    fixture
        .rows(
            "SELECT send_unit_id
             FROM alarm_dispatch_deliveries
             GROUP BY send_unit_id
             HAVING bool_and(status IN ('pending', 'retry') AND next_attempt_at > now())",
            &[],
        )
        .await
        .into_iter()
        .map(|row| row.get(0))
        .collect()
}

async fn leased_ids(fixture: &Fixture) -> Vec<i64> {
    fixture
        .rows(
            "SELECT id FROM alarm_dispatch_deliveries WHERE status = 'leased'",
            &[],
        )
        .await
        .into_iter()
        .map(|row| row.get(0))
        .collect()
}

async fn apply_release(fixture: &Fixture, worker: u8, held: &mut HashMap<String, Vec<Claim>>) {
    let name = if worker == 0 { "worker-a" } else { "worker-b" };
    let claims = held.remove(name).unwrap_or_default();
    if !claims.is_empty() {
        let _ = fixture.store.worker(name).release_leased(&claims).await;
    }
}

async fn apply_recover(fixture: &Fixture) {
    fixture
        .exec(
            "UPDATE alarm_dispatch_deliveries SET lock_expires_at = now() - interval '1 second'
             WHERE status = 'leased'",
            &[],
        )
        .await;
    let _ = fixture
        .store
        .recover_expired_leased(16)
        .await
        .expect("recover expired");
}

async fn apply_op(
    fixture: &Fixture,
    units: &[Vec<i64>],
    op: Op,
    held: &mut HashMap<String, Vec<Claim>>,
) {
    if let Some(update) = member_sql(op) {
        let id = units[update.unit][update.member];
        fixture.exec(update.sql, &[&id]).await;
        return;
    }
    match op {
        Op::Drain { worker } => apply_drain(fixture, worker, held).await,
        Op::ReleaseLeased { worker } => apply_release(fixture, worker, held).await,
        Op::RecoverExpired => apply_recover(fixture).await,
        _ => {}
    }
}

async fn assert_units_never_split(fixture: &Fixture) {
    type SeenMembers = HashMap<i64, Vec<(String, String)>>;
    let rows = fixture
        .rows(
            "SELECT send_unit_id, status::text, COALESCE(locked_by, '')
             FROM alarm_dispatch_deliveries",
            &[],
        )
        .await;
    let mut seen: SeenMembers = HashMap::new();
    for row in rows {
        let unit_id: i64 = row.get(0);
        seen.entry(unit_id)
            .or_default()
            .push((row.get(1), row.get(2)));
    }
    for members in seen.values() {
        let any_leased = members.iter().any(|(status, _)| status == "leased");
        if any_leased {
            let owner = &members[0].1;
            assert_ne!(owner, "");
            assert!(
                members
                    .iter()
                    .all(|(status, by)| status == "leased" && by == owner),
                "split send_unit observed: {members:?}"
            );
        }
    }
}

async fn run_multi_member_trace(member_count: usize, ops: Vec<Op>) {
    let fixture = Fixture::new().await;
    let items: Vec<_> = ["room-a", "room-b"]
        .into_iter()
        .flat_map(|room| {
            (0..member_count)
                .map(move |idx| delivery(room, broadcast(&format!("v-{idx}"), 5, "title"), &[]))
        })
        .collect();
    fixture.publish(&items).await;
    let rows = fixture
        .rows(
            "SELECT send_unit_id, id FROM alarm_dispatch_deliveries ORDER BY send_unit_id, id",
            &[],
        )
        .await;
    let mut by_unit: HashMap<i64, Vec<i64>> = HashMap::new();
    for row in rows {
        by_unit.entry(row.get(0)).or_default().push(row.get(1));
    }
    let units: Vec<Vec<i64>> = by_unit.into_values().collect();
    let mut held = HashMap::new();
    for op in ops {
        apply_op(&fixture, &units, op, &mut held).await;
        assert_units_never_split(&fixture).await;
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 16, ..ProptestConfig::default() })]
    #[test]
    fn claim_due_never_splits_multi_member_send_units(
        (member_count, ops) in (2usize..=4).prop_flat_map(|n| (Just(n), ops_strategy(2, n))),
    ) {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("build tokio runtime");
        runtime.block_on(run_multi_member_trace(member_count, ops));
    }
}
