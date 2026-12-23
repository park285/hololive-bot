mod backoff;
mod dedup;
mod filter;
mod reverse;
#[cfg(test)]
mod tests;
mod title;

use std::ops::ControlFlow;
use std::sync::{MutexGuard, PoisonError};

use hololive_api_shared::scheduleposter::{
    CollectedPosterSnapshot, CollectedRawStream, CollectedSaveOutcome, CollectedSaveRequest,
    CollectedWeekState, ReviewStatus, Row, RowsStatus, Week, validate_rows,
};
use hololive_shared::failure::{Failure, render};
use hololive_store::member::{Member, Roster};
use time::macros::offset;
use time::{Date, OffsetDateTime, PrimitiveDateTime, Time};
use tokio::time::Instant;

pub use self::backoff::CollectedBackoff;
use super::check::{RowChecker, validate_extracted};
use super::dates::posted_date;
use super::extracted::{ExtractedRow, TranslatedRow};
use super::models::StageError;
use super::prompt::{
    TranslateInput, build_translate_prompt, earlier_renderings, name_table_members, poster_owner,
};
use super::rows::{
    REASON_TRANSLATION_FAILED, STAGE_COLLECTED_TRANSLATE, combine, translate_budget,
};
use super::service::Shared;

pub const ALLOWED_CHANNELS: [&str; 5] = [
    "UCy9mgxB8pn2C4aNK_MPthDQ",
    "UCSjQDxud2HkAO2DVD3lwxmw",
    "UCROQtXcp2loQEmvpe5rhJzQ",
    "UC8eitCE9Z6EwUCs-VUi1blg",
    "UC6eWCld0KwmyHFbAqK3V-Rw",
];

const MAX_ISOLATE_CALLS: usize = 12;

pub fn week_bounds(day: Date) -> Week {
    let from_monday = i64::from(day.weekday().number_days_from_monday());
    let start = day - time::Duration::days(from_monday);
    let end = start + time::Duration::days(6);
    Week::new(start, end).expect("monday through sunday spans 7 days")
}

pub fn jst_week_window(week: Week) -> (OffsetDateTime, OffsetDateTime) {
    let start = PrimitiveDateTime::new(week.start(), Time::MIDNIGHT).assume_offset(offset!(+9));
    let end_day = week.end() + time::Duration::days(1);
    let end = PrimitiveDateTime::new(end_day, Time::MIDNIGHT).assume_offset(offset!(+9));
    (start, end)
}

enum SyncFault {
    Store(Failure),
    Unavailable(Failure),
    Failed(Failure),
}

struct ActiveChannel<'a> {
    channel_id: &'a str,
    owner: &'a Member,
    state: CollectedWeekState,
}

impl ActiveChannel<'_> {
    fn rows_revision(&self) -> Option<i64> {
        self.state
            .poster
            .as_ref()
            .map(|poster| poster.rows_revision)
    }
}

struct SyncContext<'a> {
    week: Week,
    now: OffsetDateTime,
    roster: &'a Roster,
    named: &'a [&'a Member],
    guests: &'a [CollectedRawStream],
    memo: Option<String>,
}

enum ResolvedBatch {
    Ready {
        rows: Vec<Row>,
        translated: usize,
        reused: usize,
    },
    Skip,
    Pause,
}

struct RowPlan {
    resolved: Vec<Option<Row>>,
    pending: Vec<usize>,
}

impl RowPlan {
    fn fill(&mut self, entries: &[dedup::PreparedEntry], held: &[Row]) {
        reuse_rows(entries, held, &mut self.resolved);
        self.pending.retain(|&idx| self.resolved[idx].is_none());
    }
}

enum IsolateOutcome {
    Done(usize),
    Pause,
}

