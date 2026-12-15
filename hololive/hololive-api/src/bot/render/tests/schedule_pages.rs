use std::time::Duration;

use bytes::Bytes;
use hololive_render::schedulecard::{self, Template};
use tokio::time::Instant;

use super::schedule::{classic, req, until};
use super::schedule_shared::stored;
use super::support::{
    FakeSchedule, KYOKO_CHANNEL, PNG_SIGNATURE, PhotoServer, Reply, Rig, always, card_schedule,
    extracted_page, kyoko_member, photos, png_page, schedule_member, template_pages, unique_poster,
};
use crate::bot::render::draw::RenderExecutor;
use crate::bot::render::record::{SHARED_MAX_BYTES, encode};
use crate::bot::render::schedule::{Design, FORMAT, ScheduleError, ScheduleKey, validate_album};
use crate::bot::render::variant::IndexFn;

fn bytes(pages: Vec<Vec<u8>>) -> Vec<Bytes> {
    pages.into_iter().map(Bytes::from).collect()
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "matches the ScheduleReply signature"
)]
fn by_template(
    _n: usize,
    _card: &schedulecard::Card,
    template: Template,
) -> Result<Vec<Vec<u8>>, schedulecard::RenderError> {
    Ok(template_pages(template))
}

#[tokio::test]
async fn each_template_is_cached_as_one_bundle() {
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(by_template);
    let member = schedule_member();
    let schedule = card_schedule(unique_poster());
    for _ in 0..2 {
        let renderer = rig.schedule(fake.clone(), 4);
        for template in [Template::Classic, Template::Orbit, Template::Classic] {
            let pages = renderer
                .render(req(&member, &schedule, template))
                .await
                .expect("render");
            assert_eq!(pages, bytes(template_pages(template)));
        }
    }
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn only_matching_templates_are_coalesced() {
    let (fake, open) = FakeSchedule::gated(by_template);
    let mut rig = Rig::new(photos());
    rig.executor = RenderExecutor::new(2);
    let renderer = rig.schedule(fake.clone(), 4);
    let requests = [Template::Classic, Template::Classic, Template::Orbit];
    let tasks: Vec<_> = requests
        .iter()
        .map(|template| {
            let (renderer, template) = (renderer.clone(), *template);
            tokio::spawn(async move {
                renderer
                    .render(req(&schedule_member(), &card_schedule(1), template))
                    .await
            })
        })
        .collect();
    tokio::time::timeout(Duration::from_secs(5), until(|| fake.calls() == 2))
        .await
        .expect("both templates started while the first draw was blocked");
    open.send(()).expect("open");
    for (task, template) in tasks.into_iter().zip(requests) {
        assert_eq!(
            task.await.expect("join").expect("render"),
            bytes(template_pages(template))
        );
    }
    assert_eq!(fake.calls(), 2);
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "matches the ScheduleReply signature"
)]
fn oversized(
    _n: usize,
    _card: &schedulecard::Card,
    _template: Template,
) -> Result<Vec<Vec<u8>>, schedulecard::RenderError> {
    let mut page = vec![0; SHARED_MAX_BYTES / 2 + 1];
    page[..PNG_SIGNATURE.len()].copy_from_slice(PNG_SIGNATURE);
    Ok(vec![page.clone(), page])
}

#[tokio::test]
async fn an_oversized_bundle_is_returned_but_never_cached() {
    let rig = Rig::shared(photos()).await;
    let fake = FakeSchedule::new(oversized);
    let renderer = rig.schedule(fake.clone(), 4);
    let member = schedule_member();
    let schedule = card_schedule(unique_poster());
    for _ in 0..2 {
        let pages = renderer
            .render(req(&member, &schedule, Template::Orbit))
            .await
            .expect("render");
        assert_eq!(pages.len(), 2);
    }
    assert_eq!(fake.calls(), 2);
    assert!(
        stored(&rig, &member, &schedule, Template::Orbit)
            .await
            .is_none()
    );
}

type Corrupt = Box<dyn Fn(&mut Vec<u8>)>;

fn set_u64(offset: usize, value: u64) -> impl Fn(&mut Vec<u8>) {
    move |record| record[offset..offset + 8].copy_from_slice(&value.to_be_bytes())
}

