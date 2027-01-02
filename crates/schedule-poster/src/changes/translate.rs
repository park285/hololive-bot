use hololive_api_shared::scheduleposter::{
    Change, ChangeKind, Row, Slot, Term, apply_changes, validate_changes,
};
use hololive_shared::failure::Failure;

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
use super::{
    case::{STAGE_CHANGE_TRANSLATE, Work},
    error::ChangeError,
};

use super::items::airs;
use super::progress::{ChangeHint, JudgedChange, Report};
use crate::collab::is_placeholder_title;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Line {
    change: usize,
    row: ExtractedRow,
    keep_title: Option<String>,
}

fn preserved_title(before: &[Slot], change: &Change, hint: ChangeHint) -> Option<String> {
    if !hint.preserves_title() || matches!(change.kind, ChangeKind::Added | ChangeKind::Off) {
        return None;
    }
    let slot = before.iter().find(|slot| change.targets(slot))?;
    let placeholder = slot.row.edited_at.is_none()
        && is_placeholder_title(&slot.row.title_ko, &slot.row.source_text);
    if !airs(slot.row.status) || slot.row.title_ko.trim().is_empty() || placeholder {
        return None;
    }
    Some(slot.row.title_ko.clone())
}

pub(super) fn translation_lines(
    rows: &[Row],
    prior: &[Change],
    judged: &[JudgedChange],
) -> Vec<Line> {
    let before = apply_changes(rows, prior);
    let applied: Vec<Change> = prior
        .iter()
        .chain(judged.iter().map(|entry| &entry.change))
        .cloned()
        .collect();
    let slots = apply_changes(rows, &applied);
    judged
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.change.kind.applied() && !entry.change.text.is_empty())
        .filter_map(|(index, entry)| {
            slots
                .iter()
                .find(|slot| {
                    slot.steps.iter().any(|step| {
                        step.change.post_id == entry.change.post_id
                            && step.change.item == entry.change.item
                    })
                })
                .map(|slot| Line {
                    change: index,
                    row: slot_line(slot),
                    keep_title: preserved_title(&before, &entry.change, entry.hint),
                })
        })
        .collect()
}