impl Shared {
    fn backoff(&self) -> MutexGuard<'_, CollectedBackoff> {
        self.collected_backoff
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) async fn sync_collected_schedules(&self) -> Result<(), Failure> {
        let roster = self
            .roster()
            .map_err(|e| Failure::wrap("load members for collected schedule", e))?;
        let now = self.now();
        let week = week_bounds(posted_date(now));
        self.backoff().prune_week(week.start());
        let window = jst_week_window(week);
        let mut errors = Vec::new();
        let active = self
            .active_collected_channels(&roster, week, &mut errors)
            .await;
        if active.is_empty() {
            return Failure::join(errors).map_or(Ok(()), Err);
        }
        let channel_ids: Vec<&str> = active.iter().map(|item| item.channel_id).collect();
        let mut batch = self
            .store
            .collected_streams_for_channels(&channel_ids, window)
            .await
            .map_err(|e| Failure::wrap("load collected schedule streams", e))?;
        let named = name_table_members(roster.members());
        let mut ctx = SyncContext {
            week,
            now,
            roster: &roster,
            named: &named,
            guests: &batch.guest_streams,
            memo: None,
        };
        for item in active {
            let raw = batch
                .member_streams
                .remove(item.channel_id)
                .unwrap_or_default();
            match self.sync_collected_channel(&mut ctx, &item, raw).await {
                Ok(ControlFlow::Continue(())) => {}
                Ok(ControlFlow::Break(())) => break,
                Err(error) => errors.push(error),
            }
        }
        Failure::join(errors).map_or(Ok(()), Err)
    }

    async fn active_collected_channels<'a>(
        &self,
        roster: &'a Roster,
        week: Week,
        errors: &mut Vec<Failure>,
    ) -> Vec<ActiveChannel<'a>> {
        let mut active = Vec::new();
        for channel_id in ALLOWED_CHANNELS {
            let Some(owner) = poster_owner(channel_id, roster.members()) else {
                continue;
            };
            match self.classify_channel(channel_id, owner, week).await {
                Ok(Some(channel)) => active.push(channel),
                Ok(None) => {}
                Err(error) => errors.push(error),
            }
        }
        active
    }

    async fn classify_channel<'a>(
        &self,
        channel_id: &'a str,
        owner: &'a Member,
        week: Week,
    ) -> Result<Option<ActiveChannel<'a>>, Failure> {
        let state = self
            .store
            .collected_week_state(channel_id, week)
            .await
            .map_err(|e| {
                Failure::wrap(format!("load collected schedule state for {channel_id}"), e)
            })?;
        if state.official_exists {
            self.expire_confirmed_collected(&state, channel_id).await?;
            return Ok(None);
        }
        if is_rejected(state.poster.as_ref()) {
            return Ok(None);
        }
        Ok(Some(ActiveChannel {
            channel_id,
            owner,
            state,
        }))
    }

    async fn expire_confirmed_collected(
        &self,
        state: &CollectedWeekState,
        channel_id: &str,
    ) -> Result<(), Failure> {
        self.backoff().clear_poster(state.poster_id);
        self.backoff().release(state.poster_id);
        if !is_confirmed(state.poster.as_ref()) {
            return Ok(());
        }
        let expired = self
            .store
            .expire_collected_poster(state.poster_id, channel_id)
            .await
            .map_err(|e| Failure::wrap(format!("expire collected schedule for {channel_id}"), e))?;
        if expired {
            tracing::info!(
                poster_id = state.poster_id,
                channel_id,
                "Expired collected schedule poster"
            );
        }
        Ok(())
    }

    async fn sync_collected_channel(
        &self,
        ctx: &mut SyncContext<'_>,
        item: &ActiveChannel<'_>,
        raw_streams: Vec<CollectedRawStream>,
    ) -> Result<ControlFlow<()>, Failure> {
        let others = self
            .store
            .other_published_schedules(item.channel_id, ctx.week)
            .await
            .map_err(|e| {
                Failure::wrap(
                    format!("load other published schedules for {}", item.channel_id),
                    e,
                )
            })?;
        let reverse_collabs =
            reverse::collect_reverse_collabs(item.channel_id, ctx.week, ctx.roster, &others);
        let build = dedup::BuildContext {
            target_channel: item.channel_id,
            now: ctx.now,
            roster: ctx.roster,
        };
        let entries =
            dedup::build_collected_entries(&build, raw_streams, ctx.guests, reverse_collabs);
        if entries.is_empty() {
            self.expire_confirmed_collected(&item.state, item.channel_id)
                .await?;
            return Ok(ControlFlow::Continue(()));
        }

        let (mut rows, translated, reused) = match self.resolve_entries(ctx, item, &entries).await?
        {
            ResolvedBatch::Ready {
                rows,
                translated,
                reused,
            } => (rows, translated, reused),
            ResolvedBatch::Skip => return Ok(ControlFlow::Continue(())),
            ResolvedBatch::Pause => return Ok(ControlFlow::Break(())),
        };
        self.save_collected_rows((ctx.week, item), &mut rows, (translated, reused))
            .await?;
        Ok(ControlFlow::Continue(()))
    }

    async fn save_collected_rows(
        &self,
        (week, item): (Week, &ActiveChannel<'_>),
        rows: &mut [Row],
        (translated, reused): (usize, usize),
    ) -> Result<(), Failure> {
        for (index, row) in rows.iter_mut().enumerate() {
            row.ordinal = i32::try_from(index + 1).unwrap_or(i32::MAX);
        }
        validate_rows(rows).map_err(|e| {
            Failure::wrap(
                format!("validate collected schedule rows for {}", item.channel_id),
                e,
            )
        })?;
        if is_unchanged(item.state.poster.as_ref(), rows) {
            return Ok(());
        }
        let request = CollectedSaveRequest {
            poster_id: item.state.poster_id,
            channel_id: item.channel_id,
            week,
            expected: item
                .state
                .poster
                .as_ref()
                .map(CollectedPosterSnapshot::expected),
            rows,
        };
        let outcome = self
            .store
            .save_collected_poster(&request)
            .await
            .map_err(|e| {
                Failure::wrap(
                    format!("save collected schedule poster for {}", item.channel_id),
                    e,
                )
            })?;
        if outcome != CollectedSaveOutcome::Stale {
            self.backoff().release(item.state.poster_id);
        }
        log_sync(
            item.state.poster_id,
            item.channel_id,
            (rows.len(), translated, reused),
            outcome,
        );
        Ok(())
    }

    async fn resolve_entries(
        &self,
        ctx: &mut SyncContext<'_>,
        item: &ActiveChannel<'_>,
        entries: &[dedup::PreparedEntry],
    ) -> Result<ResolvedBatch, Failure> {
        let existing_rows = item
            .state
            .poster
            .as_ref()
            .map_or(&[][..], |poster| poster.rows.as_slice());
        let force_retranslate = item.state.poster.as_ref().is_some_and(|poster| {
            poster.review_status == ReviewStatus::Confirmed
                && poster.rows_status == RowsStatus::Pending
        });
        let mut plan = plan_rows(entries, existing_rows, force_retranslate);
        plan.fill(
            entries,
            self.backoff()
                .held(item.state.poster_id, item.rows_revision()),
        );
        if force_retranslate {
            self.backoff().clear_poster(item.state.poster_id);
            return self.resolve_forced(ctx, item, (entries, plan)).await;
        }
        self.resolve_incremental(ctx, item, (entries, plan)).await
    }

    async fn resolve_forced(
        &self,
        ctx: &mut SyncContext<'_>,
        item: &ActiveChannel<'_>,
        (entries, mut plan): (&[dedup::PreparedEntry], RowPlan),
    ) -> Result<ResolvedBatch, Failure> {
        let translated_count = plan.pending.len();
        let reused_count = entries.len().saturating_sub(translated_count);
        if !plan.pending.is_empty() {
            match self
                .translate_pending_collected(ctx, item, (entries, &plan.pending))
                .await
            {
                Ok(translated) => merge_translated(&mut plan.resolved, plan.pending, translated),
                Err(SyncFault::Unavailable(error)) => {
                    log_paused(item, &error);
                    return Ok(ResolvedBatch::Pause);
                }
                Err(SyncFault::Failed(error)) => {
                    self.record_forced_failure(item, &error).await?;
                    return Ok(ResolvedBatch::Skip);
                }
                Err(SyncFault::Store(error)) => return Err(error),
            }
        }
        Ok(ResolvedBatch::Ready {
            rows: plan.resolved.into_iter().flatten().collect(),
            translated: translated_count,
            reused: reused_count,
        })
    }

    async fn resolve_incremental(
        &self,
        ctx: &mut SyncContext<'_>,
        item: &ActiveChannel<'_>,
        (entries, mut plan): (&[dedup::PreparedEntry], RowPlan),
    ) -> Result<ResolvedBatch, Failure> {
        let reused = plan.resolved.iter().filter(|slot| slot.is_some()).count();
        let runnable =
            self.filter_runnable(item.state.poster_id, (entries, &plan.pending), ctx.now);
        let mut translated_count = 0;
        if !runnable.is_empty() {
            match self
                .translate_pending_collected(ctx, item, (entries, &runnable))
                .await
            {
                Ok(translated) => {
                    self.clear_rows_backoff(item.state.poster_id, entries, &runnable);
                    translated_count = translated.len();
                    merge_translated(&mut plan.resolved, runnable, translated);
                }
                Err(SyncFault::Unavailable(error)) => {
                    log_paused(item, &error);
                    return Ok(ResolvedBatch::Pause);
                }
                Err(SyncFault::Failed(error)) => {
                    log_failed(item, &error);
                    match self
                        .isolate_failed_rows((ctx, item), (entries, &runnable), &mut plan.resolved)
                        .await?
                    {
                        IsolateOutcome::Done(count) => translated_count = count,
                        IsolateOutcome::Pause => return Ok(ResolvedBatch::Pause),
                    }
                }
                Err(SyncFault::Store(error)) => return Err(error),
            }
        }
        let rows: Vec<Row> = plan.resolved.into_iter().flatten().collect();
        if rows.is_empty() {
            return Ok(ResolvedBatch::Skip);
        }
        Ok(ResolvedBatch::Ready {
            rows,
            translated: translated_count,
            reused,
        })
    }

    async fn isolate_failed_rows(
        &self,
        (ctx, item): (&mut SyncContext<'_>, &ActiveChannel<'_>),
        (entries, runnable): (&[dedup::PreparedEntry], &[usize]),
        resolved: &mut [Option<Row>],
    ) -> Result<IsolateOutcome, Failure> {
        let poster_id = item.state.poster_id;
        if runnable.len() <= 1 {
            self.record_rows_backoff(poster_id, (entries, runnable), ctx.now);
            return Ok(IsolateOutcome::Done(0));
        }
        let mut groups = Vec::new();
        push_halves(&mut groups, runnable);
        let (mut calls, mut succeeded) = (0, 0);
        while let Some(group) = groups.pop() {
            if calls == MAX_ISOLATE_CALLS {
                self.record_rows_backoff(poster_id, (entries, group), ctx.now);
                continue;
            }
            calls += 1;
            match self
                .translate_pending_collected(ctx, item, (entries, group))
                .await
            {
                Ok(translated) => {
                    self.clear_rows_backoff(poster_id, entries, group);
                    succeeded += translated.len();
                    merge_translated(resolved, group.to_vec(), translated);
                }
                Err(SyncFault::Unavailable(error)) => {
                    log_paused(item, &error);
                    return Ok(IsolateOutcome::Pause);
                }
                Err(SyncFault::Failed(error)) if group.len() == 1 => {
                    log_failed(item, &error);
                    self.record_rows_backoff(poster_id, (entries, group), ctx.now);
                }
                Err(SyncFault::Failed(_)) => push_halves(&mut groups, group),
                Err(SyncFault::Store(error)) => return Err(error),
            }
        }
        Ok(IsolateOutcome::Done(succeeded))
    }

    fn filter_runnable(
        &self,
        poster_id: i64,
        (entries, pending): (&[dedup::PreparedEntry], &[usize]),
        now: OffsetDateTime,
    ) -> Vec<usize> {
        let backoff = self.backoff();
        pending
            .iter()
            .copied()
            .filter(|&idx| !backoff.is_cooling(poster_id, &entries[idx].row, now))
            .collect()
    }

    fn clear_rows_backoff(
        &self,
        poster_id: i64,
        entries: &[dedup::PreparedEntry],
        indices: &[usize],
    ) {
        let mut backoff = self.backoff();
        for &idx in indices {
            backoff.clear_row(poster_id, &entries[idx].row);
        }
    }

    fn record_rows_backoff(
        &self,
        poster_id: i64,
        (entries, indices): (&[dedup::PreparedEntry], &[usize]),
        now: OffsetDateTime,
    ) {
        let mut backoff = self.backoff();
        for &idx in indices {
            backoff.record_failure(poster_id, &entries[idx].row, now);
        }
    }

    async fn record_forced_failure(
        &self,
        item: &ActiveChannel<'_>,
        error: &Failure,
    ) -> Result<(), Failure> {
        log_failed(item, error);
        if let Some(poster) = &item.state.poster {
            self.store
                .record_collected_rows_failure(
                    item.state.poster_id,
                    poster.rows_revision,
                    REASON_TRANSLATION_FAILED,
                )
                .await
                .map_err(|e| {
                    Failure::wrap(
                        format!("record collected rows failure for {}", item.channel_id),
                        e,
                    )
                })?;
        }
        Ok(())
    }

    async fn cached_memo<'a>(&self, cache: &'a mut Option<String>) -> Result<&'a str, SyncFault> {
        if cache.is_none() {
            let loaded = self.store.translation_memo().await.map_err(|e| {
                SyncFault::Store(Failure::wrap("load schedule poster translation memo", e))
            })?;
            *cache = Some(loaded.body);
        }
        Ok(cache.as_deref().unwrap_or_default())
    }

    async fn translate_pending_collected(
        &self,
        ctx: &mut SyncContext<'_>,
        item: &ActiveChannel<'_>,
        (entries, pending): (&[dedup::PreparedEntry], &[usize]),
    ) -> Result<Vec<Row>, SyncFault> {
        let extracted: Vec<ExtractedRow> = pending
            .iter()
            .map(|&idx| to_extracted(&entries[idx].row))
            .collect();
        let base = validate_extracted(&extracted).map_err(|e| {
            SyncFault::Failed(Failure::wrap("validate collected extracted rows", e))
        })?;
        let terms = self
            .store
            .week_terms_for(item.state.poster_id, ctx.week)
            .await
            .map_err(|e| SyncFault::Store(Failure::wrap("load schedule poster week terms", e)))?;
        let memo = self.cached_memo(&mut ctx.memo).await?;
        let renderings = earlier_renderings(&terms);
        let prompt = build_translate_prompt(&TranslateInput {
            rows: &extracted,
            zone: "JST",
            owner: item.owner,
            named: ctx.named,
            glossary: &self.config.translation.glossary,
            renderings: &renderings,
            memo,
        });
        let checker = RowChecker::new(item.owner, ctx.named);
        let deadline = Instant::now() + translate_budget(&self.config.translation.rows);
        let accept = |translated: Vec<TranslatedRow>| -> Result<Vec<Row>, StageError> {
            Ok(combine(
                (&base, &extracted),
                &translated,
                ctx.week,
                &checker,
            )?)
        };
        let rows = self
            .translate_attempts(
                (item.state.poster_id, STAGE_COLLECTED_TRANSLATE, &prompt),
                deadline,
                accept,
            )
            .await
            .map_err(classify_translate_fault)?;
        self.backoff()
            .hold(item.state.poster_id, item.rows_revision(), &rows);
        Ok(rows)
    }
}

