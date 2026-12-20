use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use templates::{Bundle, Entry, Scope};

use super::engine::{CONTRACT, key as message_key};
use super::*;

#[derive(Deserialize)]
struct Seed {
    key: String,
    format: String,
    body: String,
}

#[derive(Deserialize)]
struct Vector {
    key: String,
    name: String,
    context: Value,
    plain: String,
    richtext: String,
}

fn seeds() -> Vec<Seed> {
    serde_json::from_str(include_str!("fixtures/seeds.json")).expect("seed fixture")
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

fn seed_body(seeds: &[Seed], key: TemplateKey, format: Format) -> &str {
    seeds
        .iter()
        .find(|seed| seed.key == key.as_str() && seed.format == format.as_str())
        .map(|seed| seed.body.as_str())
        .expect("seed body")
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
    migration::check_snapshot_size(&bundle, bytes).unwrap();
    assert!(migration::check_snapshot_size(&bundle, bytes - 1).is_err());
}

#[test]
fn every_template_key_has_both_seed_variants() {
    let seeds = seeds();
    for key in TemplateKey::ALL {
        assert_eq!(key.as_str().parse::<TemplateKey>(), Ok(key));
        for format in Format::ALL {
            assert_eq!(format.as_str().parse::<Format>(), Ok(format));
            seed_body(&seeds, key, format);
        }
    }
    assert_eq!(seeds.len(), TemplateKey::ALL.len() * Format::ALL.len());
}

#[test]
fn migrated_seed_bodies_validate() {
    for seed in seeds() {
        let key: TemplateKey = seed.key.parse().expect("seed key");
        validate(key, &seed.body)
            .unwrap_or_else(|error| panic!("{} {}: {error}", seed.key, seed.format));
    }
}

#[test]
fn migrated_seeds_render_expected_outputs() {
    let seeds = seeds();
    let mut entries: Vec<_> = seeds
        .into_iter()
        .map(|seed| Entry {
            key: message_key(seed.key.parse().unwrap(), seed.format.parse().unwrap()),
            scope: Scope::Base,
            body: seed.body,
        })
        .collect();
    entries.extend(strings::KEYS.iter().map(|name| Entry {
        key: templates::Key::new(name, "ko", "plain"),
        scope: Scope::Base,
        body: "%s {literal}".into(),
    }));
    let catalog = contract()
        .unwrap()
        .validate(Bundle {
            id: "test".into(),
            contract_id: CONTRACT.into(),
            defaults_ref: "tests".into(),
            entries,
        })
        .expect("all seed variants and filters");
    for vector in vectors() {
        let key: TemplateKey = vector.key.parse().expect("vector key");
        let context = context(key, vector.context);
        for (format, expected) in [
            (Format::Plain, &vector.plain),
            (Format::RichText, &vector.richtext),
        ] {
            let rendered = catalog
                .for_channel("", "ko", format.as_str())
                .render_key(key.as_str(), &context)
                .unwrap_or_else(|error| panic!("{key} {format} {}: {error}", vector.name));
            assert_eq!(&rendered, expected, "{key} {format} {}", vector.name);
        }
    }
}
