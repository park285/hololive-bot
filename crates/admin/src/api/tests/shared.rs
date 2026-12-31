use hololive_db::postgres::{Lease, Pool, Querier, Statement};
use hololive_dbtest::TestDatabase;
use hololive_model::contracts::alarm::CelebrationKind;
use hololive_shared::secret::Secret;
use hololive_store::kakaoroom::DeliveryPauses;
use hololive_store::member::{self, AliasKind, Error, NewMember};
use hololive_store::xspaces::{Cipher, Cookies, Sessions, Status};
use std::assert_matches;
use time::{Date, Month};

const ROLE: &str = "hololive_runtime";
const STORED: Statement = Statement::asset(
    "SELECT slug, channel_id, japanese_name, status, is_graduated, aliases::text, org, sync_source, units, official_link FROM members WHERE id = $1",
);
const PAUSE: Statement = Statement::asset(
    "INSERT INTO kakao_room_delivery_pauses (room_id, reason, paused_at) VALUES ($1, 'room_not_joined', $2::text::timestamptz)",
);

async fn leased(pool: &Pool) -> Lease {
    pool.acquire().await.expect("lease")
}

struct Fixture {
    _db: TestDatabase,
    admin: Pool,
    pool: Pool,
}

async fn fixture() -> Fixture {
    let db = TestDatabase::new().await;
    let admin = db.pool().clone();
    let pool = db.open_role_pool(ROLE).await;
    Fixture {
        _db: db,
        admin,
        pool,
    }
}

fn date(year: i32, month: Month, day: u8) -> Date {
    Date::from_calendar_date(year, month, day).expect("date")
}

fn suisei() -> NewMember {
    NewMember {
        name: "Hoshimachi Suisei".to_owned(),
        channel_id: "UC5CwaMl1eIgY8h02uZw7u8A".to_owned(),
        name_ko: "호시마치 스이세이".to_owned(),
        aliases: member::Aliases {
            ko: vec!["스이짱".to_owned()],
            ja: Vec::new(),
        },
        birthday: Some(date(2000, Month::March, 22)),
        debut_date: Some(date(2018, Month::March, 22)),
        ..NewMember::default()
    }
}

