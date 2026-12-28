use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use templates::{Bundle, Entry, Scope};

use super::engine::{CONTRACT, key as message_key};
use super::*;

#[derive(Deserialize)]
struct Vector {
    key: String,
    name: String,
    context: Value,
    plain: String,
    richtext: String,
}

fn vectors() -> Vec<Vector> {
    serde_json::from_str(include_str!("fixtures/vectors.json")).expect("vector fixture")
}

fn typed<C: Context + DeserializeOwned>(key: TemplateKey, raw: Value) -> Value {
    assert!(C::KEYS.contains(&key), "{key} context");
    let context: C = serde_json::from_value(raw).expect("typed context");
    serde_json::to_value(context).expect("serialize typed context")
}

fn context(key: TemplateKey, raw: Value) -> Value {
    match key {
        TemplateKey::OutboxVideo | TemplateKey::OutboxShorts | TemplateKey::OutboxCommunity => {
            typed::<OutboxPost>(key, raw)
        }
        TemplateKey::OutboxVideoGroup
        | TemplateKey::OutboxShortsGroup
        | TemplateKey::OutboxCommunityGroup => typed::<OutboxGroup>(key, raw),
        TemplateKey::AlarmDispatchNotification => typed::<AlarmDispatch>(key, raw),
        TemplateKey::AlarmDispatchNotificationGroup => typed::<AlarmDispatchGroup>(key, raw),
        TemplateKey::XSpaceStarted => typed::<XSpaceStarted>(key, raw),
        TemplateKey::CelebrationBirthday | TemplateKey::CelebrationAnniversary => {
            typed::<Celebration>(key, raw)
        }
        TemplateKey::CmdAlarmAdded => typed::<AlarmAdded>(key, raw),
        TemplateKey::CmdAlarmRemoved => typed::<AlarmRemoved>(key, raw),
        TemplateKey::CmdAlarmList => typed::<AlarmList>(key, raw),
        TemplateKey::CmdAlarmCleared => typed::<AlarmCleared>(key, raw),
        TemplateKey::CmdAmbiguousMember => typed::<AmbiguousMember>(key, raw),
        TemplateKey::CmdCalendar => typed::<Calendar>(key, raw),
        TemplateKey::CmdMemberDirectory => typed::<MemberDirectory>(key, raw),
        TemplateKey::CmdProfile => typed::<Profile>(key, raw),
        TemplateKey::CmdHelp => typed::<Help>(key, raw),
        TemplateKey::CmdLiveStreams => typed::<LiveStreams>(key, raw),
        TemplateKey::CmdUpcomingStreams => typed::<UpcomingStreams>(key, raw),
        TemplateKey::CmdChannelSchedule => typed::<ChannelSchedule>(key, raw),
        TemplateKey::CmdMemberNotLive | TemplateKey::CmdMemberNotFound => {
            typed::<MemberLookup>(key, raw)
        }
        TemplateKey::CmdMemberNoUpcoming => typed::<MemberNoUpcoming>(key, raw),
    }
}

#[test]
fn publication_budget_counts_json_escapes_and_reserves_space_for_later_rollbacks() {
    let bundle = Bundle {
        id: "publish".into(),
        contract_id: CONTRACT.into(),
        defaults_ref: "initial".into(),
        entries: vec![Entry {
            key: message_key(TemplateKey::OutboxVideo, Format::Plain),
            scope: Scope::Channel("채널".into()),
            body: "한글\n\"제목\"\u{1}".into(),
        }],
    };
    let snapshot = serde_json::json!({"version": 1, "generation": i64::MAX, "bundle": &bundle});
    let bytes = serde_json::to_vec(&snapshot).unwrap().len();
    bundle::check_snapshot_size(&bundle, bytes).unwrap();
    assert!(bundle::check_snapshot_size(&bundle, bytes - 1).is_err());
}

#[test]
fn template_names_round_trip() {
    for key in TemplateKey::ALL {
        assert_eq!(key.into_str().parse::<TemplateKey>(), Ok(key));
    }
    for format in Format::ALL {
        assert_eq!(format.into_str().parse::<Format>(), Ok(format));
    }
}

#[test]
fn default_bundle_covers_the_contract_and_renders_expected_outputs() {
    let bundle = defaults().expect("default bundle");
    check_entries(&bundle).expect("default entries");
    assert!(
        bundle
            .entries
            .iter()
            .all(|entry| entry.scope == Scope::Base)
    );
    let contract = contract().unwrap();
    let mut required: Vec<_> = contract.specs().map(|spec| &spec.key).collect();
    let mut provided: Vec<_> = bundle.entries.iter().map(|entry| &entry.key).collect();
    required.sort();
    assert!(provided.is_sorted());
    provided.dedup();
    assert_eq!(provided, required);
    assert_eq!(provided.len(), bundle.entries.len());
    let catalog = contract.validate(bundle).expect("default templates");
    for vector in vectors() {
        let key: TemplateKey = vector.key.parse().expect("vector key");
        let context = context(key, vector.context);
        for (format, expected) in [
            (Format::Plain, &vector.plain),
            (Format::RichText, &vector.richtext),
        ] {
            let rendered = catalog
                .for_channel("", "ko", format.into_str())
                .render_key(key.into_str(), &context)
                .unwrap_or_else(|error| panic!("{key} {format} {}: {error}", vector.name));
            assert_eq!(&rendered, expected, "{key} {format} {}", vector.name);
        }
    }
}