fn log_paused(item: &ActiveChannel<'_>, error: &Failure) {
    tracing::warn!(
        poster_id = item.state.poster_id,
        channel_id = item.channel_id,
        error = %render(error),
        "Collected schedule translation paused"
    );
}

fn log_failed(item: &ActiveChannel<'_>, error: &Failure) {
    tracing::warn!(
        poster_id = item.state.poster_id,
        channel_id = item.channel_id,
        error = %render(error),
        "Collected schedule translation failed"
    );
}

fn classify_translate_fault(error: StageError) -> SyncFault {
    let unavailable = error.service_failure() && !error.rejected();
    let wrapped = Failure::wrap("translate collected schedule rows", error);
    if unavailable {
        SyncFault::Unavailable(wrapped)
    } else {
        SyncFault::Failed(wrapped)
    }
}

fn push_halves<'a>(groups: &mut Vec<&'a [usize]>, group: &'a [usize]) {
    let (left, right) = group.split_at(group.len() / 2);
    groups.push(right);
    groups.push(left);
}

fn merge_translated(resolved: &mut [Option<Row>], pending: Vec<usize>, translated: Vec<Row>) {
    for (idx, row) in pending.into_iter().zip(translated) {
        resolved[idx] = Some(row);
    }
}

fn is_confirmed(poster: Option<&CollectedPosterSnapshot>) -> bool {
    poster.is_some_and(|snapshot| snapshot.review_status == ReviewStatus::Confirmed)
}

