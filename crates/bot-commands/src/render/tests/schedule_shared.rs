use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use hololive_api_shared::scheduleposter::PublishedSchedule;
use hololive_store::member::Member;

use super::schedule::{classic, highlighted, highlighted_titles, req};
use super::support::{
    FakeSchedule, Hold, PhotoServer, Reply, Rig, always, card_schedule, extracted_page,
    kyoko_member, photos, png_page, schedule_member, unique_poster,
};
use crate::render::ScheduleRequest;
use crate::render::metrics::{CacheName, Eviction, Lookup, Path, Tier};
use crate::render::record;
use crate::render::schedule::{RENDER_REVISION, ScheduleKey};

pub(super) async fn stored(
    rig: &Rig,
    member: &Member,
    schedule: &PublishedSchedule,
) -> Option<Vec<u8>> {
    let (key, _) = ScheduleKey::new(member, schedule, "").shared();
    rig.store
        .as_ref()
        .expect("store")
        .get_bytes(&key)
        .await
        .expect("valkey get")
}

fn with_photo(server: &PhotoServer) -> Member {
    Member {
        photo: server.url("/kyoko=s88-c"),
        ..schedule_member()
    }
}

#[tokio::test]
async fn cards_are_shared_across_renderers_until_rows_change() {
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(extracted_page);
    let member = schedule_member();
    let schedule = card_schedule(unique_poster());
    let first = classic(&rig.schedule(fake.clone(), 4), &member, &schedule)
        .await
        .expect("first");
    let again = classic(&rig.schedule(fake.clone(), 4), &member, &schedule)
        .await
        .expect("again");
    assert_eq!((again, fake.calls()), (first, 1));
    let mut changed = schedule.clone();
    changed.extracted_at += time::Duration::minutes(1);
    classic(&rig.schedule(fake.clone(), 4), &member, &changed)
        .await
        .expect("changed");
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn a_card_drawn_without_its_photo_is_not_shared() {
    let server = PhotoServer::start(always(Reply::Status(503))).await;
    let rig = Rig::shared(server.photos()).await;
    let fake = FakeSchedule::new(extracted_page);
    let member = with_photo(&server);
    let schedule = card_schedule(unique_poster());
    for _ in 0..2 {
        classic(&rig.schedule(fake.clone(), 4), &member, &schedule)
            .await
            .expect("render");
    }
    assert_eq!(fake.calls(), 2);
    assert!(stored(&rig, &member, &schedule).await.is_none());
}

#[tokio::test]
async fn the_member_photo_is_drawn_when_it_loads() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let fake = FakeSchedule::new(extracted_page);
    let renderer = Rig::new(server.photos()).schedule(fake.clone(), 4);
    classic(&renderer, &with_photo(&server), &card_schedule(1))
        .await
        .expect("render");
    assert!(fake.cards()[0].photo.is_some());
    assert_eq!(
        server.traffic.paths(),
        ["/kyoko=s1024-c-k-c0x00ffffff-no-rj"]
    );
}

#[tokio::test]
async fn a_rejected_photo_draws_without_it() {
    let server = PhotoServer::start(always(Reply::Body("text/html", b"<html>".to_vec()))).await;
    let fake = FakeSchedule::new(extracted_page);
    let renderer = Rig::new(server.photos()).schedule(fake.clone(), 4);
    classic(&renderer, &with_photo(&server), &card_schedule(1))
        .await
        .expect("render");
    assert_eq!(fake.calls(), 1);
    assert!(fake.cards()[0].photo.is_none());
}

#[tokio::test]
async fn a_transient_photo_failure_is_redrawn_once_the_photo_loads() {
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&calls);
    let route = Arc::new(move |_: &str| {
        let first = seen.fetch_add(1, Ordering::SeqCst) == 0;
        [Reply::Png, Reply::Status(503)][usize::from(first)].clone()
    });
    let server = PhotoServer::start(route).await;
    let fake = FakeSchedule::new(extracted_page);
    let renderer = Rig::new(server.photos()).schedule(fake.clone(), 4);
    for _ in 0..3 {
        classic(&renderer, &with_photo(&server), &card_schedule(1))
            .await
            .expect("render");
    }
    let cards = fake.cards();
    assert_eq!(cards.len(), 2);
    assert!(cards[0].photo.is_none() && cards[1].photo.is_some());
}

