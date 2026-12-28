use hololive_db::postgres::{self, Querier, Statement};
use hololive_dbtest::TestDatabase;
use hololive_store::member::{self, Member};

use super::{FakeReply, test_formatter, test_now};
use crate::handlers::fixture::FakeLookup;
use crate::handlers::lookup::{Target, resolve_target};
use crate::handlers::{HandlerError, LookupContext, LookupOutcome};
use crate::matcher::Group;
use crate::messaging::ErrorKey;

const REJECTED_QUERY: Statement = Statement::asset("SELECT 1 / 0");

fn member(id: i32, channel_id: &str, name: &str) -> Member {
    Member {
        id,
        channel_id: channel_id.to_owned(),
        name: name.to_owned(),
        ..Member::default()
    }
}

fn group(name: &str, members: Vec<Member>) -> Group {
    Group {
        name: name.to_owned(),
        members,
    }
}

#[tokio::test]
async fn a_target_is_a_group_with_members_or_an_active_member() {
    let formatter = test_formatter().await;
    let pekora = member(1, "UC1", "Pekora");
    let marine = member(2, "UC2", "Marine");
    let mut coco = member(3, "UC3", "Coco");
    coco.is_graduated = true;
    let lookup = FakeLookup::new(vec![pekora.clone(), marine.clone(), coco])
        .with_group("gen3", group("3기생", vec![pekora, marine]))
        .with_group("Marine", group("Marine", Vec::new()));
    let reply = FakeReply::plain();
    let ctx = LookupContext {
        lookup: &lookup,
        reply: &reply,
        formatter: &formatter,
        room: "room-target",
        now: test_now(),
    };
    let resolved = |name: &str, channel_ids: &[&str], group| {
        LookupOutcome::Resolved(Target {
            name: name.to_owned(),
            channel_ids: channel_ids.iter().map(|&id| id.to_owned()).collect(),
            group,
        })
    };

    for (query, want) in [
        ("gen3", resolved("3기생", &["UC1", "UC2"], true)),
        ("Marine", resolved("Marine", &["UC2"], false)),
        ("Coco", LookupOutcome::Handled),
    ] {
        let got = resolve_target(&ctx, query, "라이브").await.expect("target");
        assert_eq!(got, want, "{query}");
    }
    assert_eq!(
        reply.messages(),
        [formatter.resolve_error(ErrorKey::GraduatedMemberBlocked)]
    );
}

#[tokio::test]
async fn member_lookup_failures_log_the_database_cause_once() {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool("hololive_runtime").await;
    let rejected = pool
        .acquire()
        .await
        .expect("connection")
        .query_one(&REJECTED_QUERY, &[])
        .await
        .expect_err("rejected query");
    let refused = postgres::Error::Dial(std::io::Error::other("connection refused"));

    for (error, want) in [
        (
            rejected,
            "member lookup: load members: postgres: ERROR: division by zero (SQLSTATE 22012)",
        ),
        (
            refused,
            "member lookup: load members: postgres: dial: connection refused",
        ),
    ] {
        assert_eq!(
            HandlerError::Member(member::Error::Query(error)).log_text(),
            want
        );
    }
}
