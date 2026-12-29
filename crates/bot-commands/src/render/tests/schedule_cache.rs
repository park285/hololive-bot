use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use hololive_store::member::Member;

use super::schedule::{classic, highlighted, highlighted_titles, req, until};
use super::support::{
    FakeSchedule, Hold, PhotoServer, Reply, Rig, always, card_schedule, extracted_page,
    kyoko_member, photos, png_page, schedule_member,
};
use crate::render::ScheduleRequest;
use crate::render::metrics::{CacheName, Lookup, Outcome, Path};

fn with_photo(server: &PhotoServer) -> Member {
    Member {
        photo: server.url("/kyoko=s88-c"),
        ..schedule_member()
    }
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
async fn highlighted_cards_are_never_cached() {
    let rig = Rig::new(photos());
    let fake = FakeSchedule::new(extracted_page);
    let member = schedule_member();
    let schedule = highlighted();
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
    let again = classic(&renderer, &member, &schedule).await.expect("again");
    assert_eq!(again, plain);
    assert_eq!(fake.calls(), 3);
}

#[tokio::test]
async fn highlighted_cards_are_not_counted_as_cache_lookups() {
    let rig = Rig::new(photos());
    let renderer = rig.schedule(FakeSchedule::new(extracted_page), 4);
    let (member, schedule) = (schedule_member(), highlighted());
    for _ in 0..2 {
        renderer
            .render_changes(req(&member, &schedule), &[102])
            .await
            .expect("change");
    }
    let count = |result| {
        rig.metrics
            .lookups((CacheName::Schedule, Path::Request, result))
    };
    assert_eq!((count(Lookup::Hit), count(Lookup::Miss)), (0, 0));
    let drawn = (CacheName::Schedule, Path::Request, Outcome::Rendered);
    assert_eq!(rig.metrics.durations(drawn), 2);
}

#[tokio::test]
async fn a_generation_bump_keeps_a_late_render_out_of_the_cache() {
    let hold = Hold::new("/v1");
    let server = PhotoServer::start_with(always(Reply::Png), Some(hold.clone())).await;
    let rig = Rig::new(server.photos());
    let fake = FakeSchedule::new(|_, card| {
        Ok(png_page(if card.extracted_at.hour() == 10 {
            "1"
        } else {
            "2"
        }))
    });
    let renderer = rig.schedule(fake.clone(), 16);
    let old_at = time::macros::datetime!(2026-12-01 10:00 UTC);
    let (mut v1, mut v2) = (card_schedule(1), card_schedule(1));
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
    assert_eq!(rig.metrics.stale_skips(CacheName::Schedule), 1);
    for (member, schedule, draws) in [(&m2, &v2, 2), (&m1, &v1, 3)] {
        renderer.render(req(member, schedule)).await.expect("again");
        assert_eq!(fake.calls(), draws);
    }
}

#[tokio::test]
async fn a_card_dropped_by_a_generation_bump_is_reported_as_unfinished() {
    let rig = Rig::new(photos());
    let (fake, open) = FakeSchedule::gated(extracted_page);
    let renderer = rig.schedule(fake.clone(), 16);
    let warming = {
        let renderer = renderer.clone();
        tokio::spawn(async move {
            renderer
                .prewarm(&schedule_member(), &card_schedule(1))
                .await
        })
    };
    until(|| fake.calls() == 1).await;
    renderer.advance_all_generations();
    open.send(()).expect("open");
    let error = warming.await.expect("join").expect_err("dropped");
    assert_eq!(error.warmed, 0);
    let again = renderer
        .prewarm(&schedule_member(), &card_schedule(1))
        .await;
    assert_eq!(again.expect("prewarm"), 1);
}

#[tokio::test]
async fn lookups_are_counted_per_path() {
    let rig = Rig::new(photos());
    let renderer = rig.schedule(FakeSchedule::new(|_, _| Ok(png_page("M"))), 16);
    let member = schedule_member();
    let (warm, cold) = (card_schedule(1), card_schedule(2));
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
    let count = |path, result| rig.metrics.lookups((CacheName::Schedule, path, result));
    assert_eq!(count(Path::Prewarm, Lookup::Miss), 1);
    assert_eq!(count(Path::Prewarm, Lookup::Hit), 1);
    assert_eq!(count(Path::Request, Lookup::Hit), 1);
    assert_eq!(count(Path::Request, Lookup::Miss), 1);
}

#[tokio::test]
async fn provisional_cards_are_prewarmed_and_rotate_koyori_variants() {
    let koyori_channel = "UC6eWCld0KwmyHFbAqK3V-Rw";
    let expected = hololive_render_schedule::variants(koyori_channel);
    assert_eq!(expected.len(), 6);
    let rig = Rig::new(photos());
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
    let mut schedule = card_schedule(1);
    schedule.provisional = true;
    let renderer = rig.schedule(fake.clone(), 8);
    assert_eq!(
        renderer.prewarm(&member, &schedule).await.expect("prewarm"),
        6
    );
    assert_eq!(fake.calls(), 6);

    for (seed, &variant) in expected.iter().enumerate() {
        let bytes = renderer
            .render(ScheduleRequest {
                member: &member,
                schedule: &schedule,
                variant_seed: Some(seed as u64),
            })
            .await
            .expect("koyori render");
        assert_eq!(bytes, Bytes::from(png_page(variant)));
    }
    assert_eq!(fake.calls(), 6);

    let mut last = Bytes::new();
    for _ in 0..6 {
        let next = renderer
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
