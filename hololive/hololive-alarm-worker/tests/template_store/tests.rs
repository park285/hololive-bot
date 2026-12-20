use std::fmt::Write as _;

use hololive_db::postgres::{Pool, Querier, Statement};
use hololive_dbtest::{TestDatabase, install, migrations_dir, read_migrations};
use hololive_store::template::{
    AlarmAdded, AlarmCleared, AlarmDispatch, AlarmDispatchGroup, AlarmList, AlarmRemoved,
    AmbiguousMember, Calendar, Celebration, ChannelSchedule, Context, Error, Format, Help,
    LiveStreams, MemberDirectory, MemberLookup, MemberNoUpcoming, OutboxGroup, OutboxPost, Profile,
    Renderer, Request, TemplateKey, UpcomingStreams, XSpaceStarted,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use templates::{Entry, Key, Scope};
use templates_sqlite::{Operation, SnapshotPublisher, TemplateReader};

const ALARM_WORKER: &str = "hololive_alarm_worker";
const RUNTIME: &str = "hololive_runtime";
const ROLES: [&str; 2] = [ALARM_WORKER, RUNTIME];
const CHANNEL: &str = "UCtest-channel";
const MIGRATION: &str = include_str!(
    "../../../hololive-api/scripts/migrations/018_epoch4_notification_template_minijinja.sql"
);
const REVERT: &str = include_str!(
    "../../../hololive-api/scripts/migrations/revert/018_epoch4_notification_template_minijinja.sql"
);

const CONTRACT: &str = include_str!(
    "../../../hololive-api/scripts/migrations/contracts/018_epoch4_notification_template_minijinja.sql"
);
const DEFAULT_BODIES: Statement = Statement::asset(
    "SELECT t.template_key, t.format_variant, t.body, b.body
     FROM notification_templates t
     JOIN notification_templates_go_backup b USING (id)
     WHERE t.channel_id IS NULL
     ORDER BY t.template_key, t.format_variant",
);
const BODIES: Statement = Statement::asset(
    "SELECT template_key || '/' || format_variant || '/' || coalesce(channel_id, ''), body
     FROM notification_templates ORDER BY 1",
);
const INSERT: Statement = Statement::asset(
    "INSERT INTO notification_templates (template_key, channel_id, format_variant, body)
     VALUES ($1, $2, $3, $4)",
);
const UPDATE: Statement = Statement::asset(
    "UPDATE notification_templates SET body = $4
     WHERE template_key = $1 AND channel_id IS NOT DISTINCT FROM $2 AND format_variant = $3",
);
const DELETE: Statement = Statement::asset(
    "DELETE FROM notification_templates
     WHERE template_key = $1 AND channel_id IS NOT DISTINCT FROM $2 AND format_variant = $3",
);
const BACKUP_EXISTS: Statement =
    Statement::asset("SELECT to_regclass('public.notification_templates_go_backup') IS NOT NULL");

#[derive(Deserialize)]
struct Seed {
    key: String,
    format: String,
    go_body: String,
    body: String,
}

#[derive(Deserialize)]
struct Vector {
    key: String,
    name: String,
    context: serde_json::Value,
    plain: String,
    richtext: String,
}

fn seeds() -> Vec<Seed> {
    serde_json::from_str(include_str!(
        "../../../../crates/store/src/template/fixtures/seeds.json"
    ))
    .expect("seed fixture")
}

fn vectors() -> Vec<Vector> {
    serde_json::from_str(include_str!(
        "../../../../crates/store/src/template/fixtures/vectors.json"
    ))
    .expect("vector fixture")
}

fn typed<C: Context + DeserializeOwned>(
    key: TemplateKey,
    format: Format,
    raw: serde_json::Value,
) -> Request {
    let context: C = serde_json::from_value(raw).expect("typed context");
    Request::new(key, "", format, &context).expect("matching context")
}

fn request(key: TemplateKey, format: Format, raw: serde_json::Value) -> Request {
    match key {
        TemplateKey::OutboxVideo | TemplateKey::OutboxShorts | TemplateKey::OutboxCommunity => {
            typed::<OutboxPost>(key, format, raw)
        }
        TemplateKey::OutboxVideoGroup
        | TemplateKey::OutboxShortsGroup
        | TemplateKey::OutboxCommunityGroup => typed::<OutboxGroup>(key, format, raw),
        TemplateKey::AlarmDispatchNotification => typed::<AlarmDispatch>(key, format, raw),
        TemplateKey::AlarmDispatchNotificationGroup => {
            typed::<AlarmDispatchGroup>(key, format, raw)
        }
        TemplateKey::XSpaceStarted => typed::<XSpaceStarted>(key, format, raw),
        TemplateKey::CelebrationBirthday | TemplateKey::CelebrationAnniversary => {
            typed::<Celebration>(key, format, raw)
        }
        TemplateKey::CmdAlarmAdded => typed::<AlarmAdded>(key, format, raw),
        TemplateKey::CmdAlarmRemoved => typed::<AlarmRemoved>(key, format, raw),
        TemplateKey::CmdAlarmList => typed::<AlarmList>(key, format, raw),
        TemplateKey::CmdAlarmCleared => typed::<AlarmCleared>(key, format, raw),
        TemplateKey::CmdAmbiguousMember => typed::<AmbiguousMember>(key, format, raw),
        TemplateKey::CmdCalendar => typed::<Calendar>(key, format, raw),
        TemplateKey::CmdMemberDirectory => typed::<MemberDirectory>(key, format, raw),
        TemplateKey::CmdProfile => typed::<Profile>(key, format, raw),
        TemplateKey::CmdHelp => typed::<Help>(key, format, raw),
        TemplateKey::CmdLiveStreams => typed::<LiveStreams>(key, format, raw),
        TemplateKey::CmdUpcomingStreams => typed::<UpcomingStreams>(key, format, raw),
        TemplateKey::CmdChannelSchedule => typed::<ChannelSchedule>(key, format, raw),
        TemplateKey::CmdMemberNotLive | TemplateKey::CmdMemberNotFound => {
            typed::<MemberLookup>(key, format, raw)
        }
        TemplateKey::CmdMemberNoUpcoming => typed::<MemberNoUpcoming>(key, format, raw),
    }
}

async fn reader(db: &TestDatabase, role: &str) -> Renderer {
    let pool = if role == RUNTIME {
        db.open_session_pool(role).await
    } else {
        db.open_role_pool(role).await
    };
    hololive_dbtest::messages::renderer(&pool).await
}

fn lookup(name: &str) -> MemberLookup {
    MemberLookup {
        member_name: name.to_owned(),
    }
}

fn not_found(channel_id: &str, format: Format) -> Request {
    Request::new(
        TemplateKey::CmdMemberNotFound,
        channel_id,
        format,
        &lookup("페코라"),
    )
    .expect("member lookup context")
}

async fn write(pool: &Pool, statement: &Statement, channel_id: Option<&str>, body: &str) {
    let lease = pool.acquire().await.expect("admin lease");
    let params: [&(dyn hololive_db::postgres::ToSql + Sync); 4] = [
        &TemplateKey::CmdMemberNotFound.as_str(),
        &channel_id,
        &Format::Plain.as_str(),
        &body,
    ];
    lease
        .execute(statement, &params)
        .await
        .expect("write template");
}

async fn delete(pool: &Pool, channel_id: Option<&str>) {
    let lease = pool.acquire().await.expect("admin lease");
    lease
        .execute(
            &DELETE,
            &[
                &TemplateKey::CmdMemberNotFound.as_str(),
                &channel_id,
                &Format::Plain.as_str(),
            ],
        )
        .await
        .expect("delete template");
}

async fn bodies(pool: &Pool) -> Vec<(String, String)> {
    let lease = pool.acquire().await.expect("admin lease");
    lease
        .query(&BODIES, &[])
        .await
        .expect("bodies")
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect()
}

async fn before_backup_drop() -> TestDatabase {
    let db = TestDatabase::blank().await;
    let files: Vec<_> = read_migrations(&migrations_dir())
        .expect("migrations")
        .into_iter()
        .filter(|file| file.name.as_str() < "020_")
        .collect();
    install(db.pool(), &files)
        .await
        .expect("install through 019");
    db
}

#[tokio::test]
async fn migration_stores_converted_bodies_and_backs_up_the_go_originals() {
    let db = before_backup_drop().await;
    let lease = db.pool().acquire().await.expect("admin lease");
    let rows = lease.query(&DEFAULT_BODIES, &[]).await.expect("bodies");
    let mut seeds = seeds();
    seeds.sort_by(|a, b| (&a.key, &a.format).cmp(&(&b.key, &b.format)));
    assert_eq!(rows.len(), seeds.len());
    for (row, seed) in rows.iter().zip(&seeds) {
        let stored: (String, String, String, String) =
            (row.get(0), row.get(1), row.get(2), row.get(3));
        assert_eq!(
            (stored.0.as_str(), stored.1.as_str()),
            (seed.key.as_str(), seed.format.as_str())
        );
        assert_eq!(stored.2, seed.body, "{} {}", seed.key, seed.format);
        assert_eq!(stored.3, seed.go_body, "{} {}", seed.key, seed.format);
    }
    let contract: bool = lease
        .query_one_unprepared(CONTRACT)
        .await
        .expect("contract")
        .get(0);
    assert!(contract);
}

struct Expected {
    name: String,
    output: String,
}

fn vector_batch() -> (Vec<Request>, Vec<Expected>) {
    let mut requests = Vec::new();
    let mut outputs = Vec::new();
    for vector in vectors() {
        let key: TemplateKey = vector.key.parse().expect("vector key");
        for (format, output) in [
            (Format::Plain, vector.plain.clone()),
            (Format::RichText, vector.richtext.clone()),
        ] {
            requests.push(request(key, format, vector.context.clone()));
            outputs.push(Expected {
                name: format!("{key} {format} {}", vector.name),
                output,
            });
        }
    }
    (requests, outputs)
}

#[tokio::test]
async fn sqlite_preserves_every_literal_and_its_namespace() {
    let db = TestDatabase::new().await;
    let pool = db.open_session_pool(RUNTIME).await;
    let source = hololive_store::messagestrings::MessageStrings::load(&pool)
        .await
        .unwrap();
    let imported = hololive_dbtest::messages::renderer(&pool).await;
    assert_eq!(imported.strings().unwrap(), source);
}

#[tokio::test]
async fn every_reading_role_renders_the_go_outputs_from_the_migrated_rows() {
    let db = TestDatabase::new().await;
    let (requests, outputs) = vector_batch();
    for role in ROLES {
        let renderer = reader(&db, role).await;
        let results = renderer.render_batch(&requests).await.expect("batch");
        assert_eq!(results.len(), outputs.len());
        for (result, Expected { name, output }) in results.into_iter().zip(&outputs) {
            let text = result.unwrap_or_else(|error| panic!("{role} {name}: {error}"));
            assert_eq!(&text, output, "{role} {name}");
        }
    }
}

#[tokio::test]
async fn channel_rows_override_the_default_for_their_channel_and_format_only() {
    let db = TestDatabase::new().await;
    write(db.pool(), &INSERT, Some(CHANNEL), "채널 {{ member_name }}").await;
    for role in ROLES {
        let renderer = reader(&db, role).await;
        let channel = renderer
            .render(&not_found(CHANNEL, Format::Plain))
            .await
            .expect(role);
        assert_eq!(channel, "채널 페코라");
        let other = renderer
            .render(&not_found("UCother", Format::Plain))
            .await
            .expect(role);
        let default = renderer
            .render(&not_found("", Format::Plain))
            .await
            .expect(role);
        assert_eq!(other, default);
        assert_ne!(default, channel);
        let rich = renderer
            .render(&not_found(CHANNEL, Format::RichText))
            .await
            .expect(role);
        let rich_default = renderer
            .render(&not_found("", Format::RichText))
            .await
            .expect(role);
        assert_eq!(rich, rich_default);
    }
}

fn operation(base: i64, id: &str) -> Operation {
    Operation {
        expected_generation: base,
        id: id.into(),
        actor: "fixture".into(),
        reason: "template cutover".into(),
    }
}

async fn publish_channel_override(store: &templates_sqlite::SqliteStore) {
    let mut next = store.snapshot().bundle().clone();
    next.id = "updated".into();
    let channel = Scope::Channel(CHANNEL.into());
    next.entries.retain(|entry| entry.scope != channel);
    next.entries.push(Entry {
        key: Key::new(TemplateKey::CmdMemberNotFound.as_str(), "ko", "plain"),
        scope: channel,
        body: "둘 {{ member_name|displayline|mdsafe }}".into(),
    });
    let op = operation(1, "edit");
    let receipt = store.publish(op.clone(), next.clone()).await.unwrap();
    assert_eq!(store.publish(op, next).await.unwrap(), receipt);
}

#[tokio::test]
async fn sqlite_publications_survive_restart_and_never_mix_with_postgres() {
    let db = TestDatabase::new().await;
    let pool = db.open_session_pool(RUNTIME).await;
    write(db.pool(), &INSERT, Some(CHANNEL), "첫 {{ member_name }}").await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private/templates.db");
    let shared = dir.path().join("published");
    let store = hololive_dbtest::messages::install(&pool, &path).await;
    let publisher = SnapshotPublisher::open(&shared).await.unwrap();
    store.attach_publisher(publisher).await.unwrap();
    let worker = TemplateReader::open(&shared, hololive_store::template::contract().unwrap())
        .await
        .unwrap();
    let original = Renderer::new(worker.snapshot());
    let request = not_found(CHANNEL, Format::Plain);
    let before = original.render(&request).await.unwrap();
    assert_eq!(before, "첫 페코라");
    write(
        db.pool(),
        &UPDATE,
        Some(CHANNEL),
        "이관 이후 {{ member_name }}",
    )
    .await;
    delete(db.pool(), None).await;
    publish_channel_override(&store).await;
    assert_eq!(worker.refresh().await.unwrap(), 2);
    assert_eq!(original.render(&request).await.unwrap(), before);
    let updated = Renderer::new(worker.snapshot());
    assert_eq!(updated.render(&request).await.unwrap(), "둘 페코라");
    store.close().await.unwrap();
    let reopened = Renderer::open_owner(&path, &shared).await.unwrap();
    assert_eq!(reopened.snapshot().generation, 2);
    let mut stale = reopened.bundle_at(1).await.unwrap();
    stale.id = "stale".into();
    assert!(matches!(
        reopened.publish(operation(1, "stale"), stale).await,
        Err(templates_sqlite::Error::Conflict {
            expected: 1,
            actual: 2
        })
    ));
    reopened.rollback(operation(2, "undo"), 1).await.unwrap();
    assert_eq!(worker.refresh().await.unwrap(), 3);
    let rolled_back = Renderer::reader(&shared).await.unwrap();
    assert_eq!(rolled_back.render(&request).await.unwrap(), before);
    assert_eq!(updated.render(&request).await.unwrap(), "둘 페코라");
    assert_eq!(reopened.history(None, 10).await.unwrap().len(), 3);
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn import_rejects_invalid_overrides_and_missing_defaults() {
    let db = TestDatabase::new().await;
    write(db.pool(), &INSERT, Some(CHANNEL), "{% if member_name %}").await;
    let contract = hololive_store::template::contract().unwrap();
    let load = async || hololive_store::template::import(db.pool()).await.unwrap();
    assert!(contract.validate(load().await).is_err());
    delete(db.pool(), Some(CHANNEL)).await;
    delete(db.pool(), None).await;
    assert!(matches!(
        contract.validate(load().await),
        Err(templates::Error::Template {
            problem: templates::Problem::MissingBase,
            ..
        })
    ));
}

async fn remove_rich_template(pool: &Pool) {
    let remove = Statement::asset(
        "DELETE FROM notification_templates WHERE template_key = $1 AND format_variant = 'richtext'",
    );
    pool.acquire()
        .await
        .unwrap()
        .execute(&remove, &[&TemplateKey::CmdMemberNotLive.as_str()])
        .await
        .unwrap();
}

#[tokio::test]
async fn missing_and_invalid_templates_fail_per_request() {
    let db = TestDatabase::new().await;
    write(
        db.pool(),
        &INSERT,
        Some(CHANNEL),
        "{% if member_name == '페코라' %}{{ 1 / 0 }}{% endif %}",
    )
    .await;
    remove_rich_template(db.pool()).await;
    let renderer = hololive_dbtest::messages::incomplete(db.pool()).await;
    let missing = Request::new(
        TemplateKey::CmdMemberNotLive,
        "",
        Format::RichText,
        &lookup("페코라"),
    )
    .unwrap();
    let outcomes = renderer
        .render_batch(&[
            not_found(CHANNEL, Format::Plain),
            missing.clone(),
            not_found("", Format::RichText),
        ])
        .await
        .expect("batch");
    assert!(matches!(
        &outcomes[0],
        Err(Error::Render {
            key: TemplateKey::CmdMemberNotFound,
            ..
        })
    ));
    assert!(matches!(
        &outcomes[1],
        Err(Error::NotFound {
            key: TemplateKey::CmdMemberNotLive
        })
    ));
    assert!(
        outcomes[2]
            .as_ref()
            .is_ok_and(|text| text.contains("페코라"))
    );
    let single = renderer.render(&missing).await;
    assert!(matches!(single, Err(Error::NotFound { .. })));
}

#[test]
fn context_mismatch_is_rejected_before_rendering() {
    let mismatch = Request::new(
        TemplateKey::CmdMemberNoUpcoming,
        "",
        Format::Plain,
        &lookup("x"),
    );
    assert!(matches!(
        mismatch,
        Err(Error::ContextMismatch {
            key: TemplateKey::CmdMemberNoUpcoming
        })
    ));
}

async fn apply(pool: &Pool, sql: &str) -> Result<(), String> {
    let lease = pool.acquire().await.expect("admin lease");
    let outcome = lease
        .batch_execute(sql)
        .await
        .map_err(|error| error.to_string());
    if outcome.is_err() {
        lease.batch_execute("ROLLBACK").await.expect("rollback");
    }
    outcome
}

async fn released_go_database() -> TestDatabase {
    let db = before_backup_drop().await;
    apply(db.pool(), REVERT).await.expect("revert");
    db
}

async fn backup_exists(pool: &Pool) -> bool {
    let lease = pool.acquire().await.expect("admin lease");
    lease
        .query_one(&BACKUP_EXISTS, &[])
        .await
        .expect("backup")
        .get(0)
}

fn with_channel_row(go_body: &str, body: &str) -> String {
    let mut sha256 = String::new();
    for byte in hololive_shared::sha256::sha256(go_body.as_bytes()) {
        write!(sha256, "{byte:02x}").expect("write to string");
    }
    let row = format!(
        ",\n        ('CMD_MEMBER_NOT_FOUND', '{CHANNEL}', 'plain', '{sha256}', $tpl${body}$tpl$)\n        ) AS source("
    );
    let extended = MIGRATION.replacen("\n        ) AS source(", &row, 1);
    assert_ne!(extended, MIGRATION);
    extended
}

#[tokio::test]
async fn migration_refuses_unknown_bodies_and_extra_rows_atomically() {
    let db = released_go_database().await;
    let pool = db.pool();
    let seeds = seeds();
    let mut expected: Vec<(String, String)> = seeds
        .iter()
        .map(|seed| {
            (
                format!("{}/{}/", seed.key, seed.format),
                seed.go_body.clone(),
            )
        })
        .collect();
    expected.sort();
    assert_eq!(bodies(pool).await, expected);
    assert!(!backup_exists(pool).await);

    write(pool, &INSERT, Some(CHANNEL), "{{.MemberName}}").await;
    let extra = bodies(pool).await;
    let error = apply(pool, MIGRATION).await.expect_err("extra row");
    assert!(error.contains("without a minijinja conversion"), "{error}");
    assert_eq!(bodies(pool).await, extra);
    assert!(!backup_exists(pool).await);

    let extended = with_channel_row("{{.MemberName}}", "{{ member_name }}");
    write(pool, &UPDATE, None, "관리자가 고친 본문").await;
    let edited = bodies(pool).await;
    let error = apply(pool, &extended).await.expect_err("edited body");
    assert!(error.contains("is not the released Go template"), "{error}");
    assert_eq!(bodies(pool).await, edited);
    assert!(!backup_exists(pool).await);

    let original = seeds
        .iter()
        .find(|seed| seed.key == TemplateKey::CmdMemberNotFound.as_str() && seed.format == "plain")
        .expect("seed");
    write(pool, &UPDATE, None, &original.go_body).await;
    apply(pool, &extended).await.expect("migration");
    let mut migrated: Vec<(String, String)> = seeds
        .iter()
        .map(|seed| (format!("{}/{}/", seed.key, seed.format), seed.body.clone()))
        .collect();
    migrated.push((
        format!("CMD_MEMBER_NOT_FOUND/plain/{CHANNEL}"),
        "{{ member_name }}".to_owned(),
    ));
    migrated.sort();
    assert_eq!(bodies(pool).await, migrated);
    assert!(backup_exists(pool).await);
}

#[tokio::test]
async fn revert_refuses_bodies_edited_after_the_migration() {
    let db = before_backup_drop().await;
    let pool = db.pool();
    write(pool, &UPDATE, None, "{{ member_name }}").await;
    let edited = bodies(pool).await;
    let error = apply(pool, REVERT).await.expect_err("edited");
    assert!(
        error.contains("is not the migrated minijinja template"),
        "{error}"
    );
    assert_eq!(bodies(pool).await, edited);
}

#[tokio::test]
async fn revert_restores_the_go_bodies_and_drops_the_backup() {
    let db = before_backup_drop().await;
    let pool = db.pool();
    apply(pool, REVERT).await.expect("revert");
    let mut expected: Vec<(String, String)> = seeds()
        .into_iter()
        .map(|seed| (format!("{}/{}/", seed.key, seed.format), seed.go_body))
        .collect();
    expected.sort();
    assert_eq!(bodies(pool).await, expected);
    assert!(!backup_exists(pool).await);
}
