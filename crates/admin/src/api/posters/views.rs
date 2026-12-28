use hololive_api_shared::scheduleposter::{
    self, Change, Poster, PosterPost, PosterSchedule, Slot, Step,
};
use serde::Serialize;
use time::macros::format_description;
use time::{Date, Duration, OffsetDateTime, UtcOffset};

pub(super) fn timestamp(at: OffsetDateTime) -> String {
    let format = format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]Z");
    at.to_offset(UtcOffset::UTC)
        .format(&format)
        .unwrap_or_default()
}

pub(super) fn day(date: Date) -> String {
    let format = format_description!("[year]-[month]-[day]");
    date.format(&format).unwrap_or_default()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PosterView<'a> {
    id: String,
    channel_id: &'a str,
    post_url: &'a str,
    image_url: &'a str,
    posted_at: String,
    text_excerpt: &'a str,
    review_status: &'a str,
    week_start: Option<String>,
    week_end: Option<String>,
    reviewed_at: Option<String>,
    reviewed_by: &'a str,
    review_request_reason: &'a str,
    revision: String,
    created_at: String,
    updated_at: String,
    rows_status: &'a str,
    rows_error: &'a str,
    rows_extracted_at: Option<String>,
    rows_count: i64,
}

impl<'a> From<&'a Poster> for PosterView<'a> {
    fn from(poster: &'a Poster) -> Self {
        let candidate = &poster.candidate;
        Self {
            id: candidate.id.to_string(),
            channel_id: &candidate.channel_id,
            post_url: &candidate.post_url,
            image_url: &candidate.image_url,
            posted_at: timestamp(candidate.posted_at),
            text_excerpt: &candidate.text_excerpt,
            review_status: poster.review_status.into_str(),
            week_start: poster.week.map(|week| day(week.start())),
            week_end: poster.week.map(|week| day(week.end())),
            reviewed_at: poster.reviewed_at.map(timestamp),
            reviewed_by: poster.reviewed_by.map_or("", |by| by.into_str()),
            review_request_reason: poster
                .review_request_reason
                .map_or("", |reason| reason.into_str()),
            revision: poster.revision.to_string(),
            created_at: timestamp(poster.created_at),
            updated_at: timestamp(poster.updated_at),
            rows_status: poster.rows_status.into_str(),
            rows_error: &poster.rows_error,
            rows_extracted_at: poster.rows_extracted_at.map(timestamp),
            rows_count: poster.rows_count,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChangeView<'a> {
    item: i32,
    kind: &'a str,
    reason: &'a str,
    slot: Option<i32>,
    day: Option<String>,
    start: Option<&'a str>,
    status: &'a str,
    text: &'a str,
    title_ko: &'a str,
}

impl<'a> From<&'a Change> for ChangeView<'a> {
    fn from(change: &'a Change) -> Self {
        Self {
            item: change.item,
            kind: change.kind.into_str(),
            reason: &change.reason,
            slot: (change.slot > 0).then_some(change.slot),
            day: change.day.map(day),
            start: change.start.as_deref(),
            status: change.status.map_or("", |status| status.into_str()),
            text: &change.text,
            title_ko: &change.title_ko,
        }
    }
}

#[derive(Serialize)]
pub(super) struct PostView<'a> {
    id: String,
    #[serde(rename = "postUrl")]
    post_url: String,
    #[serde(rename = "postedAt")]
    posted_at: String,
    #[serde(rename = "textExcerpt")]
    text_excerpt: &'a str,
    status: &'a str,
    reason: &'a str,
    current: bool,
    revocable: bool,
    restorable: bool,
    changes: Vec<ChangeView<'a>>,
}