fn is_rejected(poster: Option<&CollectedPosterSnapshot>) -> bool {
    poster.is_some_and(|snapshot| snapshot.review_status == ReviewStatus::Rejected)
}

fn is_unchanged(poster: Option<&CollectedPosterSnapshot>, rows: &[Row]) -> bool {
    poster.is_some_and(|snapshot| {
        snapshot.review_status == ReviewStatus::Confirmed
            && matches!(
                snapshot.rows_status,
                RowsStatus::Succeeded | RowsStatus::Failed
            )
            && snapshot.rows_extracted_at.is_some()
            && snapshot.rows == rows
    })
}

fn to_extracted(row: &Row) -> ExtractedRow {
    ExtractedRow {
        date: row.day.to_string(),
        start: (!row.start.is_empty()).then(|| row.start.clone()),
        end: (!row.end.is_empty()).then(|| row.end.clone()),
        tz: (!row.tz.is_empty()).then(|| row.tz.clone()),
        status: row.status.as_str().to_owned(),
        text: row.source_text.clone(),
        badges: row.badges.clone(),
        updates: Vec::new(),
        disagreements: Vec::new(),
    }
}

fn apply_reused(entry_row: &Row, stored: &Row, keep_edited: bool) -> Row {
    let mut row = entry_row.clone();
    row.title_ko.clone_from(&stored.title_ko);
    row.with_ko.clone_from(&stored.with_ko);
    row.place_ko.clone_from(&stored.place_ko);
    row.tags_ko.clone_from(&stored.tags_ko);
    row.note_ko.clone_from(&stored.note_ko);
    row.terms.clone_from(&stored.terms);
    row.doubt_ko.clone_from(&stored.doubt_ko);
    row.warnings.clone_from(&stored.warnings);
    row.edited_at = if keep_edited { stored.edited_at } else { None };
    row
}

