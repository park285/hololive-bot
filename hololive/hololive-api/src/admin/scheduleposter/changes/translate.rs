use hololive_shared::failure::{Failure, render};

use super::super::check::{
    CheckError, RowChecker, cap_warnings, validate_translated, verified_terms,
};
use super::super::extracted::{ExtractedRow, TranslatedRow};
use super::super::models::StageError;
use super::super::prompt::{
    TranslateInput, build_translate_prompt, earlier_renderings, name_table_members, poster_owner,
    poster_zone,
};
use super::super::service::Shared;
use super::{Case, ChangeError, STAGE_CHANGE_TRANSLATE, Work};
use crate::scheduleposter::{
    Change, ChangeKind, PendingRows, Row, Slot, Term, apply_changes, validate_changes,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Report {
    pub translated: usize,
    pub failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Line {
    change: usize,
    row: ExtractedRow,
}

pub(super) fn translation_lines(rows: &[Row], prior: &[Change], changes: &[Change]) -> Vec<Line> {
    let applied: Vec<Change> = prior.iter().chain(changes).cloned().collect();
    let slots = apply_changes(rows, &applied);
    changes
        .iter()
        .enumerate()
        .filter(|(_, change)| change.kind.applied() && !change.text.is_empty())
        .filter_map(|(index, change)| {
            slots
                .iter()
                .find(|slot| {
                    slot.steps.iter().any(|step| {
                        step.change.post_id == change.post_id && step.change.item == change.item
                    })
                })
                .map(|slot| Line {
                    change: index,
                    row: slot_line(slot),
                })
        })
        .collect()
}

pub(super) fn slot_line(slot: &Slot) -> ExtractedRow {
    let mut row = ExtractedRow {
        status: slot.row.status.as_str().to_owned(),
        text: slot.row.source_text.clone(),
        badges: slot.row.badges.clone(),
        ..ExtractedRow::default()
    };
    let mut steps = slot.steps.as_slice();
    if let Some(added) = steps
        .iter()
        .rposition(|step| step.change.kind == ChangeKind::Added)
    {
        steps = &steps[added..];
        row.text.clear();
        row.badges.clear();
    }
    for step in steps {
        let text = &step.change.text;
        if text.is_empty() {
            continue;
        }
        if row.text.is_empty() {
            row.text.clone_from(text);
        } else {
            row.updates.push(text.clone());
        }
    }
    row
}

fn fill_translated(
    changes: &[Change],
    lines: &[Line],
    translated: &[TranslatedRow],
    checker: &RowChecker<'_>,
) -> Vec<Change> {
    let mut filled = changes.to_vec();
    for (line, out) in lines.iter().zip(translated) {
        let change = &mut filled[line.change];
        change.title_ko.clone_from(&out.title_ko);
        change.with_ko.clone_from(&out.with_ko);
        change.place_ko.clone_from(&out.place_ko);
        change.tags_ko.clone_from(&out.tags_ko);
        change.note_ko.clone_from(&out.note_ko);
        change.terms = verified_terms(&line.row, out);
        change.doubt_ko.clone_from(&out.doubt_ko);
        change.warnings = cap_warnings(checker.warnings(&line.row, out));
    }
    filled
}

fn week_item(case: &Case<'_>) -> PendingRows {
    PendingRows {
        id: 0,
        channel_id: case.target.channel_id.clone(),
        image_url: String::new(),
        image_sha256: String::new(),
        week: case.schedule.week,
        rows_revision: 0,
    }
}

impl Shared {
    pub(super) async fn translate_changes(
        &self,
        work: &Work<'_>,
        (prior, changes): (&[Change], &[Change]),
    ) -> Result<(Vec<Change>, Report), ChangeError> {
        let case = work.case;
        let lines = translation_lines(&case.schedule.rows, prior, changes);
        if lines.is_empty() {
            return Ok((changes.to_vec(), Report::default()));
        }
        let terms = self
            .store
            .week_terms(&week_item(case))
            .await
            .map_err(|e| ChangeError::failed("load schedule poster week terms", e))?;
        let memo = self
            .store
            .translation_memo()
            .await
            .map_err(|e| ChangeError::failed("load schedule poster translation memo", e))?;
        let refs = (terms.as_slice(), memo.body.as_str());
        match self.translate_lines(work, (&lines, changes), refs).await {
            Ok(filled) => Ok((
                filled,
                Report {
                    translated: lines.len(),
                    failed: false,
                },
            )),
            Err(error @ ChangeError::ServiceFailed(_)) => Err(error),
            Err(error) => {
                tracing::warn!(
                    post_id = case.post.id,
                    poster_id = case.schedule.poster_id,
                    error = %render(&error),
                    "Schedule poster change translation failed"
                );
                Ok((
                    changes.to_vec(),
                    Report {
                        translated: 0,
                        failed: true,
                    },
                ))
            }
        }
    }

    async fn translate_lines(
        &self,
        work: &Work<'_>,
        (lines, changes): (&[Line], &[Change]),
        (terms, memo): (&[Term], &str),
    ) -> Result<Vec<Change>, ChangeError> {
        let (case, members, deadline) = (work.case, work.members, work.deadline);
        let owner = poster_owner(&case.target.channel_id, members)
            .ok_or_else(|| ChangeError::Failed(Failure::new("poster owner is not in members")))?;
        let rows: Vec<ExtractedRow> = lines.iter().map(|line| line.row.clone()).collect();
        let named = name_table_members(members);
        let prompt = build_translate_prompt(&TranslateInput {
            rows: &rows,
            zone: &poster_zone(case.schedule.rows.iter().map(|row| row.tz.as_str())),
            owner,
            named: &named,
            glossary: &self.config.translation.glossary,
            renderings: &earlier_renderings(terms),
            memo,
        });
        let checker = RowChecker::new(owner, &named);
        let accept = |translated: Vec<TranslatedRow>| -> Result<Vec<Change>, StageError> {
            validate_translated(lines.len(), &translated)?;
            let attempt = fill_translated(changes, lines, &translated, &checker);
            validate_changes(&attempt).map_err(|source| CheckError::Rows {
                context: "check translated changes",
                source,
            })?;
            Ok(attempt)
        };
        let outcome = self
            .translate_attempts(
                (case.schedule.poster_id, STAGE_CHANGE_TRANSLATE, &prompt),
                deadline,
                accept,
            )
            .await;
        outcome.map_err(|failure| {
            let error = failure.into_error();
            let service = error.service_failure();
            let wrapped = Failure::wrap("translate checked schedule poster changes", error);
            if service {
                ChangeError::ServiceFailed(wrapped)
            } else {
                ChangeError::Failed(wrapped)
            }
        })
    }
}
