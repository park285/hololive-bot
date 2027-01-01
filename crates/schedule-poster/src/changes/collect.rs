use std::collections::{HashMap, HashSet};

use hololive_api_shared::scheduleposter::xtimeline::{Post as XPost, Quote};
use hololive_api_shared::scheduleposter::{
    ATTACHED_PHOTO_HEAD, Change, Image, MAX_POST_CHARS, Post, PostKind, PostStatus,
    PublishedSchedule, apply_changes, split_attached_photo,
};
use hololive_shared::failure::Failure;
use hololive_shared::failure::render;
use time::OffsetDateTime;

use super::super::config::Target;
use super::super::dates::{jst_clock, jst_midnight, posted_date};
use super::super::judge::JudgeError;
use super::super::metrics::{CollectionResult, TimelineTask};
use super::super::period::matches_week;
use super::super::prompt::{build_extract_prompt, name_table_members};
use super::super::review::{STAGE_DECISION, STAGE_PERIOD, can_read_period};
use super::super::rows::{ExtractFailure, Poster, log_usage};
use super::super::service::{POSTER_TEXT, Shared};
use super::super::source::{IMAGE_HOST, https_host, quoted};
use super::super::text::rune_count;
use super::super::vote::zone_key;
use super::super::zone::JST_KEY;
use super::items::{Judged, judge_items};
use super::matching::PosterReading;
use super::prompt::{
    PosterMatch, PosterWindow, build_poster_match_prompt, format_extracted_poster_rows, match_rows,
    poster_judge_body,
};
use super::streams::{GuestMention, linked_videos};
use super::{
    Case, ChangeError, ChangesLoop, Coverage, PAUSE_COLLECT, QUOTE_HEAD, Scope, Stopped, Work,
};

pub(super) const MAX_AUTHOR_NAME_RUNES: usize = 60;
const REASON_UNSUPPORTED_ZONE: &str = "unsupported_zone";

#[derive(Debug, Default)]
pub(super) struct Collected {
    pub posts: Vec<Post>,
    pub videos: HashMap<i64, Vec<String>>,
    pub mentions: HashMap<i64, Vec<GuestMention>>,
    pub author: String,
    seen: HashSet<i64>,
}

pub(super) fn clean_post_text(text: &str, limit: usize) -> String {
    text.chars()
        .map(|c| {
            if c != '\n' && c != '\r' && c.is_control() {
                ' '
            } else {
                c
            }
        })
        .take(limit)
        .collect()
}

pub(super) fn one_line(text: &str, limit: usize) -> String {
    let mut result = String::with_capacity(text.len().min(limit));
    let mut space = false;
    for ch in text.chars().take(limit) {
        if ch.is_control() || ch.is_whitespace() {
            space = !result.is_empty();
        } else {
            if space {
                result.push(' ');
                space = false;
            }
            result.push(ch);
        }
    }
    result
}

pub(super) fn display_name(name: &str) -> String {
    one_line(name, MAX_AUTHOR_NAME_RUNES)
}

pub(super) fn with_quote(body: &str, quote: &Quote) -> String {
    let header = format!(
        "{QUOTE_HEAD}{} at {} JST:\n",
        display_name(&quote.author.name),
        jst_clock(quote.posted_at.get())
    );
    let used = rune_count(body) + rune_count(&header);
    if used >= MAX_POST_CHARS {
        return body.to_owned();
    }
    format!(
        "{body}{header}{}",
        clean_post_text(&quote.text, MAX_POST_CHARS - used)
    )
}

pub(super) fn with_photo(body: &str, photo: &str) -> String {
    let line = format!(
        "{ATTACHED_PHOTO_HEAD}{}",
        clean_post_text(photo, MAX_POST_CHARS)
    );
    if rune_count(body) + rune_count(&line) > MAX_POST_CHARS {
        return body.to_owned();
    }
    format!("{body}{line}")
}

pub(super) fn split_post_photo(body: &str) -> (String, Option<String>) {
    let (text, photo) = split_attached_photo(body);
    if photo.is_empty() || https_host(&photo).as_deref() != Some(IMAGE_HOST) {
        return (body.to_owned(), None);
    }
    (text, Some(photo))
}

const fn new_post(id: i64, posted_at: OffsetDateTime, body: String) -> Post {
    Post {
        id,
        posted_at,
        body,
        status: PostStatus::Unjudged,
        kind: None,
        created_at: OffsetDateTime::UNIX_EPOCH,
        matched: None,
    }
}

