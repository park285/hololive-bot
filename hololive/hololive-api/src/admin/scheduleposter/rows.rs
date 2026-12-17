use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use hololive_shared::failure::{Failure, render};
use hololive_shared::member::{Member, Roster};
use tokio::time::Instant;

use super::check::{
    CheckError, RowChecker, cap_warnings, extract_warnings, validate_extracted,
    validate_translated, verified_terms,
};
use super::config::RowsConfig;
use super::dates::posted_date;
use super::extracted::{ExtractedRow, TranslatedRow};
use super::metrics::RowsResult;
use super::models::StageError;
use super::prompt::{
    TranslateInput, build_extract_prompt, build_translate_prompt, earlier_renderings,
    name_table_members, poster_owner, poster_zone,
};
use super::retry::{self, Hooks};
use super::service::{ImageError, Shared};
use super::vote::{EXTRACT_QUORUM, EXTRACT_RUNS, vote_extracted};
use super::zone::{rows_day_shift, to_jst_rows};
use crate::scheduleposter::{Image, PendingRows, Row, Term, Week, validate_rows};

#[cfg(test)]
mod tests;

const STAGE_EXTRACT: &str = "rows_extract";
const STAGE_TRANSLATE: &str = "rows_translate";
pub(super) const STAGE_COLLECTED_TRANSLATE: &str = "collected_translate";
const STAGE_BACKOFF: Duration = Duration::from_secs(150);
pub(super) const TRANSLATE_BATCH: i64 = 5;
const REASON_EXTRACTION_FAILED: &str = "extraction_failed";
const REASON_NO_ROWS: &str = "no_rows";
const REASON_UNSUPPORTED_ZONE: &str = "unsupported_zone";
pub(super) const REASON_SOURCE_UNAVAILABLE: &str = "source_unavailable";
pub(super) const REASON_TRANSLATION_FAILED: &str = "translation_failed";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Outcome {
    Rows { rows: Vec<Row>, day_shift: i32 },
    Failed(&'static str),
}

pub(super) struct RowsLoop {
    budget: Duration,
    translate_budget: Duration,
    done: HashMap<(i64, i64), Outcome>,
}

pub(super) fn translate_budget(config: &RowsConfig) -> Duration {
    config.translate.timeout() * 2 + STAGE_BACKOFF
}

impl RowsLoop {
    pub(super) fn new(config: &RowsConfig) -> Self {
        let extract = config.extract.timeout() * 2 + STAGE_BACKOFF;
        let translate = translate_budget(config);
        Self {
            budget: extract + translate,
            translate_budget: translate,
            done: HashMap::new(),
        }
    }
}

const fn key(item: &PendingRows) -> (i64, i64) {
    (item.id, item.rows_revision)
}

enum Fault {
    Store(Failure),
    Unavailable(Failure),
    Failed(&'static str, Failure),
}

pub(super) struct ExtractFailure {
    pub unsupported_zone: bool,
    pub service_failure: bool,
    pub rejected: bool,
    pub error: Failure,
}

impl ExtractFailure {
    const fn checked(unsupported_zone: bool, error: Failure) -> Self {
        Self {
            unsupported_zone,
            service_failure: false,
            rejected: false,
            error,
        }
    }
}

fn api_codes<'a>(errors: impl Iterator<Item = &'a StageError>) -> impl Iterator<Item = i64> {
    errors.filter_map(|error| {
        error
            .vertex()
            .and_then(super::vertex::VertexError::api_code)
    })
}

fn service_failure<'a>(errors: impl Iterator<Item = &'a StageError> + Clone) -> bool {
    let mut codes = api_codes(errors.clone()).peekable();
    if codes.peek().is_none() {
        return errors.into_iter().any(StageError::unreachable);
    }
    codes.any(|code| super::models::CHANGE_SERVICE_CODES.contains(&code))
}

