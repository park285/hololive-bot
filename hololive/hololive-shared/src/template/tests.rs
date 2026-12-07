use minijinja::Value;
use minijinja::value::Serde;
use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::engine::Compiled;
use super::*;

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
    serde_json::from_str(include_str!("fixtures/seeds.json")).expect("seed fixture")
}

fn vectors() -> Vec<Vector> {
    serde_json::from_str(include_str!("fixtures/vectors.json")).expect("vector fixture")
}

fn typed<C: Context + DeserializeOwned>(key: TemplateKey, raw: serde_json::Value) -> Value {
    assert!(C::KEYS.contains(&key), "{key} context");
    let context: C = serde_json::from_value(raw).expect("typed context");
    Value::from(Serde(context))
}

fn context(key: TemplateKey, raw: serde_json::Value) -> Value {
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
fn converter_reproduces_migrated_seed_bodies() {
    for seed in seeds() {
        let converted = convert(&seed.go_body)
            .unwrap_or_else(|error| panic!("{} {}: {error}", seed.key, seed.format));
        assert_eq!(converted, seed.body, "{} {}", seed.key, seed.format);
    }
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
fn migrated_seeds_render_go_outputs_byte_for_byte() {
    let seeds = seeds();
    for vector in vectors() {
        let key: TemplateKey = vector.key.parse().expect("vector key");
        let context = context(key, vector.context);
        for (format, expected) in [
            (Format::Plain, &vector.plain),
            (Format::RichText, &vector.richtext),
        ] {
            let compiled =
                Compiled::new(seed_body(&seeds, key, format).to_owned()).expect("compile seed");
            let rendered = compiled
                .render(&context)
                .unwrap_or_else(|error| panic!("{key} {format} {}: {error}", vector.name));
            assert_eq!(&rendered, expected, "{key} {format} {}", vector.name);
        }
    }
}
