use std::time::Duration;

use bytes::Bytes;

use super::schedule::{classic, req};
use super::schedule_shared::stored;
use super::support::{
    FakeSchedule, KYOKO_CHANNEL, PNG_SIGNATURE, PhotoServer, Reply, Rig, always, card_schedule,
    extracted_page, kyoko_member, photos, png_page, schedule_member, unique_poster,
};
use crate::render::record::{SHARED_MAX_BYTES, encode};
use crate::render::schedule::ScheduleKey;
use crate::render::variant::IndexFn;

#[expect(
    clippy::unnecessary_wraps,
    reason = "matches the ScheduleReply signature"
)]
fn oversized(
    _n: usize,
    _card: &hololive_render_schedule::Card,
) -> Result<Vec<u8>, hololive_render_schedule::RenderError> {
    let mut page = vec![0; SHARED_MAX_BYTES + 1];
    page[..PNG_SIGNATURE.len()].copy_from_slice(PNG_SIGNATURE);
    Ok(page)
}

#[tokio::test]
async fn an_oversized_card_is_returned_but_never_cached() {
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(oversized);
    let renderer = rig.schedule(fake.clone(), 4);
    let member = schedule_member();
    let schedule = card_schedule(unique_poster());
    for _ in 0..2 {
        let image = renderer
            .render(req(&member, &schedule))
            .await
            .expect("render");
        assert_eq!(image.len(), SHARED_MAX_BYTES + 1);
    }
    assert_eq!(fake.calls(), 2);
    assert!(stored(&rig, &member, &schedule).await.is_none());
}

type Corrupt = Box<dyn Fn(&mut Vec<u8>)>;

fn set_u64(offset: usize, value: u64) -> impl Fn(&mut Vec<u8>) {
    move |record| record[offset..offset + 8].copy_from_slice(&value.to_be_bytes())
}

#[tokio::test]
async fn an_invalid_shared_bundle_is_redrawn() {
    let rig = Rig::shared(photos()).await;
    let member = schedule_member();
    let image = png_page("cached");
    let corruptions: Vec<(&str, Corrupt)> = vec![
        ("wrong input", Box::new(|r: &mut Vec<u8>| r[0] ^= 1)),
        (
            "truncated",
            Box::new(|r: &mut Vec<u8>| {
                r.pop();
            }),
        ),
        ("missing page", Box::new(set_u64(40, 4))),
        ("unbounded count", Box::new(set_u64(40, u64::MAX))),
        ("no pages", Box::new(set_u64(40, 0))),
        ("oversized length", Box::new(set_u64(48, u64::MAX))),
        ("invalid image", Box::new(|r: &mut Vec<u8>| r[56] = 0)),
        (
            "multiple valid pages",
            Box::new(|r: &mut Vec<u8>| {
                let extra = r[48..].to_vec();
                r.extend_from_slice(&extra);
                let size = r.len() as u64;
                r[32..40].copy_from_slice(&size.to_be_bytes());
                r[40..48].copy_from_slice(&2_u64.to_be_bytes());
            }),
        ),
    ];
    for (name, corrupt) in corruptions {
        let schedule = card_schedule(unique_poster());
        let (key, hash) = ScheduleKey::new(&member, &schedule, "").shared();
        let mut record = encode(&hash, &image).expect("record");
        corrupt(&mut record);
        let store = rig.store.as_ref().expect("store");
        store
            .set_bytes(&key, &record, Duration::from_secs(60))
            .await
            .expect("set");
        let fake = FakeSchedule::new(|_, _| Ok(png_page("rendered")));
        let got = rig
            .schedule(fake.clone(), 4)
            .render(req(&member, &schedule))
            .await;
        assert_eq!(
            got.expect(name),
            Bytes::from(png_page("rendered")),
            "{name}"
        );
        assert_eq!(fake.calls(), 1, "{name}");
    }
}

#[tokio::test]
async fn a_render_budget_error_is_returned_and_not_cached() {
    let fake = FakeSchedule::new(|_, _| Err(hololive_render_schedule::RenderError::Budget));
    let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
    let (member, schedule) = (schedule_member(), card_schedule(1));
    for _ in 0..2 {
        let result = renderer.render(req(&member, &schedule)).await;
        assert!(result.is_err_and(|e| e.is_budget()));
    }
    assert_eq!(fake.calls(), 2);
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "matches the ScheduleReply signature"
)]
fn variant_page(
    _n: usize,
    card: &hololive_render_schedule::Card,
) -> Result<Vec<u8>, hololive_render_schedule::RenderError> {
    Ok(png_page(&format!(
        "variant={}",
        card.variant.as_deref().unwrap_or_default()
    )))
}

fn kyoko_pool() -> Vec<&'static str> {
    hololive_render_schedule::variants(KYOKO_CHANNEL)
}

