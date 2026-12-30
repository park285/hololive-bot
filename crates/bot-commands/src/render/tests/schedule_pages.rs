use bytes::Bytes;

use super::schedule::{classic, req};
use super::support::{
    FakeSchedule, KYOKO_CHANNEL, PNG_SIGNATURE, PhotoServer, Reply, Rig, always, card_schedule,
    extracted_page, kyoko_member, photos, png_page, schedule_member,
};
use crate::render::ScheduleError;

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
async fn prewarm_draws_every_design_once() {
    let fake = FakeSchedule::new(extracted_page);
    let renderer = Rig::new(photos()).schedule(fake.clone(), 16);
    let member = kyoko_member();
    let schedule = card_schedule(1);
    let pool = kyoko_pool();
    let warmed = renderer.prewarm(&member, &schedule).await.expect("prewarm");
    assert_eq!((warmed, fake.calls()), (pool.len(), pool.len()));
    for _ in 0..pool.len() * 2 {
        classic(&renderer, &member, &schedule)
            .await
            .expect("render");
    }
    assert_eq!(renderer.prewarm(&member, &schedule).await.expect("warm"), 0);
    assert_eq!(fake.calls(), pool.len());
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
    let rig = Rig::new(server.photos());
    let fake = FakeSchedule::new(extracted_page);
    let member = hololive_store::member::Member {
        photo: server.url("/schedule-fail=s88-c"),
        ..schedule_member()
    };
    let schedule = card_schedule(1);
    let warmed = rig
        .schedule(fake.clone(), 8)
        .prewarm(&member, &schedule)
        .await;
    let error = warmed.expect_err("prewarm");
    std::assert_matches!(error.source, ScheduleError::MissingPhoto);
    assert_eq!((error.warmed, fake.calls()), (0, 0));
    assert_eq!(server.traffic.requests(), 1);
}

#[tokio::test]
async fn the_real_renderer_draws_a_classic_card() {
    let config = crate::render::schedule::ScheduleConfig {
        photos: photos(),
        metrics: std::sync::Arc::default(),
    };
    let renderer = crate::render::schedule::Schedule::new(config).expect("fonts");
    let image = classic(&renderer, &schedule_member(), &card_schedule(1))
        .await
        .expect("render");
    super::support::assert_card_png(&image);
}