#[tokio::test]
async fn a_photo_budget_expiry_is_not_cached() {
    let server = PhotoServer::start(always(Reply::Hang)).await;
    let photos = server.photos().with_budget(Duration::from_millis(100));
    let fake = FakeSchedule::new(extracted_page);
    let renderer = Rig::new(photos).schedule(fake.clone(), 4);
    for _ in 0..2 {
        classic(&renderer, &with_photo(&server), &card_schedule(1))
            .await
            .expect("render");
    }
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn highlighted_cards_stay_out_of_both_caches() {
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(extracted_page);
    let member = schedule_member();
    let mut schedule = highlighted();
    schedule.poster_id = unique_poster();
    let renderer = rig.schedule(fake.clone(), 4);
    let plain = classic(&renderer, &member, &schedule).await.expect("plain");
    assert_eq!(highlighted_titles(&fake.cards()[0]), Vec::<String>::new());
    for i in 0..2 {
        renderer
            .render_changes(req(&member, &schedule), &[102])
            .await
            .expect("change");
        assert_eq!(fake.calls(), 2 + i);
    }
    for other in [renderer, rig.schedule(fake.clone(), 4)] {
        assert_eq!(
            classic(&other, &member, &schedule).await.expect("again"),
            plain
        );
    }
    assert_eq!(fake.calls(), 3);
}

async fn assert_holds(rig: &Rig, member: &Member, schedule: &PublishedSchedule) {
    let record = stored(rig, member, schedule).await.expect("stored");
    let (_, hash) = ScheduleKey::new(member, schedule, "").shared();
    assert_eq!(record[..32], hash);
}

#[tokio::test]
async fn a_generation_bump_keeps_a_late_render_out_of_both_caches() {
    let hold = Hold::new("/v1");
    let server = PhotoServer::start_with(always(Reply::Png), Some(hold.clone())).await;
    let rig = Rig::shared(server.photos()).await;
    let fake = FakeSchedule::new(|_, card| {
        Ok(png_page(if card.extracted_at.hour() == 10 {
            "1"
        } else {
            "2"
        }))
    });
    let renderer = rig.schedule(fake.clone(), 16);
    let old_at = time::macros::datetime!(2026-12-01 10:00 UTC);
    let poster = unique_poster();
    let (mut v1, mut v2) = (card_schedule(poster), card_schedule(poster));
    v1.extracted_at = old_at;
    v2.extracted_at = old_at + time::Duration::hours(1);
    let m1 = Member {
        photo: server.url("/v1-kyoko"),
        ..schedule_member()
    };
    let m2 = Member {
        photo: server.url("/v2-kyoko"),
        ..schedule_member()
    };
    let old = {
        let (renderer, m1, v1) = (renderer.clone(), m1.clone(), v1.clone());
        tokio::spawn(async move { renderer.render(req(&m1, &v1)).await })
    };
    server.traffic.wait_for(1).await;
    renderer.advance_channel_generation(&m1.channel_id);
    let fresh = renderer.render(req(&m2, &v2)).await.expect("v2");
    assert_eq!(fresh, Bytes::from(png_page("2")));
    hold.release();
    let late = old.await.expect("join").expect("v1");
    assert_eq!(late, Bytes::from(png_page("1")));
    assert_holds(&rig, &m2, &v2).await;
    assert_eq!(rig.metrics.stale_skips(CacheName::Schedule), 1);
    renderer.render(req(&m1, &v1)).await.expect("v1 again");
    assert_eq!(fake.calls(), 3);
}

#[tokio::test]
async fn prewarm_restores_a_shared_card_that_memory_still_holds() {
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(|_, _| Ok(png_page("M")));
    let renderer = rig.schedule(fake.clone(), 16);
    let member = schedule_member();
    let schedule = card_schedule(unique_poster());
    assert_eq!(renderer.prewarm(&member, &schedule).await.expect("cold"), 1);
    let (key, _) = ScheduleKey::new(&member, &schedule, "").shared();
    renderer.advance_channel_generation(&member.channel_id);
    rig.store
        .as_ref()
        .expect("store")
        .delete(&[key])
        .await
        .expect("lose shared card");
    assert_eq!(renderer.prewarm(&member, &schedule).await.expect("warm"), 0);
    assert!(stored(&rig, &member, &schedule).await.is_some());
    assert_eq!(fake.calls(), 1);
}

#[tokio::test]
async fn prewarm_overwrites_a_card_of_the_previous_render_revision() {
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(|_, _| Ok(png_page("M")));
    let member = schedule_member();
    let schedule = card_schedule(unique_poster());
    let key = ScheduleKey::new(&member, &schedule, "");
    let previous = record::content_hash(RENDER_REVISION - 1, &key.text());
    let stale = record::encode(&previous, &png_page("old")).expect("stale record");
    rig.store
        .as_ref()
        .expect("store")
        .set_bytes(&key.shared().0, &stale, Duration::from_secs(600))
        .await
        .expect("plant a stale card");
    let renderer = rig.schedule(fake.clone(), 16);
    assert_eq!(renderer.prewarm(&member, &schedule).await.expect("cold"), 1);
    assert_holds(&rig, &member, &schedule).await;
    assert_eq!(fake.calls(), 1);
}

#[tokio::test]
async fn prewarm_checks_cards_beyond_the_memory_budget_without_reloading_them() {
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(|_, _| Ok(png_page("M")));
    let renderer = rig.schedule(fake.clone(), 1);
    let second = Member {
        channel_id: "UCsecondWithoutPosterVariants".to_owned(),
        ..schedule_member()
    };
    let cards = [
        (schedule_member(), card_schedule(unique_poster())),
        (second, card_schedule(unique_poster())),
    ];
    for (member, schedule) in &cards {
        assert_eq!(renderer.prewarm(member, schedule).await.expect("cold"), 1);
    }
    let evictions = || rig.metrics.evictions(CacheName::Schedule, Eviction::Count);
    assert_eq!(evictions(), 1);
    for (member, schedule) in &cards {
        assert_eq!(renderer.prewarm(member, schedule).await.expect("warm"), 0);
    }
    assert_eq!(evictions(), 1);
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn lookups_are_counted_per_path_and_tier() {
    let rig = Rig::shared(photos()).await;
    let renderer = rig.schedule(FakeSchedule::new(|_, _| Ok(png_page("M"))), 16);
    let member = schedule_member();
    let (warm, cold) = (
        card_schedule(unique_poster()),
        card_schedule(unique_poster()),
    );
    assert_eq!(renderer.prewarm(&member, &warm).await.expect("cold"), 1);
    assert_eq!(renderer.prewarm(&member, &warm).await.expect("warm"), 0);
    renderer
        .render(req(&member, &warm))
        .await
        .expect("warm render");
    renderer
        .render(req(&member, &cold))
        .await
        .expect("cold render");
    let count = |tier, path, result| {
        rig.metrics
            .lookups((CacheName::Schedule, tier, path, result))
    };
    assert_eq!(count(Tier::Memory, Path::Prewarm, Lookup::Miss), 1);
    assert_eq!(count(Tier::Shared, Path::Prewarm, Lookup::Miss), 1);
    assert_eq!(count(Tier::Memory, Path::Prewarm, Lookup::Hit), 1);
    assert_eq!(count(Tier::Memory, Path::Request, Lookup::Hit), 1);
    assert_eq!(count(Tier::Memory, Path::Request, Lookup::Miss), 1);
    assert_eq!(count(Tier::Shared, Path::Request, Lookup::Miss), 1);
}

fn sample_provisional_schedule(poster_id: i64) -> PublishedSchedule {
    let mut schedule = card_schedule(poster_id);
    schedule.provisional = true;
    schedule
}

#[tokio::test]
async fn provisional_cards_share_unified_cache_prewarm_and_rotate_koyori_variants() {
    let koyori_channel = "UC6eWCld0KwmyHFbAqK3V-Rw";
    let expected = hololive_render_schedule::variants(koyori_channel);
    assert_eq!(expected.len(), 6);
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(|_, card| {
        assert!(card.provisional);
        Ok(png_page(card.variant.as_deref().unwrap_or_default()))
    });
    let member = Member {
        channel_id: koyori_channel.to_owned(),
        name: "Hakui Koyori".to_owned(),
        name_ko: "하쿠이 코요리".to_owned(),
        ..kyoko_member()
    };
    let schedule = sample_provisional_schedule(unique_poster());
    let renderer = rig.schedule(fake.clone(), 8);
    assert_eq!(
        renderer.prewarm(&member, &schedule).await.expect("prewarm"),
        6
    );
    assert_eq!(fake.calls(), 6);

    let cold = rig.schedule(fake.clone(), 8);
    for (seed, &variant) in expected.iter().enumerate() {
        let bytes = cold
            .render(ScheduleRequest {
                member: &member,
                schedule: &schedule,
                variant_seed: Some(seed as u64),
            })
            .await
            .expect("koyori render");
        assert_eq!(bytes, Bytes::from(png_page(variant)));
        let (key, _) = ScheduleKey::new(&member, &schedule, variant).shared();
        assert!(key.starts_with("bot:schedule:card:v12:"));
        assert!(key.ends_with(&format!(":{variant}")));
    }
    assert_eq!(fake.calls(), 6);

    let mut last = Bytes::new();
    for _ in 0..6 {
        let next = cold
            .render(ScheduleRequest {
                member: &member,
                schedule: &schedule,
                variant_seed: None,
            })
            .await
            .expect("unseeded");
        assert_ne!(next, last);
        last = next;
    }
}