fn any_rejected<'a>(errors: impl Iterator<Item = &'a StageError>) -> bool {
    api_codes(errors).any(|code| code == super::models::REQUEST_REJECTED_CODE)
}

impl Shared {
    pub(super) async fn extract_pending_rows(&self, state: &mut RowsLoop) -> Result<(), Failure> {
        let pending = self
            .store
            .pending_rows(posted_date(self.now()), TRANSLATE_BATCH)
            .await
            .map_err(|e| Failure::wrap("load pending schedule poster rows", e))?;
        state
            .done
            .retain(|done, _| pending.iter().any(|item| key(item) == *done));
        let roster = if pending
            .iter()
            .any(|item| !state.done.contains_key(&key(item)))
        {
            Some(
                self.roster()
                    .map_err(|e| Failure::wrap("load members for schedule poster rows", e))?,
            )
        } else {
            None
        };
        let mut errors = Vec::new();
        for item in pending {
            match self
                .settle_rows(state, &item, roster.as_ref().map(Arc::clone))
                .await
            {
                Ok(ControlFlow::Continue(())) => {}
                Ok(ControlFlow::Break(())) => break,
                Err(error) => errors.push(error),
            }
        }
        Failure::join(errors).map_or(Ok(()), Err)
    }

    async fn settle_rows(
        &self,
        state: &mut RowsLoop,
        item: &PendingRows,
        roster: Option<Arc<Roster>>,
    ) -> Result<ControlFlow<()>, Failure> {
        let outcome = if let Some(outcome) = state.done.get(&key(item)).cloned() {
            outcome
        } else {
            let Some(outcome) = self.fresh_outcome(state, item, roster).await? else {
                return Ok(ControlFlow::Break(()));
            };
            state.done.insert(key(item), outcome.clone());
            outcome
        };
        self.record_rows(item, &outcome).await?;
        state.done.remove(&key(item));
        Ok(ControlFlow::Continue(()))
    }

    async fn fresh_outcome(
        &self,
        state: &RowsLoop,
        item: &PendingRows,
        roster: Option<Arc<Roster>>,
    ) -> Result<Option<Outcome>, Failure> {
        let deadline = Instant::now() + state.budget;
        match self
            .extract_one(item, roster, (deadline, state.translate_budget))
            .await
        {
            Ok(outcome) => Ok(Some(outcome)),
            Err(Fault::Store(error)) => {
                self.metrics.rows(RowsResult::StoreError);
                Err(error)
            }
            Err(Fault::Unavailable(error)) => {
                self.metrics.rows(RowsResult::Paused);
                tracing::warn!(poster_id = item.id, error = %render(&error), "Schedule poster rows paused");
                Ok(None)
            }
            Err(Fault::Failed(reason, error)) => {
                tracing::warn!(poster_id = item.id, reason, error = %render(&error), "Schedule poster rows failed");
                Ok(Some(Outcome::Failed(reason)))
            }
        }
    }

    async fn record_rows(&self, item: &PendingRows, outcome: &Outcome) -> Result<(), Failure> {
        let recorded = match outcome {
            Outcome::Failed(reason) => self.store.record_rows_failure(item, reason).await,
            Outcome::Rows { rows, day_shift } => {
                self.store.record_rows(item, rows, *day_shift).await
            }
        };
        let recorded = recorded.map_err(|e| {
            self.metrics.rows(RowsResult::StoreError);
            Failure::wrap(
                format!("record schedule poster rows: poster {}", item.id),
                e,
            )
        })?;
        self.metrics.rows(match (recorded, outcome) {
            (false, _) => RowsResult::Stale,
            (true, Outcome::Failed(_)) => RowsResult::Failed,
            (true, Outcome::Rows { .. }) => RowsResult::Succeeded,
        });
        if let Outcome::Rows { rows, .. } = outcome {
            log_rows(item.id, recorded, rows);
        }
        Ok(())
    }