impl<'a> From<&'a PosterPost> for PostView<'a> {
    fn from(post: &'a PosterPost) -> Self {
        Self {
            id: post.id.to_string(),
            post_url: scheduleposter::post_url(post.id, &post.text_excerpt),
            posted_at: timestamp(post.posted_at),
            text_excerpt: &post.text_excerpt,
            status: post.status.into_str(),
            reason: &post.reason,
            current: post.current,
            revocable: post.revocable,
            restorable: post.restorable,
            changes: post.changes.iter().map(ChangeView::from).collect(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StepView<'a> {
    post_id: String,
    item: i32,
    kind: &'a str,
}

impl<'a> From<&'a Step> for StepView<'a> {
    fn from(step: &'a Step) -> Self {
        Self {
            post_id: step.change.post_id.to_string(),
            item: step.change.item,
            kind: step.change.kind.into_str(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SlotView<'a> {
    number: i32,
    ordinal: Option<i32>,
    added_post_id: Option<String>,
    added_item: Option<i32>,
    edited_at: Option<String>,
    day: String,
    start: &'a str,
    end: &'a str,
    status: &'a str,
    source_zone: &'a str,
    source_text: &'a str,
    badges: &'a [String],
    title_ko: &'a str,
    with_ko: &'a [String],
    place_ko: &'a str,
    tags_ko: &'a [String],
    note_ko: &'a str,
    doubt_ko: &'a str,
    warnings: &'a [String],
    time_changed: bool,
    orig_day: Option<String>,
    orig_start: Option<&'a str>,
    moved_to: Option<String>,
    steps: Vec<StepView<'a>>,
}

impl<'a> From<&'a Slot> for SlotView<'a> {
    fn from(slot: &'a Slot) -> Self {
        let row = &slot.row;
        let original = slot.added_post_id == 0;
        Self {
            number: slot.number,
            ordinal: original.then_some(row.ordinal),
            added_post_id: (!original).then(|| slot.added_post_id.to_string()),
            added_item: (!original).then_some(slot.added_item),
            edited_at: row.edited_at.map(timestamp),
            day: day(row.day),
            start: &row.start,
            end: &row.end,
            status: row.status.into_str(),
            source_zone: &row.source_zone,
            source_text: &row.source_text,
            badges: &row.badges,
            title_ko: &row.title_ko,
            with_ko: &row.with_ko,
            place_ko: &row.place_ko,
            tags_ko: &row.tags_ko,
            note_ko: &row.note_ko,
            doubt_ko: &row.doubt_ko,
            warnings: &row.warnings,
            time_changed: slot.time_changed,
            orig_day: original.then(|| slot.orig_day.map_or_else(|| ZERO_DAY.to_owned(), day)),
            orig_start: original.then_some(slot.orig_start.as_str()),
            moved_to: slot.moved_to.map(day),
            steps: slot.steps.iter().map(StepView::from).collect(),
        }
    }
}

const ZERO_DAY: &str = "0001-01-01";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RowsView<'a> {
    id: String,
    today: String,
    rows_extracted_at: Option<String>,
    rows_day_shift: i32,
    publish_start: Option<String>,
    publish_end: Option<String>,
    published_today: bool,
    today_poster_id: Option<String>,
    updated_at: Option<String>,
    slots: Vec<SlotView<'a>>,
}

impl<'a> RowsView<'a> {
    pub(super) fn new(schedule: &PosterSchedule, slots: &'a [Slot], today: Date) -> Self {
        let shift = Duration::days(i64::from(schedule.rows_day_shift));
        let publish = schedule.week.filter(|_| schedule.confirmed);
        Self {
            id: schedule.poster_id.to_string(),
            today: day(today),
            rows_extracted_at: schedule.extracted_at.map(timestamp),
            rows_day_shift: schedule.rows_day_shift,
            publish_start: publish.map(|week| day(week.start() + shift)),
            publish_end: publish.map(|week| day(week.end() + shift)),
            published_today: schedule.today_poster_id == Some(schedule.poster_id),
            today_poster_id: schedule
                .today_poster_id
                .filter(|id| *id != 0)
                .map(|id| id.to_string()),
            updated_at: schedule.updated_at().map(timestamp),
            slots: slots.iter().map(SlotView::from).collect(),
        }
    }
}
