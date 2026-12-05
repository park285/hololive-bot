use std::collections::HashMap;

use super::Subscribers;
use crate::checker::testing::{Alarm, Database, MEKPARK};

async fn seeded() -> Database {
    let database = Database::new().await;
    let alarms: Vec<Alarm<'_>> = [
        ("room-b", "UCalpha", &["LIVE"][..], ""),
        ("room-a", "UCalpha", &["LIVE", "SHORTS"][..], ""),
        ("room-b", "UCbeta", &["LIVE"][..], ""),
        ("room-c", "UCbeta", &["SHORTS"][..], ""),
        ("room-shorts", "UCshorts", &["SHORTS"][..], ""),
        ("room-lyra", MEKPARK, &["LIVE"][..], "kiyosumi-lyra"),
        ("room-mira", MEKPARK, &["LIVE"][..], "reimei-mira"),
        ("room-all", MEKPARK, &["LIVE"][..], ""),
    ]
    .into_iter()
    .map(|(room, channel, types, host)| Alarm {
        room,
        channel,
        types,
        host,
    })
    .collect();
    database.subscribe(&alarms).await;
    database
}

fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_registry_lists_every_subscribed_channel_from_postgres() {
    let database = seeded().await;
    let subscribers = Subscribers::new(database.pool.clone());
    assert_eq!(
        subscribers.registry().await.expect("registry"),
        owned(&[MEKPARK, "UCalpha", "UCbeta", "UCshorts"])
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_rooms_group_live_subscribers_by_channel_in_creation_order() {
    let database = seeded().await;
    let subscribers = Subscribers::new(database.pool.clone());
    let channels = owned(&["UCalpha", "UCbeta", "UCshorts", "UCalpha", "UCmissing"]);
    let rooms = subscribers.live_rooms(&channels).await.expect("live rooms");
    let expected: HashMap<String, Vec<String>> = HashMap::from([
        ("UCalpha".to_owned(), owned(&["room-b", "room-a"])),
        ("UCbeta".to_owned(), owned(&["room-b"])),
    ]);
    assert_eq!(rooms, expected);
    assert_eq!(
        subscribers.live_rooms(&[]).await.expect("no channels"),
        HashMap::new()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn event_rooms_filter_mekpark_subscriptions_by_the_identified_host() {
    let database = seeded().await;
    let subscribers = Subscribers::new(database.pool.clone());
    assert_eq!(
        subscribers
            .event_rooms(MEKPARK, "清澄ライラへ【#玲銘ミラ】")
            .await
            .expect("mira"),
        owned(&["room-mira", "room-all"])
    );
    assert_eq!(
        subscribers
            .event_rooms(MEKPARK, "メンバーシップ解禁 #UNIT_B")
            .await
            .expect("unit"),
        owned(&["room-lyra", "room-mira", "room-all"])
    );
    assert_eq!(
        subscribers
            .event_rooms("UCalpha", "anything")
            .await
            .expect("plain"),
        owned(&["room-b", "room-a"])
    );
    assert_eq!(
        subscribers
            .event_rooms(" ", "anything")
            .await
            .expect("blank"),
        Vec::<String>::new()
    );
}