fn matches_content(left: &Row, right: &Row) -> bool {
    left.source_text == right.source_text && left.badges == right.badges
}

fn matches_slot(left: &Row, right: &Row) -> bool {
    left.day == right.day && left.start == right.start && matches_content(left, right)
}

struct ReuseSlots<'a> {
    resolved: &'a mut [Option<Row>],
    used: &'a mut [bool],
}

fn reuse_unique(
    (entries, existing): (&[dedup::PreparedEntry], &[Row]),
    slots: &mut ReuseSlots<'_>,
    matches: fn(&Row, &Row) -> bool,
) {
    for (idx, entry) in entries.iter().enumerate() {
        if slots.resolved[idx].is_some() {
            continue;
        }
        let found = existing.iter().enumerate().find(|(pos, stored)| {
            !slots.used[*pos]
                && (!entry.upgraded || stored.edited_at.is_some())
                && matches(&entry.row, stored)
        });
        if let Some((pos, stored)) = found {
            slots.used[pos] = true;
            slots.resolved[idx] = Some(apply_reused(&entry.row, stored, true));
        }
    }
}

fn reuse_shared_content(
    entries: &[dedup::PreparedEntry],
    existing: &[Row],
    resolved: &mut [Option<Row>],
) {
    for (idx, entry) in entries.iter().enumerate() {
        if resolved[idx].is_some() || entry.upgraded {
            continue;
        }
        if let Some(stored) = existing
            .iter()
            .find(|stored| stored.edited_at.is_none() && matches_content(&entry.row, stored))
        {
            resolved[idx] = Some(apply_reused(&entry.row, stored, false));
        }
    }
}

