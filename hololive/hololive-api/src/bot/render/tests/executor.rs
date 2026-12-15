use std::sync::Arc;
use std::time::Duration;

use hololive_render::calendar::Theme;
use hololive_render::schedulecard::Template;
use tokio::time::timeout;

use super::schedule::{classic, req, until};
use super::support::{
    FakeCalendar, FakeSchedule, PhotoServer, Reply, Rig, always, birthday, card_schedule,
    extracted_page, photos, schedule_member, unique_year,
};
use crate::bot::render::calendar::CalendarMonth;
use crate::bot::render::draw::{Priority, RenderExecutor};

const WAIT: Duration = Duration::from_secs(5);

async fn queued(rig: &Rig, expected: &[Priority]) {
    timeout(WAIT, until(|| rig.executor.queued() == expected))
        .await
        .expect("queued render priorities");
}

#[tokio::test]
async fn calendar_and_schedule_share_priority_and_promote_one_in_flight_drawing() {
    use Priority::{Notice, Prewarm, Request};
    let mut rig = Rig::new(photos());
    rig.executor = RenderExecutor::new(1);
    let (fake, release) = FakeSchedule::gated(extracted_page);
    let schedule = rig.schedule(fake.clone(), 8);
    let first = schedule.clone();
    let running =
        tokio::spawn(async move { classic(&first, &schedule_member(), &card_schedule(1)).await });
    timeout(WAIT, until(|| fake.calls() == 1))
        .await
        .expect("running");

    let warm = schedule.clone();
    let low = tokio::spawn(async move {
        warm.prewarm(&schedule_member(), &card_schedule(2), Template::Classic)
            .await
    });
    queued(&rig, &[Prewarm]).await;
    let delivery = schedule.clone();
    let normal = tokio::spawn(async move {
        let member = schedule_member();
        let card = card_schedule(3);
        delivery
            .render_notice(req(&member, &card, Template::Classic), &[])
            .await
    });
    queued(&rig, &[Prewarm, Notice]).await;
    let calendar = rig.calendar(Arc::new(FakeCalendar::default()));
    let high = tokio::spawn(async move {
        let month = CalendarMonth {
            year: unique_year(),
            month: 6,
        };
        let entries = birthday("달력", String::new());
        calendar
            .render_with_theme(month, Theme::PrismDaylight, &entries)
            .await
    });
    queued(&rig, &[Prewarm, Notice, Request]).await;
    let shared =
        tokio::spawn(
            async move { classic(&schedule, &schedule_member(), &card_schedule(2)).await },
        );
    queued(&rig, &[Request, Notice, Request]).await;
    release.send(()).expect("unblock");
    running.await.expect("first").expect("running draw");
    low.await.expect("low").expect("warm");
    normal.await.expect("normal").expect("notice");
    high.await.expect("high").expect("calendar");
    shared.await.expect("shared").expect("request");
    assert_eq!(fake.calls(), 3);
}

#[tokio::test]
async fn expired_prewarm_removes_photo_decode_from_the_shared_render_queue() {
    let server = PhotoServer::start(always(Reply::Png)).await;
    let mut rig = Rig::new(server.photos());
    rig.executor = RenderExecutor::new(1);
    let (fake, release) = FakeSchedule::gated(extracted_page);
    let schedule = rig.schedule(fake.clone(), 8);
    let first = schedule.clone();
    let running =
        tokio::spawn(async move { classic(&first, &schedule_member(), &card_schedule(1)).await });
    timeout(WAIT, until(|| fake.calls() == 1))
        .await
        .expect("running");
    let mut member = schedule_member();
    member.photo = server.url("/photo=s88-c");
    let warming = tokio::spawn(async move {
        schedule
            .prewarm(&member, &card_schedule(2), Template::Classic)
            .await
    });
    queued(&rig, &[Priority::Prewarm]).await;
    tokio::time::pause();
    tokio::time::advance(super::super::photos::FETCH_BUDGET).await;
    tokio::time::resume();
    let count = timeout(WAIT, warming)
        .await
        .expect("deadline")
        .expect("task")
        .expect("warm");
    assert_eq!(count, 0);
    assert_eq!(rig.executor.queued(), Vec::<Priority>::new());
    release.send(()).expect("unblock");
    running.await.expect("first").expect("draw");
    assert_eq!(fake.calls(), 1);
}