#[tokio::test]
async fn create_replays_identical_members_and_rejects_different_ones() {
    let fx = fixture().await;
    let before = member::count(&leased(&fx.pool).await).await.expect("count");
    let created = member::create_or_match(&leased(&fx.pool).await, &suisei())
        .await
        .expect("create");
    assert!(!created.replayed);
    let replayed = member::create_or_match(&leased(&fx.pool).await, &suisei())
        .await
        .expect("replay");
    assert_eq!((replayed.id, replayed.replayed), (created.id, true));
    let changed = NewMember {
        name_ja: "星街すいせい".to_owned(),
        ..suisei()
    };
    assert_matches!(
        member::create_or_match(&leased(&fx.pool).await, &changed).await,
        Err(Error::Conflict),
    );
    let lease = fx.admin.acquire().await.expect("lease");
    let row = lease.query_one(&STORED, &[&created.id]).await.expect("row");
    let japanese: Option<String> = row.get(2);
    let aliases: String = row.get(5);
    let units: Vec<String> = row.get(8);
    let link: Option<String> = row.get(9);
    assert_eq!(row.get::<_, String>(0), "Hoshimachi Suisei");
    assert_eq!(japanese, None);
    assert_eq!(
        (row.get::<_, String>(3), row.get::<_, bool>(4)),
        ("active".to_owned(), false)
    );
    assert_eq!(aliases, r#"{"ja": [], "ko": ["스이짱"]}"#);
    assert_eq!(
        (row.get::<_, String>(6), row.get::<_, String>(7)),
        ("Hololive".to_owned(), "manual".to_owned())
    );
    assert_eq!((units, link), (Vec::<String>::new(), None));
    assert_eq!(
        member::count(&leased(&fx.pool).await).await.expect("count"),
        before + 1
    );
}

#[tokio::test]
async fn mutations_update_one_member_or_report_it_missing() {
    let fx = fixture().await;
    let id = member::create_or_match(&leased(&fx.pool).await, &suisei())
        .await
        .expect("create")
        .id;
    member::set_graduation(&leased(&fx.pool).await, id, true)
        .await
        .expect("graduate");
    member::update_channel_id(&leased(&fx.pool).await, id, "UC-new")
        .await
        .expect("channel");
    member::update_name(&leased(&fx.pool).await, id, "Suisei")
        .await
        .expect("name");
    for _ in 0..2 {
        member::add_alias(&leased(&fx.pool).await, id, AliasKind::Ja, "すいちゃん")
            .await
            .expect("add");
    }
    member::remove_alias(&leased(&fx.pool).await, id, AliasKind::Ko, "스이짱")
        .await
        .expect("remove");
    member::remove_alias(&leased(&fx.pool).await, id, AliasKind::Ko, "없음")
        .await
        .expect("remove absent");
    let stored = member::load_all(&fx.pool).await.expect("load");
    let only = stored
        .iter()
        .find(|member| member.id == id)
        .expect("stored");
    assert!(only.is_graduated);
    assert_eq!(
        (only.channel_id.as_str(), only.name.as_str()),
        ("UC-new", "Suisei")
    );
    assert_eq!(only.aliases.ja, ["すいちゃん"]);
    assert_eq!(only.aliases.ko, Vec::<String>::new());
    let missing = i32::MAX;
    let lease = leased(&fx.pool).await;
    for result in [
        member::set_graduation(&lease, missing, false).await,
        member::update_channel_id(&lease, missing, "UC").await,
        member::update_name(&lease, missing, "x").await,
        member::add_alias(&lease, missing, AliasKind::Ko, "x").await,
        member::remove_alias(&lease, missing, AliasKind::Ja, "x").await,
    ] {
        assert_matches!(result, Err(Error::NotFound(found)) if found == missing);
    }
}

async fn create(pool: &Pool, member: &NewMember) -> i32 {
    member::create_or_match(&leased(pool).await, member)
        .await
        .expect("create")
        .id
}

#[tokio::test]
async fn celebrations_list_active_birthdays_and_past_debuts_by_day() {
    let fx = fixture().await;
    let first = create(&fx.pool, &suisei()).await;
    let later = NewMember {
        name: "Sakura Miko".to_owned(),
        channel_id: "UC-miko".to_owned(),
        birthday: Some(date(2000, Month::March, 5)),
        debut_date: Some(date(2026, Month::March, 1)),
        ..NewMember::default()
    };
    let second = create(&fx.pool, &later).await;
    let gone = NewMember {
        name: "Graduated".to_owned(),
        is_graduated: true,
        birthday: Some(date(2000, Month::March, 1)),
        ..NewMember::default()
    };
    create(&fx.pool, &gone).await;
    let entries = member::celebrations_in_month(&leased(&fx.pool).await, 3, 2026)
        .await
        .expect("month");
    let ours = [first, second];
    let seen: Vec<_> = entries
        .iter()
        .filter(|entry| ours.contains(&entry.member.id))
        .map(|entry| (entry.member.id, entry.kind, entry.day, entry.ordinal))
        .collect();
    assert_eq!(
        seen,
        [
            (second, CelebrationKind::Birthday, 5, 0),
            (first, CelebrationKind::Anniversary, 22, 8),
            (first, CelebrationKind::Birthday, 22, 0),
        ]
    );
    let days: Vec<_> = entries
        .iter()
        .map(|entry| (entry.day, entry.kind.into_str()))
        .collect();
    assert!(days.is_sorted(), "{days:?}");
    let april = member::celebrations_in_month(&leased(&fx.pool).await, 4, 2026)
        .await
        .expect("april");
    assert!(april.iter().all(|entry| !ours.contains(&entry.member.id)));
}

#[tokio::test]
async fn delivery_pauses_list_in_pause_order_and_resume_once() {
    let fx = fixture().await;
    let lease = fx.admin.acquire().await.expect("lease");
    for (room, at) in [
        ("room-b", "2026-11-25T02:00:00Z"),
        ("room-a", "2026-11-25T01:00:00Z"),
    ] {
        lease.execute(&PAUSE, &[&room, &at]).await.expect("pause");
    }
    let pauses = DeliveryPauses::new(fx.pool.clone());
    let listed = pauses.list().await.expect("list");
    let rooms: Vec<_> = listed.iter().map(|pause| pause.room_id.as_str()).collect();
    assert_eq!(rooms, ["room-a", "room-b"]);
    assert_eq!(listed[0].reason, "room_not_joined");
    assert_eq!(listed[0].paused_at.unix_timestamp(), 1_795_568_400);
    assert!(pauses.resume("room-a").await.expect("resume"));
    assert!(!pauses.resume("room-a").await.expect("again"));
}

#[tokio::test]
async fn session_status_reports_defaults_then_the_pending_candidate() {
    let fx = fixture().await;
    let sessions = Sessions::new(fx.pool.clone(), Cipher::new(&[7; 32]).expect("key"));
    let empty = sessions.status().await.expect("status");
    assert_eq!(
        (
            empty.available,
            empty.revision.as_str(),
            empty.state.as_str(),
            empty.candidate_state.as_str()
        ),
        (true, "0", "unconfigured", "idle")
    );
    let cookies =
        Cookies::new(Secret::new("a".repeat(40)), Secret::new("b".repeat(32))).expect("cookies");
    assert!(sessions.submit(&cookies, 0).await.expect("submit"));
    let pending = sessions.status().await.expect("pending");
    assert_eq!(
        (
            pending.revision.as_str(),
            pending.candidate_state.as_str(),
            pending.next_check_at
        ),
        ("1", "pending", None)
    );
    assert_eq!(Status::disabled().state, "disabled");
    assert!(!Status::disabled().available);
}

#[test]
fn revisions_must_be_canonical_non_negative_integers() {
    assert_eq!(hololive_store::xspaces::parse_revision("12"), Some(12));
    for raw in ["", "-1", "01", "+1", " 1", "1.0", "9223372036854775808"] {
        assert_eq!(
            hololive_store::xspaces::parse_revision(raw),
            None,
            "{raw:?}"
        );
    }
}
