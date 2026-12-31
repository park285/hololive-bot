use hololive_store::template::{
    AlarmAdded, AlarmCleared, AlarmDispatch, AlarmDispatchGroup, AlarmList, AlarmRemoved,
    AmbiguousMember, Calendar, Celebration, ChannelSchedule, Context, Error, Format, Help,
    LiveStreams, MemberDirectory, MemberLookup, MemberNoUpcoming, OutboxGroup, OutboxPost, Profile,
    Renderer, Request, TemplateKey, UpcomingStreams, XSpaceStarted,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::assert_matches;
use templates::{Entry, Key, Scope};
use templates_sqlite::{Operation, SnapshotPublisher, SqliteStore, TemplateReader};

const CHANNEL: &str = "UCtest-channel";

#[derive(Deserialize)]
struct Vector {
    key: String,
    name: String,
    context: serde_json::Value,
    plain: String,
    richtext: String,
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

fn override_entry(body: &str) -> Entry {
    Entry {
        key: Key::new(TemplateKey::CmdMemberNotFound.into_str(), "ko", "plain"),
        scope: Scope::Channel(CHANNEL.into()),
        body: body.into(),
    }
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
async fn stored_literals_keep_their_namespace_and_body() {
    let literals = hololive_store::template::defaults()
        .unwrap()
        .entries
        .into_iter()
        .filter_map(|entry| {
            let (namespace, name) = entry.key.name.split_once('/')?;
            Some((namespace.to_owned(), name.to_owned(), entry.body))
        });
    let source = hololive_store::messagestrings::MessageStrings::from_entries(literals);
    let stored = hololive_dbtest::messages::renderer().await;
    assert_eq!(stored.strings().unwrap(), source);
}

#[tokio::test]
async fn a_batch_renders_every_reference_output() {
    let (requests, outputs) = vector_batch();
    let renderer = hololive_dbtest::messages::renderer().await;
    let results = renderer.render_batch(&requests).await.expect("batch");
    assert_eq!(results.len(), outputs.len());
    for (result, Expected { name, output }) in results.into_iter().zip(&outputs) {
        let text = result.unwrap_or_else(|error| panic!("{name}: {error}"));
        assert_eq!(&text, output, "{name}");
    }
}

#[tokio::test]
async fn channel_entries_override_the_default_for_their_channel_and_format_only() {
    let renderer = hololive_dbtest::messages::edited(|entries| {
        entries.push(override_entry("채널 {{ member_name }}"));
    })
    .await;
    let render = async |channel, format| {
        renderer
            .render(&not_found(channel, format))
            .await
            .expect("render")
    };
    let default = render("", Format::Plain).await;
    assert_eq!(render(CHANNEL, Format::Plain).await, "채널 페코라");
    assert_eq!(render("UCother", Format::Plain).await, default);
    assert_ne!(default, "채널 페코라");
    assert_eq!(
        render(CHANNEL, Format::RichText).await,
        render("", Format::RichText).await
    );
}

fn operation(base: i64, id: &str) -> Operation {
    Operation {
        expected_generation: base,
        id: id.into(),
        actor: "fixture".into(),
        reason: "template edit".into(),
    }
}

async fn publish_override(store: &SqliteStore, base: i64, id: &str, body: &str) {
    let mut next = store.snapshot().bundle().clone();
    next.id = id.into();
    let channel = Scope::Channel(CHANNEL.into());
    next.entries.retain(|entry| entry.scope != channel);
    next.entries.push(override_entry(body));
    let op = operation(base, id);
    let receipt = store.publish(op.clone(), next.clone()).await.unwrap();
    assert_eq!(store.publish(op, next).await.unwrap(), receipt);
}

#[tokio::test]
async fn publications_survive_restart_and_roll_back_to_an_earlier_generation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private/templates.db");
    let shared = dir.path().join("published");
    let store = hololive_dbtest::messages::install(&path).await;
    publish_override(&store, 1, "first", "첫 {{ member_name }}").await;
    let publisher = SnapshotPublisher::open(&shared).await.unwrap();
    store.attach_publisher(publisher).await.unwrap();
    let worker = TemplateReader::open(&shared, hololive_store::template::contract().unwrap())
        .await
        .unwrap();
    let original = Renderer::new(worker.snapshot());
    let request = not_found(CHANNEL, Format::Plain);
    let before = original.render(&request).await.unwrap();
    assert_eq!(before, "첫 페코라");
    publish_override(
        &store,
        2,
        "second",
        "둘 {{ member_name|displayline|mdsafe }}",
    )
    .await;
    assert_eq!(worker.refresh().await.unwrap(), 3);
    assert_eq!(original.render(&request).await.unwrap(), before);
    let updated = Renderer::new(worker.snapshot());
    assert_eq!(updated.render(&request).await.unwrap(), "둘 페코라");
    store.close().await.unwrap();
    let reopened = Renderer::open_owner(&path, &shared).await.unwrap();
    assert_eq!(reopened.snapshot().generation, 3);
    let mut stale = reopened.bundle_at(2).await.unwrap();
    stale.id = "stale".into();
    assert_matches!(
        reopened.publish(operation(2, "stale"), stale).await,
        Err(templates_sqlite::Error::Conflict {
            expected: 2,
            actual: 3
        }),
    );
    reopened.rollback(operation(3, "undo"), 2).await.unwrap();
    assert_eq!(worker.refresh().await.unwrap(), 4);
    let rolled_back = Renderer::reader(&shared).await.unwrap();
    assert_eq!(rolled_back.render(&request).await.unwrap(), before);
    assert_eq!(updated.render(&request).await.unwrap(), "둘 페코라");
    assert_eq!(reopened.history(None, 10).await.unwrap().len(), 4);
    reopened.close().await.unwrap();
}

#[test]
fn the_contract_rejects_invalid_overrides_and_missing_defaults() {
    let contract = hololive_store::template::contract().unwrap();
    let mut invalid = hololive_store::template::defaults().unwrap();
    invalid.entries.push(override_entry("{% if member_name %}"));
    assert!(contract.validate(invalid).is_err());
    let mut incomplete = hololive_store::template::defaults().unwrap();
    let removed = Key::new(TemplateKey::CmdMemberNotFound.into_str(), "ko", "plain");
    incomplete.entries.retain(|entry| entry.key != removed);
    assert_matches!(
        contract.validate(incomplete),
        Err(templates::Error::Template {
            problem: templates::Problem::MissingBase,
            ..
        }),
    );
}

#[tokio::test]
async fn missing_and_invalid_templates_fail_per_request() {
    let removed = Key::new(TemplateKey::CmdMemberNotLive.into_str(), "ko", "richtext");
    let renderer = hololive_dbtest::messages::edited(|entries| {
        entries.retain(|entry| entry.key != removed);
        entries.push(override_entry(
            "{% if member_name == '페코라' %}{{ 1 / 0 }}{% endif %}",
        ));
    })
    .await;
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
    assert_matches!(
        &outcomes[0],
        Err(Error::Render {
            key: TemplateKey::CmdMemberNotFound,
            ..
        }),
    );
    assert_matches!(
        &outcomes[1],
        Err(Error::NotFound {
            key: TemplateKey::CmdMemberNotLive
        }),
    );
    assert!(
        outcomes[2]
            .as_ref()
            .is_ok_and(|text| text.contains("페코라"))
    );
    let single = renderer.render(&missing).await;
    assert_matches!(single, Err(Error::NotFound { .. }));
}

#[test]
fn context_mismatch_is_rejected_before_rendering() {
    let mismatch = Request::new(
        TemplateKey::CmdMemberNoUpcoming,
        "",
        Format::Plain,
        &lookup("x"),
    );
    assert_matches!(
        mismatch,
        Err(Error::ContextMismatch {
            key: TemplateKey::CmdMemberNoUpcoming
        }),
    );
}
