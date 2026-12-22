use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use hololive_api_shared::scheduleposter::{ChangeKind, PublishedSchedule, RowStatus};
use hololive_render_schedule::{Card, Status};
use hololive_store::member::Member;

use super::schedule_card::{at, ch, changed_schedule};
use super::support::{
    FakeSchedule, LATE23, Rig, card_schedule, extracted_page, november, photos, png_page, recorded,
    schedule_member,
};
use crate::render::metrics::{CacheName, Lookup, Path, Tier};
use crate::render::schedule::{Schedule, ScheduleError, ScheduleRequest};

pub(super) const fn req<'a>(
    member: &'a Member,
    schedule: &'a PublishedSchedule,
) -> ScheduleRequest<'a> {
    ScheduleRequest {
        member,
        schedule,
        variant_seed: None,
    }
}

pub(super) async fn classic(
    renderer: &Schedule,
    member: &Member,
    schedule: &PublishedSchedule,
) -> Result<Bytes, ScheduleError> {
    renderer.render(req(member, schedule)).await
}

pub(super) async fn until(done: impl Fn() -> bool) {
    while !done() {
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

fn setup(entries: usize) -> (Schedule, Arc<FakeSchedule>) {
    let fake = FakeSchedule::new(extracted_page);
    (Rig::new(photos()).schedule(fake.clone(), entries), fake)
}

#[tokio::test]
async fn a_revoked_change_is_redrawn() {
    let (renderer, fake) = setup(4);
    let mut schedule = changed_schedule();
    classic(&renderer, &schedule_member(), &schedule)
        .await
        .expect("first");
    schedule.changes.retain(|c| c.post_id != 102);
    classic(&renderer, &schedule_member(), &schedule)
        .await
        .expect("revoked");
    assert_eq!(fake.calls(), 2);
    assert_eq!(fake.cards()[1].items[2].status, Status::Planned);
}

#[tokio::test]
async fn polished_rows_and_changes_are_redrawn_once() {
    let (renderer, fake) = setup(4);
    let mut schedule = changed_schedule();
    let polished = schedule.updated_at() + time::Duration::hours(1);
    let member = schedule_member();
    classic(&renderer, &member, &schedule)
        .await
        .expect("before");
    "윤문한 잡담".clone_into(&mut schedule.rows[0].title_ko);
    schedule.rows[0].edited_at = Some(polished);
    classic(&renderer, &member, &schedule).await.expect("row");
    assert_eq!(fake.calls(), 2);
    "윤문한 콜라보".clone_into(&mut schedule.changes[0].title_ko);
    schedule.changes[0].edited_at = Some(polished + time::Duration::minutes(1));
    classic(&renderer, &member, &schedule)
        .await
        .expect("change");
    classic(&renderer, &member, &schedule).await.expect("same");
    assert_eq!(fake.calls(), 3);
    assert_eq!(fake.cards()[1].items[0].title, "윤문한 잡담");
}

#[tokio::test]
async fn applied_and_same_changes_each_redraw_once() {
    let (renderer, fake) = setup(4);
    let member = schedule_member();
    let mut schedule = card_schedule(1);
    let when = schedule.extracted_at + time::Duration::hours(1);
    classic(&renderer, &member, &schedule).await.expect("none");
    let mut later = ch(101, 1, ChangeKind::TimeChanged);
    (later.slot, later.start) = (1, Some("21:30".into()));
    schedule.changes = vec![recorded(later, when)];
    classic(&renderer, &member, &schedule)
        .await
        .expect("applied");
    let mut same = ch(102, 1, ChangeKind::Same);
    (same.slot, same.day, same.start) = (1, Some(november(9)), Some("21:30".into()));
    same.status = Some(RowStatus::Planned);
    schedule
        .changes
        .push(recorded(same, when + time::Duration::hours(1)));
    classic(&renderer, &member, &schedule).await.expect("same");
    assert_eq!(fake.calls(), 3);
    assert_eq!(fake.cards()[2].extracted_at, when);
    let mut off = ch(103, 1, ChangeKind::Off);
    (off.slot, off.start, off.status) = (2, Some(String::new()), Some(RowStatus::Off));
    schedule
        .changes
        .push(recorded(off, when + time::Duration::hours(2)));
    classic(&renderer, &member, &schedule).await.expect("later");
    classic(&renderer, &member, &schedule)
        .await
        .expect("cached");
    assert_eq!(fake.calls(), 4);
}

#[tokio::test]
async fn revoking_a_same_change_redraws_the_earlier_post() {
    let (renderer, fake) = setup(4);
    let member = schedule_member();
    let mut schedule = card_schedule(1);
    let base = schedule.extracted_at;
    let mut earlier = ch(101, 1, ChangeKind::TimeChanged);
    (earlier.slot, earlier.start) = (1, Some("22:00".into()));
    let mut earlier = recorded(earlier, base + time::Duration::hours(2));
    earlier.posted_at = Some(base + time::Duration::minutes(1));
    let mut same = ch(102, 1, ChangeKind::Same);
    (same.slot, same.day, same.start) = (1, Some(november(9)), Some("21:00".into()));
    same.status = Some(RowStatus::Planned);
    schedule.changes = vec![earlier, recorded(same, base + time::Duration::hours(1))];
    classic(&renderer, &member, &schedule).await.expect("both");
    assert_eq!(fake.cards()[0].items[0].start, "21:00");
    schedule.changes.truncate(1);
    classic(&renderer, &member, &schedule)
        .await
        .expect("revoked");
    assert_eq!(fake.calls(), 2);
    assert_eq!(fake.cards()[1].items[0].start, "22:00");
}

#[tokio::test]
async fn a_requeued_later_post_redraws_at_every_step() {
    let (renderer, fake) = setup(8);
    let member = schedule_member();
    let mut schedule = card_schedule(1);
    let hour = |h: i64| schedule.extracted_at + time::Duration::hours(h);
    let mut earlier = ch(101, 1, ChangeKind::TimeChanged);
    (earlier.slot, earlier.start) = (1, Some(LATE23.into()));
    let mut earlier = recorded(earlier, hour(2));
    earlier.posted_at = Some(hour(0) + time::Duration::minutes(1));
    let mut first = ch(102, 1, ChangeKind::TimeChanged);
    (first.slot, first.start) = (1, Some(LATE23.into()));
    let first = recorded(first, hour(1));
    let mut again = ch(102, 1, ChangeKind::Same);
    (again.slot, again.day, again.start) = (1, Some(november(9)), Some(LATE23.into()));
    again.status = Some(RowStatus::Planned);
    let again = recorded(again, hour(3));
    let steps = [
        (vec![], "21:00", hour(0)),
        (vec![first], LATE23, hour(1)),
        (vec![earlier.clone()], LATE23, hour(2)),
        (vec![earlier, again.clone()], LATE23, hour(2)),
        (vec![again], LATE23, hour(0)),
    ];
    for (i, (changes, start, updated)) in steps.into_iter().enumerate() {
        schedule.changes = changes;
        classic(&renderer, &member, &schedule)
            .await
            .expect("render");
        assert_eq!(fake.calls(), i + 1);
        let card = &fake.cards()[i];
        assert_eq!(
            (card.items[0].start.as_str(), card.extracted_at),
            (start, updated),
            "step {i}"
        );
    }
}

#[tokio::test]
async fn each_key_is_drawn_once() {
    let (renderer, fake) = setup(4);
    let member = schedule_member();
    let mut schedule = card_schedule(1);
    let first = classic(&renderer, &member, &schedule).await.expect("first");
    let second = classic(&renderer, &member, &schedule)
        .await
        .expect("second");
    assert_eq!((first, fake.calls()), (second, 1));
    schedule.extracted_at += time::Duration::minutes(1);
    classic(&renderer, &member, &schedule)
        .await
        .expect("re-extracted");
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn the_least_recently_used_card_is_evicted() {
    for (order, draws) in [(vec![1, 2, 3, 3, 2, 1], 4), (vec![1, 2, 1, 3, 1], 3)] {
        let (renderer, fake) = setup(2);
        for poster in order {
            classic(&renderer, &schedule_member(), &card_schedule(poster))
                .await
                .expect("render");
        }
        assert_eq!(fake.calls(), draws);
    }
}

#[tokio::test]
async fn a_renamed_member_is_redrawn() {
    let (renderer, fake) = setup(4);
    let mut member = schedule_member();
    classic(&renderer, &member, &card_schedule(1))
        .await
        .expect("first");
    "쿄코쨩".clone_into(&mut member.short_korean_name);
    classic(&renderer, &member, &card_schedule(1))
        .await
        .expect("renamed");
    assert_eq!(fake.calls(), 2);
    assert_eq!(fake.cards()[1].member_name, "쿄코쨩");
}

#[tokio::test]
async fn failures_are_not_cached() {
    let fake = FakeSchedule::new(|_, _| Ok(Vec::new()));
    let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
    for _ in 0..2 {
        let result = classic(&renderer, &schedule_member(), &card_schedule(1)).await;
        assert!(matches!(result, Err(ScheduleError::MissingPage)));
    }
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn a_draw_panic_is_an_error_and_the_next_render_draws_again() {
    let fake = FakeSchedule::new(|n, card| {
        assert!(n > 0, "draw exploded");
        extracted_page(n, card)
    });
    let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
    assert!(
        classic(&renderer, &schedule_member(), &card_schedule(1))
            .await
            .is_err()
    );
    let image = classic(&renderer, &schedule_member(), &card_schedule(1))
        .await
        .expect("after");
    assert!(image.starts_with(super::support::PNG_SIGNATURE));
    assert_eq!(fake.calls(), 2);
}

#[tokio::test]
async fn waiters_share_one_draw_even_when_the_first_caller_leaves() {
    let (fake, open) = FakeSchedule::gated(|_, card| Ok(png_page(&card.member_name)));
    let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
    let spawn = || {
        let renderer = renderer.clone();
        tokio::spawn(async move { classic(&renderer, &schedule_member(), &card_schedule(1)).await })
    };
    let first = spawn();
    until(|| fake.calls() == 1).await;
    let waiters: Vec<_> = (0..8).map(|_| spawn()).collect();
    first.abort();
    assert!(first.await.is_err_and(|e| e.is_cancelled()));
    open.send(()).expect("open");
    for waiter in waiters {
        assert_eq!(
            waiter.await.expect("join").expect("render"),
            Bytes::from(png_page("쿄코"))
        );
    }
    classic(&renderer, &schedule_member(), &card_schedule(1))
        .await
        .expect("cached");
    assert_eq!(fake.calls(), 1);
}

#[expect(
    clippy::unnecessary_wraps,
    reason = "matches the ScheduleReply signature"
)]
fn title_and_status(
    _n: usize,
    card: &Card,
) -> Result<Vec<u8>, hololive_render_schedule::RenderError> {
    Ok(png_page(&format!(
        "{}{}",
        card.items[0].title,
        card.items[2].status.as_str()
    )))
}

fn in_flight_variants() -> Vec<(&'static str, PublishedSchedule)> {
    let base = changed_schedule();
    let later_at = base.updated_at() + time::Duration::hours(1);
    let mut title = ch(105, 1, ChangeKind::ContentChanged);
    title.slot = 1;
    "새 제목".clone_into(&mut title.title_ko);
    let mut revoked = changed_schedule();
    revoked.changes.retain(|c| c.post_id != 102);
    let mut later = changed_schedule();
    later.changes.push(recorded(title.clone(), later_at));
    let mut rematched = changed_schedule();
    rematched.changes[0] = recorded(title, later_at);
    let mut reextracted = changed_schedule();
    reextracted.extracted_at += time::Duration::minutes(1);
    "다시 뽑은 제목".clone_into(&mut reextracted.rows[0].title_ko);
    let mut same = ch(106, 1, ChangeKind::Same);
    (same.slot, same.day, same.start) = (1, Some(november(9)), Some("20:30".into()));
    same.status = Some(RowStatus::Planned);
    let mut confirmed = changed_schedule();
    confirmed.changes.push(recorded(same, at(9, 4)));
    vec![
        ("later change", later),
        ("revoked earlier change", revoked),
        ("same count, later record", rematched),
        ("re-extracted rows", reextracted),
        ("earlier same change", confirmed),
    ]
}

type Pending = tokio::task::JoinHandle<Result<Bytes, ScheduleError>>;

fn spawn_classic(renderer: &Schedule, schedule: PublishedSchedule) -> Pending {
    let renderer = renderer.clone();
    tokio::spawn(async move { classic(&renderer, &schedule_member(), &schedule).await })
}

#[tokio::test]
async fn a_changed_schedule_never_joins_an_in_flight_draw() {
    for (name, next) in in_flight_variants() {
        let (fake, open) = FakeSchedule::gated(title_and_status);
        let renderer = Rig::new(photos()).schedule(fake.clone(), 4);
        let first = spawn_classic(&renderer, changed_schedule());
        until(|| fake.calls() == 1).await;
        let pending = spawn_classic(&renderer, next.clone());
        tokio::time::sleep(Duration::from_millis(20)).await;
        open.send(()).expect("open");
        first.await.expect("join").expect("first");
        let got = pending.await.expect("join").expect("next");
        let want = super::schedule_card::plain(&next);
        let expected = format!("{}{}", want.items[0].title, want.items[2].status.as_str());
        assert_eq!(got, Bytes::from(png_page(&expected)), "{name}");
        assert_eq!(fake.calls(), 2, "{name}");
    }
}

pub(super) fn highlighted() -> PublishedSchedule {
    let mut schedule = card_schedule(1);
    let when = schedule.extracted_at + time::Duration::hours(1);
    let mut late = ch(101, 1, ChangeKind::TimeChanged);
    (late.slot, late.start) = (1, Some("21:30".into()));
    let mut cancelled = ch(102, 1, ChangeKind::Cancelled);
    (cancelled.slot, cancelled.status) = (2, Some(RowStatus::Cancelled));
    let mut added = ch(102, 2, ChangeKind::Added);
    (added.day, added.start, added.status) = (
        Some(november(13)),
        Some("20:00".into()),
        Some(RowStatus::Planned),
    );
    "추가 방송".clone_into(&mut added.title_ko);
    schedule.changes = vec![
        recorded(late, when),
        recorded(cancelled, when),
        recorded(added, when),
    ];
    schedule
}

pub(super) fn highlighted_titles(card: &Card) -> Vec<String> {
    card.items
        .iter()
        .filter(|i| i.highlight)
        .map(|i| i.title.clone())
        .collect()
}

#[tokio::test]
async fn only_the_noticed_posts_are_highlighted() {
    let (renderer, fake) = setup(4);
    let schedule = highlighted();
    let member = schedule_member();
    for (posts, want) in [
        (vec![102], vec!["게임", "추가 방송"]),
        (vec![102, 101], vec!["잡담", "게임", "추가 방송"]),
    ] {
        renderer
            .render_changes(req(&member, &schedule), &posts)
            .await
            .expect("render");
        assert_eq!(highlighted_titles(fake.cards().last().expect("card")), want);
    }
    for posts in [vec![], vec![0]] {
        let result = renderer
            .render_changes(req(&member, &schedule), &posts)
            .await;
        assert!(matches!(result, Err(ScheduleError::InvalidHighlight(_))));
    }
}

async fn warm(renderer: Schedule) -> usize {
    let schedule = card_schedule(701);
    renderer
        .prewarm(&schedule_member(), &schedule)
        .await
        .expect("prewarm")
}

async fn request(renderer: Schedule) -> Bytes {
    let schedule = card_schedule(701);
    let image = renderer.render(req(&schedule_member(), &schedule)).await;
    image.expect("request")
}

async fn prewarm_and_request(prewarm_first: bool) -> (usize, Bytes, usize) {
    let (fake, open) = FakeSchedule::gated(|_, _| Ok(png_page("S")));
    let renderer = Rig::new(photos()).schedule(fake.clone(), 16);
    let (warm, request) = if prewarm_first {
        let warm = tokio::spawn(warm(renderer.clone()));
        until(|| fake.calls() == 1).await;
        (warm, tokio::spawn(request(renderer)))
    } else {
        let request = tokio::spawn(request(renderer.clone()));
        until(|| fake.calls() == 1).await;
        (tokio::spawn(warm(renderer)), request)
    };
    tokio::time::sleep(Duration::from_millis(20)).await;
    open.send(()).expect("open");
    let warmed = warm.await.expect("join");
    let image = request.await.expect("join");
    (warmed, image, fake.calls())
}

#[tokio::test]
async fn prewarm_and_requests_share_one_draw_in_either_order() {
    assert_eq!(
        prewarm_and_request(true).await,
        (1, Bytes::from(png_page("S")), 1)
    );
    assert_eq!(
        prewarm_and_request(false).await,
        (0, Bytes::from(png_page("S")), 1)
    );
}

#[tokio::test]
async fn warm_requests_hit_memory_quickly() {
    let fake = FakeSchedule::new(|_, _| Ok(super::support::png(128 << 10, 1)));
    let rig = Rig::new(photos());
    let renderer = rig.schedule(fake, 64);
    let members: Vec<Member> = (1..=8)
        .map(|i| super::support::member(i, &format!("UCperf{i:02}"), &format!("Perf {i:02}")))
        .collect();
    let schedules: Vec<PublishedSchedule> = (0..8).map(|i| card_schedule(800 + i)).collect();
    for (member, schedule) in members.iter().zip(&schedules) {
        renderer.prewarm(member, schedule).await.expect("prewarm");
    }
    let mut took = Vec::with_capacity(400);
    for i in 0..400 {
        let started = std::time::Instant::now();
        let image = renderer
            .render(req(&members[i % 8], &schedules[i % 8]))
            .await;
        took.push(started.elapsed());
        assert_eq!(image.expect("render").len(), 128 << 10);
    }
    took.sort_unstable();
    let count = |path, result| {
        rig.metrics
            .lookups((CacheName::Schedule, Tier::Memory, path, result))
    };
    assert_eq!(count(Path::Prewarm, Lookup::Miss), 8);
    assert_eq!(count(Path::Request, Lookup::Hit), 400);
    assert_eq!(count(Path::Request, Lookup::Miss), 0);
    assert!(
        took[396] <= Duration::from_millis(50),
        "p99 {:?}",
        took[396]
    );
}