impl Collected {
    pub(super) fn take(&mut self, timeline: &[XPost], schedule: &PublishedSchedule) {
        let week_start = jst_midnight(schedule.week.start());
        for item in timeline.iter().filter(|item| !item.reply) {
            let posted_at = item.posted_at.get();
            if posted_at <= schedule.posted_at || posted_at < week_start {
                continue;
            }
            let Some(id) = item
                .id
                .parse::<i64>()
                .ok()
                .filter(|id| *id > 0 && !self.seen.contains(id))
            else {
                continue;
            };
            let mut body = clean_post_text(&item.text, MAX_POST_CHARS);
            if body.trim().is_empty() {
                continue;
            }
            let mut texts = vec![item.text.as_str()];
            if let Some(quote) = quoted(item) {
                body = with_quote(&body, quote);
                texts.push(&quote.text);
            }
            if let Some(photo) = item.photos.first()
                && POSTER_TEXT.is_match(&item.text)
                && https_host(photo).as_deref() == Some(IMAGE_HOST)
            {
                body = with_photo(&body, photo);
            }
            self.seen.insert(id);
            self.posts.push(new_post(id, posted_at, body));
            self.videos.insert(id, linked_videos(&texts));
            if self.author.is_empty() {
                self.author = display_name(&item.author.name);
            }
        }
    }
}

impl Shared {
    async fn fetch_posts(
        &self,
        target: &Target,
        schedule: &PublishedSchedule,
        collected: &mut Collected,
    ) -> Result<Coverage, ChangeError> {
        let floor = schedule.posted_at.max(jst_midnight(schedule.week.start()));
        let timeline = self.timeline(TimelineTask::Changes, target, floor).await;
        collected.take(&timeline.posts, schedule);
        let coverage = match timeline.gap {
            None => Coverage::Complete,
            Some(gap) => {
                tracing::warn!(stage = PAUSE_COLLECT, channel_id = target.channel_id, error = %render(&gap), "Schedule poster collection incomplete");
                Coverage::Partial
            }
        };
        collected.mentions = self.attach_streams(target, schedule, collected).await?;
        Ok(coverage)
    }

    async fn persist_change_posts(
        &self,
        schedule: &PublishedSchedule,
        posts: &[Post],
    ) -> Result<i64, Stopped> {
        self.store
            .insert_posts(schedule.poster_id, posts)
            .await
            .map_err(|e| Stopped::store("store schedule poster posts", e))
    }

    async fn store_official_posts(
        &self,
        target: &Target,
        schedule: &PublishedSchedule,
    ) -> Result<i64, Stopped> {
        let posts = self
            .official_posts(target, schedule)
            .await
            .map_err(|error| Stopped { stage: None, error })?;
        self.persist_change_posts(schedule, &posts).await
    }

    pub(super) async fn store_posts(
        &self,
        state: &mut ChangesLoop,
        scope: Scope<'_>,
        schedule: &PublishedSchedule,
    ) -> Result<Coverage, Stopped> {
        let target = scope.target;
        let mut collected = Collected::default();
        let has_timeline = !target.x_user_id.is_empty();
        let fetched = if has_timeline {
            self.fetch_posts(target, schedule, &mut collected).await
        } else {
            Ok(Coverage::Complete)
        };
        let complete = matches!(fetched, Ok(Coverage::Complete));
        let result = CollectionResult::of(complete);
        collected
            .posts
            .extend(state.mentions_for(&target.channel_id));
        let stored = self
            .persist_change_posts(schedule, &collected.posts)
            .await?;
        if stored > 0 || (has_timeline && complete) {
            self.metrics
                .collection_stored_at(self.now().unix_timestamp());
        }
        if has_timeline {
            self.metrics.collection(result);
            remember_collection(state, target, schedule, collected, complete);
        }
        log_stored(target, schedule, stored);
        let official = self.store_official_posts(target, schedule).await;
        let coverage = fetched.map_err(|error| Stopped { stage: None, error })?;
        log_stored(target, schedule, official?);
        Ok(coverage)
    }
}

fn log_stored(target: &Target, schedule: &PublishedSchedule, stored: i64) {
    if stored > 0 {
        tracing::info!(
            channel_id = target.channel_id,
            poster_id = schedule.poster_id,
            inserted = stored,
            "Schedule poster posts collected"
        );
    }
}

fn remember_collection(
    state: &mut ChangesLoop,
    target: &Target,
    schedule: &PublishedSchedule,
    collected: Collected,
    complete: bool,
) {
    state.stage_mentions(&target.channel_id, collected.mentions);
    for change in &schedule.changes {
        state.promote_mentions(&target.channel_id, change.post_id);
    }
    if !complete {
        tracing::warn!(
            channel_id = target.channel_id,
            poster_id = schedule.poster_id,
            reason = CollectionResult::SourceError.into_str(),
            "Schedule poster posts collection incomplete"
        );
    }
}

fn poster_review_error(action: &'static str, error: JudgeError) -> ChangeError {
    match error {
        JudgeError::Unavailable(_) => ChangeError::ServiceFailed(Failure::wrap(action, error)),
        JudgeError::Unjudgeable(_) => ChangeError::fault(super::REASON_BAD_ANSWER, error),
        JudgeError::Other(_) => ChangeError::OutcomeUnknown(Failure::wrap(action, error)),
    }
}

