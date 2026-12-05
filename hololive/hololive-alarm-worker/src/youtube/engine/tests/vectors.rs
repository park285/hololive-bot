use hololive_shared::contracts::youtube::OutboxKind;
use hololive_shared::iris::Prepared;
use serde::Deserialize;
use time::OffsetDateTime;

use super::{CHANNEL, Fixture, MEMBER, MEMBER_ROW};
use crate::youtube::engine::{Message, Metrics};
use crate::youtube::store::Outbox;

const VECTORS: &str = include_str!("testdata/kakao.jsonl");

#[derive(Deserialize)]
struct Vector {
    name: String,
    mode: String,
    kind: OutboxKind,
    channel_id: String,
    member: String,
    payloads: Vec<String>,
    plain: String,
    rich: String,
    text: String,
}

fn vectors() -> Vec<Vector> {
    VECTORS
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("kakao vector"))
        .collect()
}

async fn seed_members(fx: &Fixture, vectors: &[Vector]) {
    let mut seeded = vec![(CHANNEL.to_owned(), MEMBER.to_owned())];
    for vector in vectors {
        if vector.member.is_empty()
            || seeded
                .iter()
                .any(|(channel, _)| *channel == vector.channel_id)
        {
            continue;
        }
        fx.run(&MEMBER_ROW, &[&vector.channel_id, &vector.member])
            .await;
        seeded.push((vector.channel_id.clone(), vector.member.clone()));
    }
    for vector in vectors {
        let member = seeded
            .iter()
            .find(|(channel, _)| *channel == vector.channel_id)
            .map_or("", |(_, member)| member.as_str());
        assert_eq!(
            member, vector.member,
            "{}: one member name per channel",
            vector.name
        );
    }
}

async fn stored(fx: &Fixture, vector: &Vector) -> Vec<Outbox> {
    let mut ids = Vec::new();
    for (index, payload) in vector.payloads.iter().enumerate() {
        let content_id = format!("{}-{index}", vector.name);
        ids.push(
            fx.scalar(
                &super::OUTBOX,
                &[
                    &vector.kind.label(),
                    &vector.channel_id,
                    &content_id,
                    payload,
                ],
            )
            .await,
        );
    }
    let mut outboxes = fx
        .engine
        .inner
        .store
        .load_outboxes(&ids)
        .await
        .expect("load vector outboxes");
    outboxes.sort_by_key(|outbox| outbox.id);
    outboxes
}

async fn render(fx: &Fixture, vector: &Vector, metrics: &Metrics) -> Message {
    let outboxes = stored(fx, vector).await;
    let items: Vec<&Outbox> = outboxes.iter().collect();
    let formatter = &fx.engine.inner.formatter;
    if vector.mode == "group" {
        return formatter
            .grouped(vector.kind, &items, metrics)
            .await
            .expect("grouped message");
    }
    formatter
        .posts(&items, OffsetDateTime::now_utc(), metrics)
        .await
        .expect("post batch")
        .remove(0)
        .expect("post message")
}

#[tokio::test]
async fn rust_rendering_matches_the_go_formatter_byte_for_byte_on_both_routes() {
    let fx = Fixture::new().await;
    let vectors = vectors();
    seed_members(&fx, &vectors).await;
    let metrics = Metrics::default();
    let mut modes = Vec::new();
    for vector in &vectors {
        let message = render(&fx, vector, &metrics).await;
        assert_eq!(
            message.plain, vector.plain,
            "{} plain template",
            vector.name
        );
        assert_eq!(
            message.rich, vector.rich,
            "{} richtext template",
            vector.name
        );
        assert_eq!(
            Prepared::new(false, &message.plain, &message.rich).body,
            vector.text,
            "{} text route",
            vector.name
        );
        assert_eq!(
            Prepared::new(true, &message.plain, &message.rich).body,
            vector.rich,
            "{} richtext route",
            vector.name
        );
        modes.push((vector.mode.clone(), vector.kind));
    }
    for kind in OutboxKind::ALL {
        for mode in ["post", "group"] {
            assert!(
                modes.contains(&(mode.to_owned(), kind)),
                "{mode} {kind} vector missing"
            );
        }
    }
}