#[tokio::test]
async fn an_invalid_shared_bundle_is_redrawn() {
    let rig = Rig::shared(photos()).await;
    let member = schedule_member();
    let pages = bytes(template_pages(Template::Orbit));
    let last = pages[2].len();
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
        ("excess pages", Box::new(set_u64(40, 1))),
        ("oversized length", Box::new(set_u64(48, u64::MAX))),
        (
            "invalid last page",
            Box::new(move |r: &mut Vec<u8>| {
                let at = r.len() - last;
                r[at] = 0;
            }),
        ),
    ];
    for (name, corrupt) in corruptions {
        let schedule = card_schedule(unique_poster());
        let design = Design {
            format: FORMAT,
            template: Template::Orbit,
            variant: "",
        };
        let (key, hash) = ScheduleKey::new(&member, &schedule, &design).shared();
        let mut record = encode(&hash, &pages).expect("record");
        corrupt(&mut record);
        let store = rig.store.as_ref().expect("store");
        store
            .set_bytes(&key, &record, Duration::from_secs(60))
            .await
            .expect("set");
        let fake = FakeSchedule::new(by_template);
        let got = rig
            .schedule(fake.clone(), 4)
            .render(req(&member, &schedule, Template::Orbit))
            .await;
        assert_eq!(got.expect(name), pages, "{name}");
        assert_eq!(fake.calls(), 1, "{name}");
    }
}

#[tokio::test]
async fn a_partial_draw_is_an_error_and_is_drawn_again() {
    let fake = FakeSchedule::new(|n, _, template| {
        let mut pages = template_pages(template);
        if n == 0 {
            pages[1].clear();
        }
        Ok(pages)
    });
    let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
    let request = || req_owned(Template::Orbit);
    let (member, schedule) = request();
    let first = renderer
        .render(req(&member, &schedule, Template::Orbit))
        .await;
    assert!(matches!(first, Err(ScheduleError::MissingPage)));
    let pages = renderer
        .render(req(&member, &schedule, Template::Orbit))
        .await
        .expect("second");
    assert_eq!(
        (pages, fake.calls()),
        (bytes(template_pages(Template::Orbit)), 2)
    );
}

fn req_owned(
    _template: Template,
) -> (
    hololive_shared::member::Member,
    crate::scheduleposter::PublishedSchedule,
) {
    (schedule_member(), card_schedule(1))
}

#[tokio::test]
async fn a_render_budget_error_is_returned_and_not_cached() {
    let fake = FakeSchedule::new(|_, _, _| Err(schedulecard::RenderError::Budget));
    let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
    let (member, schedule) = req_owned(Template::Orbit);
    for _ in 0..2 {
        let result = renderer
            .render(req(&member, &schedule, Template::Orbit))
            .await;
        assert!(result.is_err_and(|e| e.is_budget()));
    }
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn an_orbit_waiter_gives_up_at_three_quarters_of_its_deadline() {
    let (fake, open) = FakeSchedule::gated(by_template);
    let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
    let (member, schedule) = req_owned(Template::Orbit);
    let started = Instant::now();
    let mut request = req(&member, &schedule, Template::Orbit);
    request.deadline = Some(started + Duration::from_millis(400));
    let result = renderer.render(request).await;
    let waited = started.elapsed();
    assert!(result.is_err_and(|e| e.is_budget()));
    assert!(
        waited >= Duration::from_millis(290) && waited < Duration::from_millis(400),
        "{waited:?}"
    );
    open.send(()).expect("open");
    let pages = renderer
        .render(req(&member, &schedule, Template::Orbit))
        .await
        .expect("after");
    assert_eq!((pages.len(), fake.calls()), (3, 1));
}

#[test]
fn an_album_over_the_combined_budget_is_rejected() {
    let mut page = vec![0; 4 << 20];
    page[..PNG_SIGNATURE.len()].copy_from_slice(PNG_SIGNATURE);
    let pages = vec![Bytes::from(page); schedulecard::MAX_PAGES];
    assert!(validate_album(&pages).is_err_and(|e| e.is_budget()));
    assert!(validate_album(&pages[..7]).is_ok());
    assert!(matches!(
        validate_album(&[]),
        Err(ScheduleError::MissingPage)
    ));
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "matches the ScheduleReply signature"
)]
fn variant_page(
    _n: usize,
    card: &schedulecard::Card,
    _template: Template,
) -> Result<Vec<Vec<u8>>, schedulecard::RenderError> {
    Ok(vec![png_page(&format!(
        "variant={}",
        card.variant.as_deref().unwrap_or_default()
    ))])
}