pub(super) fn slot_line(slot: &Slot) -> ExtractedRow {
    let mut row = ExtractedRow {
        status: slot.row.status.into_str().to_owned(),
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

fn effective_translation(out: &TranslatedRow, keep_title: Option<&str>) -> TranslatedRow {
    let Some(kept_title) = keep_title else {
        return out.clone();
    };
    let mut terms = out.terms.clone();
    terms.retain(|term| {
        let used_in_kept = kept_title.contains(&term.ko)
            || out.with_ko.iter().any(|name| name.contains(&term.ko))
            || out.place_ko.contains(&term.ko)
            || out.tags_ko.iter().any(|tag| tag.contains(&term.ko))
            || out.note_ko.contains(&term.ko);
        let used_in_replaced = out.title_ko.contains(&term.ko);
        used_in_kept || !used_in_replaced
    });
    TranslatedRow {
        title_ko: kept_title.to_owned(),
        terms,
        ..out.clone()
    }
}

pub(super) fn fill_translated(
    judged: &[JudgedChange],
    lines: &[Line],
    translated: &[TranslatedRow],
    checker: &RowChecker<'_>,
) -> Vec<Change> {
    let mut filled: Vec<Change> = judged.iter().map(|entry| entry.change.clone()).collect();
    for (line, out) in lines.iter().zip(translated) {
        let effective = effective_translation(out, line.keep_title.as_deref());
        let terms = verified_terms(&line.row, &effective);
        let warnings = cap_warnings(checker.warnings(&line.row, &effective));
        let change = &mut filled[line.change];
        change.title_ko = effective.title_ko;
        change.with_ko = effective.with_ko;
        change.place_ko = effective.place_ko;
        change.tags_ko = effective.tags_ko;
        change.note_ko = effective.note_ko;
        change.terms = terms;
        change.doubt_ko = effective.doubt_ko;
        change.warnings = warnings;
    }
    filled
}

impl Shared {
    pub(super) async fn translate_one_change(
        &self,
        work: &Work<'_>,
        row: &ExtractedRow,
        build: impl Fn(TranslatedRow, &RowChecker<'_>) -> Change + Sync,
    ) -> Result<Change, ChangeError> {
        let (case, members, deadline) = (work.case, work.members, work.deadline);
        let terms = self
            .store
            .week_terms_for(0, case.schedule.week)
            .await
            .map_err(|e| ChangeError::failed("load schedule poster week terms", e))?;
        let memo = self
            .store
            .translation_memo()
            .await
            .map_err(|e| ChangeError::failed("load schedule poster translation memo", e))?;
        let owner = poster_owner(&case.target.channel_id, members).ok_or_else(|| {
            ChangeError::OutcomeUnknown(Failure::new("poster owner is not in members"))
        })?;
        let named = name_table_members(members);
        let prompt = build_translate_prompt(
            std::iter::once(row),
            &TranslateInput {
                zone: &poster_zone(case.schedule.rows.iter().map(|r| r.tz.as_str())),
                owner,
                named: &named,
                glossary: &self.config.translation.glossary,
                renderings: &earlier_renderings(&terms),
                memo: memo.body.as_str(),
            },
        );
        let checker = RowChecker::new(owner, &named);
        let accept = |translated: Vec<TranslatedRow>| -> Result<Change, StageError> {
            validate_translated(1, &translated)?;
            let Some(out) = translated.into_iter().next() else {
                return Err(
                    CheckError::Invalid("translated 0 rows for 1 input row".to_owned()).into(),
                );
            };
            let attempt = build(out, &checker);
            validate_changes(std::slice::from_ref(&attempt)).map_err(|source| {
                CheckError::Rows {
                    context: "check translated official change",
                    source,
                }
            })?;
            Ok(attempt)
        };
        let outcome = self
            .translate_attempts(
                case.schedule.poster_id,
                STAGE_CHANGE_TRANSLATE,
                &prompt,
                deadline,
                accept,
            )
            .await;
        outcome.map_err(|error| {
            let service = error.service_failure();
            let wrapped = Failure::wrap("translate checked schedule poster changes", error);
            if service {
                ChangeError::ServiceFailed(wrapped)
            } else {
                ChangeError::OutcomeUnknown(wrapped)
            }
        })
    }

    pub(super) async fn translate_changes(
        &self,
        work: &Work<'_>,
        prior: &[Change],
        judged: &[JudgedChange],
    ) -> Result<(Vec<Change>, Report), ChangeError> {
        let case = work.case;
        let lines = translation_lines(&case.schedule.rows, prior, judged);
        if lines.is_empty() {
            return Ok((
                judged.iter().map(|entry| entry.change.clone()).collect(),
                Report::default(),
            ));
        }
        let terms = self
            .store
            .week_terms_for(0, case.schedule.week)
            .await
            .map_err(|e| ChangeError::failed("load schedule poster week terms", e))?;
        let memo = self
            .store
            .translation_memo()
            .await
            .map_err(|e| ChangeError::failed("load schedule poster translation memo", e))?;
        let filled = self
            .translate_lines(work, &lines, judged, terms.as_slice(), memo.body.as_str())
            .await?;
        Ok((
            filled,
            Report {
                translated: lines.len(),
            },
        ))
    }

    async fn translate_lines(
        &self,
        work: &Work<'_>,
        lines: &[Line],
        judged: &[JudgedChange],
        terms: &[Term],
        memo: &str,
    ) -> Result<Vec<Change>, ChangeError> {
        let (case, members, deadline) = (work.case, work.members, work.deadline);
        let owner = poster_owner(&case.target.channel_id, members).ok_or_else(|| {
            ChangeError::OutcomeUnknown(Failure::new("poster owner is not in members"))
        })?;
        let named = name_table_members(members);
        let prompt = build_translate_prompt(
            lines.iter().map(|line| &line.row),
            &TranslateInput {
                zone: &poster_zone(case.schedule.rows.iter().map(|row| row.tz.as_str())),
                owner,
                named: &named,
                glossary: &self.config.translation.glossary,
                renderings: &earlier_renderings(terms),
                memo,
            },
        );
        let checker = RowChecker::new(owner, &named);
        let accept = |translated: Vec<TranslatedRow>| -> Result<Vec<Change>, StageError> {
            validate_translated(lines.len(), &translated)?;
            let attempt = fill_translated(judged, lines, &translated, &checker);
            validate_changes(&attempt).map_err(|source| CheckError::Rows {
                context: "check translated changes",
                source,
            })?;
            Ok(attempt)
        };
        let outcome = self
            .translate_attempts(
                case.schedule.poster_id,
                STAGE_CHANGE_TRANSLATE,
                &prompt,
                deadline,
                accept,
            )
            .await;
        outcome.map_err(|error| {
            let service = error.service_failure();
            let wrapped = Failure::wrap("translate checked schedule poster changes", error);
            if service {
                ChangeError::ServiceFailed(wrapped)
            } else {
                ChangeError::OutcomeUnknown(wrapped)
            }
        })
    }
}