    async fn rows_image(&self, item: &PendingRows) -> Result<Image, Fault> {
        self.poster_image(item.id, &item.image_url, &item.image_sha256)
            .await
            .map_err(|e| match e {
                ImageError::Unavailable(_) | ImageError::Changed => {
                    Fault::Failed(REASON_SOURCE_UNAVAILABLE, Failure::wrap("poster image", e))
                }
                ImageError::Store(_) => Fault::Store(Failure::wrap("poster image", e)),
            })
    }

    async fn load_rows_inputs(
        &self,
        item: &PendingRows,
    ) -> Result<(Image, Vec<Term>, crate::scheduleposter::Memo), Fault> {
        let image = self.rows_image(item).await?;
        let terms = self
            .store
            .week_terms(item)
            .await
            .map_err(|e| Fault::Store(Failure::wrap("load schedule poster week terms", e)))?;
        let memo =
            self.store.translation_memo().await.map_err(|e| {
                Fault::Store(Failure::wrap("load schedule poster translation memo", e))
            })?;
        Ok((image, terms, memo))
    }

    async fn extract_one(
        &self,
        item: &PendingRows,
        roster: Option<Arc<Roster>>,
        (deadline, translate_budget): (Instant, Duration),
    ) -> Result<Outcome, Fault> {
        let (image, terms, memo) = self.load_rows_inputs(item).await?;
        let members: &[Member] = roster.as_deref().map_or(&[], Roster::members);
        let owner = poster_owner(&item.channel_id, members).ok_or_else(|| {
            Fault::Failed(
                REASON_TRANSLATION_FAILED,
                Failure::new("poster owner is not in members"),
            )
        })?;
        let named = name_table_members(members);
        let prompt = build_extract_prompt(item.week, &named);
        let poster = Poster {
            id: item.id,
            image: &image,
            prompt: &prompt,
        };
        let extract_deadline = deadline.checked_sub(translate_budget).unwrap_or(deadline);
        let (extracted, base) = self
            .extract_poster_rows(&poster, extract_deadline)
            .await
            .map_err(extract_fault)?;
        if extracted.is_empty() {
            return Err(Fault::Failed(
                REASON_NO_ROWS,
                Failure::new("poster has no schedule rows"),
            ));
        }
        let input = RowsInput {
            extracted: &extracted,
            base: &base,
            owner,
            named: &named,
            terms: &terms,
            memo: &memo.body,
        };
        let rows = self.translate_rows(item, &input, deadline).await?;
        convert_rows(item, &rows)
    }

    pub(super) async fn extract_poster_rows(
        &self,
        poster: &Poster<'_>,
        deadline: Instant,
    ) -> Result<(Vec<ExtractedRow>, Vec<Row>), ExtractFailure> {
        let runs = tokio::join!(
            self.extract_once(poster, deadline),
            self.extract_once(poster, deadline),
            self.extract_once(poster, deadline),
        );
        let runs = [runs.0, runs.1, runs.2];
        let errors = || {
            runs.iter()
                .filter_map(|run| run.as_ref().err())
                .map(retry::Failure::error)
        };
        let unsupported = errors().any(StageError::unsupported_zone);
        let service = service_failure(errors());
        let rejected = any_rejected(errors());
        let (succeeded, failed): (Vec<_>, Vec<_>) = runs.into_iter().partition(Result::is_ok);
        let succeeded: Vec<Vec<ExtractedRow>> =
            succeeded.into_iter().filter_map(Result::ok).collect();
        if succeeded.len() < EXTRACT_QUORUM {
            let causes = failed
                .into_iter()
                .filter_map(Result::err)
                .map(|e| Failure::wrap("extract poster rows run", e.into_error()));
            let detail = format!(
                "extract checked poster rows: {} of {EXTRACT_RUNS} runs succeeded",
                succeeded.len()
            );
            let error = Failure::join(causes).map_or_else(
                || Failure::new(detail.clone()),
                |joined| Failure::wrap(detail.clone(), joined),
            );
            return Err(ExtractFailure {
                unsupported_zone: unsupported,
                service_failure: service,
                rejected,
                error,
            });
        }
        let rows = vote_extracted(&succeeded).map_err(|e| {
            ExtractFailure::checked(false, Failure::wrap("vote extracted poster rows", e))
        })?;
        let base = validate_extracted(&rows).map_err(|e| {
            ExtractFailure::checked(
                e.unsupported_zone(),
                Failure::wrap("check voted poster rows", e),
            )
        })?;
        Ok((rows, base))
    }