fn kyoko_pool() -> Vec<&'static str> {
    schedulecard::variants(KYOKO_CHANNEL, FORMAT, Template::Classic)
}

#[tokio::test]
async fn the_same_design_is_never_served_twice_in_a_row() {
    let pool = kyoko_pool();
    assert!(pool.len() >= 3, "{pool:?}");
    let fake = FakeSchedule::new(variant_page);
    let renderer = Rig::new(photos()).schedule(fake.clone(), 32);
    let mut served: Vec<String> = Vec::new();
    for _ in 0..6 {
        let pages = classic(&renderer, &kyoko_member(), &card_schedule(1))
            .await
            .expect("render");
        let text = String::from_utf8_lossy(&pages[0][PNG_SIGNATURE.len()..]).into_owned();
        assert_ne!(served.last(), Some(&text));
        served.push(text);
    }
    let drawn: Vec<Option<String>> = fake.cards().into_iter().map(|c| c.variant).collect();
    assert_eq!(drawn, [Some(pool[0].to_owned()), Some(pool[1].to_owned())]);
}

#[tokio::test]
async fn one_design_is_kept_outside_the_poster_pool() {
    for (member, template) in [
        (kyoko_member(), Template::Orbit),
        (schedule_member(), Template::Classic),
    ] {
        let fake = FakeSchedule::new(variant_page);
        let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
        for _ in 0..3 {
            let pages = renderer
                .render(req(&member, &card_schedule(1), template))
                .await
                .expect("render");
            assert_eq!(pages, [Bytes::from(png_page("variant="))]);
        }
        assert_eq!(
            fake.cards()
                .into_iter()
                .map(|c| c.variant)
                .collect::<Vec<_>>(),
            [None]
        );
    }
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
        let pages = classic(&renderer, &kyoko_member(), &schedule)
            .await
            .expect("render");
        assert_eq!(
            pages,
            [Bytes::from(png_page(&format!("variant={}", pool[want])))]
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
    let warmed = renderer
        .prewarm(&member, &schedule, Template::Classic)
        .await
        .expect("prewarm");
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
        restarted
            .prewarm(&member, &schedule, Template::Classic)
            .await
            .expect("cold"),
        0
    );
    assert_eq!(cold.calls(), 0);
}

#[tokio::test]
async fn prewarm_skips_a_render_budget_error() {
    let fake = FakeSchedule::new(|_, _, _| Err(schedulecard::RenderError::Budget));
    let renderer = Rig::new(photos()).schedule(fake, 8);
    let warmed = renderer
        .prewarm(&schedule_member(), &card_schedule(99), Template::Classic)
        .await;
    assert_eq!(warmed.expect("prewarm"), 0);
}

#[tokio::test]
async fn prewarm_skips_a_member_whose_photo_fails() {
    let server = PhotoServer::start(always(Reply::Status(503))).await;
    let rig = Rig::shared(server.photos()).await;
    let fake = FakeSchedule::new(extracted_page);
    let member = hololive_shared::member::Member {
        photo: server.url("/schedule-fail=s88-c"),
        ..schedule_member()
    };
    let schedule = card_schedule(unique_poster());
    let warmed = rig
        .schedule(fake.clone(), 8)
        .prewarm(&member, &schedule, Template::Classic)
        .await;
    assert_eq!((warmed.expect("prewarm"), fake.calls()), (0, 0));
    assert_eq!(server.traffic.requests(), 1);
}

#[tokio::test]
async fn the_real_renderer_draws_a_classic_card() {
    let config = crate::bot::render::schedule::ScheduleConfig {
        store: None,
        photos: photos(),
        metrics: std::sync::Arc::default(),
    };
    let renderer = crate::bot::render::schedule::Schedule::new(config).expect("fonts");
    let pages = classic(&renderer, &schedule_member(), &card_schedule(1))
        .await
        .expect("render");
    assert!(validate_album(&pages).is_ok());
}