impl Shared {
    pub(super) async fn judge_weekly_poster(
        &self,
        work: &Work<'_>,
        body: &str,
        photo: &str,
        prior: &[Change],
        held: &mut Option<PosterReading>,
    ) -> Result<Option<Vec<Change>>, ChangeError> {
        let (case, deadline) = (work.case, work.deadline);
        if self.judge.is_none() {
            return Ok(None);
        }
        let reading = match held {
            Some(reading) => reading,
            None => held.insert(self.read_change_poster(work, photo).await?),
        };
        let PosterReading::Block(block) = reading else {
            return Ok((case.post.kind == Some(PostKind::Weekly)).then(Vec::new));
        };
        if block.is_empty() {
            return Ok(Some(Vec::new()));
        }
        let schedule = case.schedule;
        let rows = match_rows(&apply_changes(&schedule.rows, prior));
        let prompt = build_poster_match_prompt(&PosterMatch {
            post: case.post,
            body,
            poster_block: block,
            week: schedule.week,
            rows: &rows,
        });
        let items = self
            .match_items(schedule.poster_id, &prompt, deadline)
            .await?;
        let mut judge_post = case.post.clone();
        judge_post.body = poster_judge_body(body, block);
        let judged = Judged {
            post: &judge_post,
            week: (schedule.week.start(), schedule.week.end()),
            rows: &schedule.rows,
            prior,
        };
        Ok(Some(judge_items(&judged, &items)))
    }

    async fn same_week_poster(
        &self,
        work: &Work<'_>,
        photo: &str,
    ) -> Result<Option<Image>, ChangeError> {
        let Some(judge) = &self.judge else {
            return Ok(None);
        };
        let (schedule, post) = (work.case.schedule, work.case.post);
        let original = tokio::time::timeout_at(work.deadline, self.sources.image(photo))
            .await
            .map_err(|e| {
                ChangeError::OutcomeUnknown(Failure::wrap("fetch weekly poster photo", e))
            })?
            .map_err(|e| {
                ChangeError::OutcomeUnknown(Failure::wrap("fetch weekly poster photo", e))
            })?;
        let posted = posted_date(post.posted_at);
        let (scores, spent) = judge.judge(&original, posted).await;
        log_usage(schedule.poster_id, STAGE_DECISION, &spent);
        let scores = scores.map_err(|e| poster_review_error("judge weekly poster photo", e))?;
        if !can_read_period(scores) {
            return Ok(None);
        }
        let (period, spent) = judge.read_period(&original).await;
        log_usage(schedule.poster_id, STAGE_PERIOD, &spent);
        let period = period.map_err(|e| poster_review_error("read weekly poster period", e))?;
        let (start, end) = (schedule.week.start(), schedule.week.end());
        Ok(matches_week(&period, posted, start, end).then_some(original))
    }

    async fn read_change_poster(
        &self,
        work: &Work<'_>,
        photo: &str,
    ) -> Result<PosterReading, ChangeError> {
        let Some(original) = self.same_week_poster(work, photo).await? else {
            return Ok(PosterReading::NotThisWeek);
        };
        let (case, members) = (work.case, work.members);
        let (schedule, post) = (case.schedule, case.post);
        let prompt = build_extract_prompt(schedule.week, &name_table_members(members));
        let poster = Poster {
            id: schedule.poster_id,
            image: &original,
            prompt: &prompt,
        };
        let extracted = match self.extract_poster_rows(&poster, work.deadline).await {
            Ok((rows, _)) => rows,
            Err(failure) if failure.unsupported_zone => return Ok(skip_weekly_diff(case)),
            Err(failure) => return Err(extract_change_error(failure)),
        };
        if extracted
            .iter()
            .any(|row| zone_key(row.tz.as_deref()) != JST_KEY)
        {
            return Ok(skip_weekly_diff(case));
        }
        let clock = jst_clock(post.posted_at);
        let window = PosterWindow {
            week: schedule.week,
            lower: posted_date(post.posted_at).max(schedule.week.start()),
            posted: &clock,
        };
        Ok(PosterReading::Block(format_extracted_poster_rows(
            &extracted, &window,
        )))
    }
}

fn extract_change_error(failure: ExtractFailure) -> ChangeError {
    let error = Failure::wrap("extract weekly poster rows", failure.error);
    if failure.service_failure {
        ChangeError::ServiceFailed(error)
    } else {
        ChangeError::OutcomeUnknown(error)
    }
}

fn skip_weekly_diff(case: &Case<'_>) -> PosterReading {
    tracing::info!(
        post_id = case.post.id,
        poster_id = case.schedule.poster_id,
        reason = REASON_UNSUPPORTED_ZONE,
        "Schedule poster weekly diff skipped"
    );
    PosterReading::Block(String::new())
}