#[tokio::test]
async fn the_same_design_is_never_served_twice_in_a_row() {
    let pool = kyoko_pool();
    assert!(pool.len() >= 3, "{pool:?}");
    let fake = FakeSchedule::new(variant_page);
    let renderer = Rig::new(photos()).schedule(fake.clone(), 32);
    let mut served: Vec<String> = Vec::new();
    for _ in 0..6 {
        let image = classic(&renderer, &kyoko_member(), &card_schedule(1))
            .await
            .expect("render");
        let text = String::from_utf8_lossy(&image[PNG_SIGNATURE.len()..]).into_owned();
        assert_ne!(served.last(), Some(&text));
        served.push(text);
    }
    let drawn: Vec<Option<String>> = fake.cards().into_iter().map(|c| c.variant).collect();
    assert_eq!(drawn, [Some(pool[0].to_owned()), Some(pool[1].to_owned())]);
}

#[tokio::test]
async fn one_design_is_kept_outside_the_poster_pool() {
    let member = schedule_member();
    let fake = FakeSchedule::new(variant_page);
    let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
    for _ in 0..3 {
        let image = renderer
            .render(req(&member, &card_schedule(1)))
            .await
            .expect("render");
        assert_eq!(image, Bytes::from(png_page("variant=")));
    }
    assert_eq!(
        fake.cards()
            .into_iter()
            .map(|c| c.variant)
            .collect::<Vec<_>>(),
        [None]
    );
}

#[tokio::test]
async fn the_shared_cache_keeps_designs_apart() {
    let rig = Rig::shared(photos()).await;
    let pool = kyoko_pool();
    let fake = FakeSchedule::new(variant_page);
    let schedule = card_schedule(unique_poster());
    let picks: [IndexFn; 3] = [|_| 1, |_| 1, |_| 2];
    for (pick, want) in picks.into_iter().zip([1, 1, 2]) {
        let renderer = rig.schedule_with(fake.clone(), 4, pick);
        let image = classic(&renderer, &kyoko_member(), &schedule)
            .await
            .expect("render");
        assert_eq!(
            image,
            Bytes::from(png_page(&format!("variant={}", pool[want])))
        );
    }
    let drawn: Vec<Option<String>> = fake.cards().into_iter().map(|c| c.variant).collect();
    assert_eq!(drawn, [Some(pool[1].to_owned()), Some(pool[2].to_owned())]);
}

#[tokio::test]
async fn prewarm_draws_every_design_once_and_survives_a_restart() {
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(extracted_page);
    let renderer = rig.schedule(fake.clone(), 16);
    let member = kyoko_member();
    let schedule = card_schedule(unique_poster());
    let pool = kyoko_pool();
    let warmed = renderer.prewarm(&member, &schedule).await.expect("prewarm");
    assert_eq!((warmed, fake.calls()), (pool.len(), pool.len()));
    for _ in 0..pool.len() * 2 {
        classic(&renderer, &member, &schedule)
            .await
            .expect("render");
    }
    assert_eq!(fake.calls(), pool.len());
    let cold = FakeSchedule::new(extracted_page);
    let restarted = rig.schedule(cold.clone(), 16);
    assert_eq!(
        restarted.prewarm(&member, &schedule).await.expect("cold"),
        0
    );
    assert_eq!(cold.calls(), 0);
}

#[tokio::test]
async fn prewarm_skips_a_render_budget_error() {
    let fake = FakeSchedule::new(|_, _| Err(hololive_render_schedule::RenderError::Budget));
    let renderer = Rig::new(photos()).schedule(fake, 8);
    let warmed = renderer
        .prewarm(&schedule_member(), &card_schedule(99))
        .await;
    assert_eq!(warmed.expect("prewarm"), 0);
}

#[tokio::test]
async fn prewarm_skips_a_member_whose_photo_fails() {
    let server = PhotoServer::start(always(Reply::Status(503))).await;
    let rig = Rig::shared(server.photos()).await;
    let fake = FakeSchedule::new(extracted_page);
    let member = hololive_store::member::Member {
        photo: server.url("/schedule-fail=s88-c"),
        ..schedule_member()
    };
    let schedule = card_schedule(unique_poster());
    let warmed = rig
        .schedule(fake.clone(), 8)
        .prewarm(&member, &schedule)
        .await;
    assert_eq!((warmed.expect("prewarm"), fake.calls()), (0, 0));
    assert_eq!(server.traffic.requests(), 1);
}

#[tokio::test]
async fn the_real_renderer_draws_a_classic_card() {
    let config = crate::render::schedule::ScheduleConfig {
        store: None,
        photos: photos(),
        metrics: std::sync::Arc::default(),
    };
    let renderer = crate::render::schedule::Schedule::new(config).expect("fonts");
    let image = classic(&renderer, &schedule_member(), &card_schedule(1))
        .await
        .expect("render");
    super::support::assert_card_png(&image);
}