    async fn extract_once(
        &self,
        poster: &Poster<'_>,
        deadline: Instant,
    ) -> Result<Vec<ExtractedRow>, retry::Failure<StageError>> {
        let poster_id = poster.id;
        let hooks = Hooks {
            should_retry: |e: &StageError| !e.unsupported_zone() && e.retryable(),
            on_retry: |attempt: u32, e: &StageError| {
                retry_warning(poster_id, STAGE_EXTRACT, attempt, e);
            },
        };
        retry::retry(&self.retry, Some(deadline), hooks, || async {
            let (rows, spent) = self
                .models
                .extract_rows(poster.image, poster.prompt, Some(deadline))
                .await;
            log_usage(poster_id, STAGE_EXTRACT, &spent);
            let rows = rows?;
            validate_extracted(&rows)?;
            Ok(rows)
        })
        .await
    }

    pub(super) async fn translate_attempts<T: Send>(
        &self,
        (poster_id, stage, prompt): (i64, &'static str, &str),
        deadline: Instant,
        accept: impl Fn(Vec<TranslatedRow>) -> Result<T, StageError> + Sync,
    ) -> Result<T, retry::Failure<StageError>> {
        let hooks = Hooks {
            should_retry: |e: &StageError| {
                (!e.unreachable() || matches!(stage, STAGE_TRANSLATE | STAGE_COLLECTED_TRANSLATE))
                    && e.retryable()
            },
            on_retry: |attempt: u32, e: &StageError| {
                retry_warning(poster_id, stage, attempt, e);
            },
        };
        retry::retry(&self.retry, Some(deadline), hooks, || async {
            let (translated, spent) = self.models.translate_rows(prompt, Some(deadline)).await;
            log_usage(poster_id, stage, &spent);
            accept(translated?)
        })
        .await
    }

    async fn translate_rows(
        &self,
        item: &PendingRows,
        input: &RowsInput<'_>,
        deadline: Instant,
    ) -> Result<Vec<Row>, Fault> {
        let renderings = earlier_renderings(input.terms);
        let prompt = build_translate_prompt(&TranslateInput {
            rows: input.extracted,
            zone: &poster_zone(
                input
                    .extracted
                    .iter()
                    .map(|row| row.tz.as_deref().unwrap_or_default()),
            ),
            owner: input.owner,
            named: input.named,
            glossary: &self.config.translation.glossary,
            renderings: &renderings,
            memo: input.memo,
        });
        let checker = RowChecker::new(input.owner, input.named);
        let accept = |translated: Vec<TranslatedRow>| -> Result<Vec<Row>, StageError> {
            Ok(combine(
                (input.base, input.extracted),
                &translated,
                item.week,
                &checker,
            )?)
        };
        self.translate_attempts((item.id, STAGE_TRANSLATE, &prompt), deadline, accept)
            .await
            .map_err(|e| {
                let error = e.into_error();
                let unavailable = error.service_failure() && !error.rejected();
                let failure = Failure::wrap("translate checked poster rows", error);
                if unavailable {
                    Fault::Unavailable(failure)
                } else {
                    Fault::Failed(REASON_TRANSLATION_FAILED, failure)
                }
            })
    }
}

pub(super) struct Poster<'a> {
    pub id: i64,
    pub image: &'a Image,
    pub prompt: &'a str,
}