fn reuse_rows(entries: &[dedup::PreparedEntry], stored: &[Row], resolved: &mut [Option<Row>]) {
    let mut used = vec![false; stored.len()];
    let mut slots = ReuseSlots {
        resolved,
        used: &mut used,
    };
    reuse_unique((entries, stored), &mut slots, matches_slot);
    reuse_unique((entries, stored), &mut slots, matches_content);
    reuse_shared_content(entries, stored, slots.resolved);
}

fn plan_rows(
    entries: &[dedup::PreparedEntry],
    existing: &[Row],
    force_retranslate: bool,
) -> RowPlan {
    let mut resolved: Vec<Option<Row>> = vec![None; entries.len()];
    if !force_retranslate {
        reuse_rows(entries, existing, &mut resolved);
    }
    for (idx, entry) in entries.iter().enumerate() {
        if resolved[idx].is_none() && entry.upgraded {
            resolved[idx] = Some(entry.row.clone());
        }
    }
    let pending = resolved
        .iter()
        .enumerate()
        .filter_map(|(idx, slot)| slot.is_none().then_some(idx))
        .collect();
    RowPlan { resolved, pending }
}

fn log_sync(
    poster_id: i64,
    channel_id: &str,
    (rows, translated, reused): (usize, usize, usize),
    outcome: CollectedSaveOutcome,
) {
    let outcome = match outcome {
        CollectedSaveOutcome::Saved => "saved",
        CollectedSaveOutcome::SupersededByOfficial => "superseded_by_official",
        CollectedSaveOutcome::Stale => "stale",
    };
    tracing::info!(
        poster_id,
        channel_id,
        rows,
        translated,
        reused,
        outcome,
        "Collected schedule poster synced"
    );
}