struct RowsInput<'a> {
    extracted: &'a [ExtractedRow],
    base: &'a [Row],
    owner: &'a Member,
    named: &'a [&'a Member],
    terms: &'a [Term],
    memo: &'a str,
}

fn extract_fault(failure: ExtractFailure) -> Fault {
    if failure.unsupported_zone {
        Fault::Failed(REASON_UNSUPPORTED_ZONE, failure.error)
    } else if failure.service_failure && !failure.rejected {
        Fault::Unavailable(failure.error)
    } else {
        Fault::Failed(REASON_EXTRACTION_FAILED, failure.error)
    }
}

fn convert_rows(item: &PendingRows, rows: &[Row]) -> Result<Outcome, Fault> {
    let converted = to_jst_rows(rows).map_err(|e| {
        Fault::Failed(
            REASON_EXTRACTION_FAILED,
            Failure::wrap("convert rows to JST", e),
        )
    })?;
    let day_shift = rows_day_shift(&converted.rows, item.week, converted.poster_shift);
    Ok(Outcome::Rows {
        rows: converted.rows,
        day_shift: i32::try_from(day_shift).unwrap_or_default(),
    })
}

pub(super) fn combine(
    (base, extracted): (&[Row], &[ExtractedRow]),
    translated: &[TranslatedRow],
    week: Week,
    checker: &RowChecker<'_>,
) -> Result<Vec<Row>, CheckError> {
    validate_translated(extracted.len(), translated)?;
    let mut combined = base.to_vec();
    for ((row, src), out) in combined.iter_mut().zip(extracted).zip(translated) {
        row.title_ko.clone_from(&out.title_ko);
        row.with_ko.clone_from(&out.with_ko);
        row.place_ko.clone_from(&out.place_ko);
        row.tags_ko.clone_from(&out.tags_ko);
        row.note_ko.clone_from(&out.note_ko);
        row.doubt_ko.clone_from(&out.doubt_ko);
        row.terms = verified_terms(src, out);
    }
    validate_rows(&combined).map_err(|source| CheckError::Rows {
        context: "check translated rows",
        source,
    })?;
    let (start, end) = (week.start().to_string(), week.end().to_string());
    for ((row, src), out) in combined.iter_mut().zip(extracted).zip(translated) {
        let mut warnings = extract_warnings(src, &start, &end);
        warnings.extend(checker.warnings(src, out));
        row.warnings = cap_warnings(warnings);
    }
    validate_rows(&combined).map_err(|source| CheckError::Rows {
        context: "check translated row warnings",
        source,
    })?;
    Ok(combined)
}

pub(super) fn retry_warning(poster_id: i64, stage: &str, attempt: u32, error: &StageError) {
    tracing::warn!(poster_id, stage, attempt, error = %render(error), "Schedule poster translation attempt failed, will retry");
}

pub(super) fn log_usage(poster_id: i64, stage: &str, spent: &super::vertex::Usage) {
    if spent.is_empty() {
        return;
    }
    tracing::info!(
        poster_id,
        stage,
        model = spent.model,
        prompt_tokens = spent.prompt,
        tool_use_prompt_tokens = spent.tool_use_prompt,
        thoughts_tokens = spent.thoughts,
        output_tokens = spent.output,
        "Schedule poster model usage"
    );
}

fn log_rows(poster_id: i64, recorded: bool, rows: &[Row]) {
    let warnings: usize = rows.iter().map(|row| row.warnings.len()).sum();
    let terms: usize = rows.iter().map(|row| row.terms.len()).sum();
    let doubts = rows.iter().filter(|row| !row.doubt_ko.is_empty()).count();
    tracing::info!(
        poster_id,
        recorded,
        rows = rows.len(),
        row_warnings.count = warnings,
        doubt_rows = doubts,
        terms,
        "Schedule poster rows recorded"
    );
}
