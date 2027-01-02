use hololive_api_shared::scheduleposter::RowStatus;

use super::check::warning;
use super::extracted::ExtractedRow;
use super::text::{clip, fields, fold, nfkc};
use super::zone::lookup_zone;

mod keys;
mod pairing;
pub use keys::{clock_key, text_key};
#[cfg(test)]
mod tests;

pub const EXTRACT_RUNS: usize = 3;
pub const EXTRACT_QUORUM: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("extract runs share no schedule row")]
pub struct NoSharedRow;

struct Slot<'a> {
    first_run: usize,
    seen: Vec<&'a ExtractedRow>,
}

pub fn vote_extracted(runs: &[Vec<ExtractedRow>]) -> Result<Vec<ExtractedRow>, NoSharedRow> {
    let (kept, dropped): (Vec<Slot<'_>>, Vec<Slot<'_>>) = slot_runs(runs)
        .into_iter()
        .partition(|slot| slot.seen.len() >= EXTRACT_QUORUM);
    if kept.is_empty() && !dropped.is_empty() {
        if runs.iter().filter(|rows| rows.is_empty()).count() >= EXTRACT_QUORUM {
            return Ok(Vec::new());
        }
        return Err(NoSharedRow);
    }
    let mut voted: Vec<ExtractedRow> = Vec::with_capacity(kept.len());
    for slot in &kept {
        let row = vote_row(&slot.seen, runs.len());
        let at = if slot.first_run > 0 {
            insertion_point(&voted, &row)
        } else {
            voted.len()
        };
        voted.insert(at, row);
    }
    for slot in &dropped {
        let row = slot.seen[0];
        let target = dropped_target(&voted, row);
        voted[target]
            .disagreements
            .push(warning("E9 일부 실행에만 있어 뺀 행", &dropped_detail(row)));
    }
    Ok(voted)
}

fn slot_runs(runs: &[Vec<ExtractedRow>]) -> Vec<Slot<'_>> {
    let mut slots: Vec<Slot<'_>> = Vec::new();
    for (run, rows) in runs.iter().enumerate() {
        let reps: Vec<&ExtractedRow> = slots.iter().map(|slot| slot.seen[0]).collect();
        let (pairs, unmatched) = pairing::pair_runs(&reps, rows);
        for (slot, row) in pairs {
            slots[slot].seen.push(&rows[row]);
        }
        for row in unmatched {
            let mut seen = Vec::with_capacity(runs.len() - run);
            seen.push(&rows[row]);
            slots.push(Slot {
                first_run: run,
                seen,
            });
        }
    }
    slots
}

fn airs(status: &str) -> bool {
    status == RowStatus::Planned.into_str() || status == RowStatus::Tentative.into_str()
}

fn majority(values: &[String]) -> Option<usize> {
    values
        .iter()
        .position(|key| values.iter().filter(|other| *other == key).count() >= EXTRACT_QUORUM)
}

fn shown_values(got: &[&ExtractedRow], value: impl Fn(&ExtractedRow) -> String) -> String {
    let mut shown: Vec<String> = got.iter().map(|row| value(row)).collect();
    shown.sort();
    shown.join("/")
}

fn splits_on_airing(got: &[&ExtractedRow]) -> bool {
    let first = airs(&got[0].status);
    got.iter().any(|row| airs(&row.status) != first)
}

fn vote_status(got: &[&ExtractedRow]) -> String {
    if splits_on_airing(got) {
        return RowStatus::Tentative.into_str().to_owned();
    }
    if let Some(winner) = got.iter().find(|row| {
        got.iter()
            .filter(|other| other.status == row.status)
            .count()
            >= EXTRACT_QUORUM
    }) {
        return winner.status.clone();
    }
    let fallback = if airs(&got[0].status) {
        RowStatus::Tentative
    } else {
        RowStatus::Off
    };
    fallback.into_str().to_owned()
}

fn status_warnings(got: &[&ExtractedRow]) -> Vec<String> {
    if !splits_on_airing(got) {
        return Vec::new();
    }
    vec![warning(
        "E6 실행 간 방송 유무 불일치",
        &shown_values(got, |row| row.status.clone()),
    )]
}

#[derive(Clone, Copy)]
enum Field {
    Date,
    Start,
    End,
    Zone,
}

impl Field {
    const ALL: [Self; 4] = [Self::Date, Self::Start, Self::End, Self::Zone];

    const fn name(self) -> &'static str {
        match self {
            Self::Date => "날짜",
            Self::Start => "시작",
            Self::End => "끝",
            Self::Zone => "시간대",
        }
    }

    fn shown(self, row: &ExtractedRow) -> String {
        match self {
            Self::Date => row.date.clone(),
            Self::Start => clock_shown(row.start.as_deref()),
            Self::End => clock_shown(row.end.as_deref()),
            Self::Zone => zone_key(row.tz.as_deref()),
        }
    }

    fn assign(self, row: &mut ExtractedRow, from: &ExtractedRow, got: &[&ExtractedRow]) {
        match self {
            Self::Date => row.date.clone_from(&from.date),
            Self::Start => row.start.clone_from(&from.start),
            Self::End => row.end.clone_from(&from.end),
            Self::Zone => row.tz = voted_zone(got, from),
        }
    }
}

fn vote_row(got: &[&ExtractedRow], runs: usize) -> ExtractedRow {
    let mut row = got[0].clone();
    let mut notes = status_warnings(got);
    row.status = vote_status(got);
    for field in Field::ALL {
        let mut values: Vec<String> = got.iter().map(|candidate| field.shown(candidate)).collect();
        if let Some(winner) = majority(&values) {
            field.assign(&mut row, got[winner], got);
        } else {
            values.sort_unstable();
            let detail = format!("{} {}", field.name(), values.join("/"));
            notes.push(warning("E7 실행 간 값 불일치", &detail));
        }
    }
    zone_disagreement(got, &mut row, &mut notes);
    let (text, agreed) = most_common(got);
    row.text.clone_from(&text.text);
    row.badges.clone_from(&text.badges);
    if agreed < EXTRACT_QUORUM {
        let detail = format!("원문·배지 {}", shown_values(got, text_badges_shown));
        notes.push(warning("E7 실행 간 값 불일치", &detail));
    }
    if got.len() < runs {
        notes.push(warning(
            "E8 일부 실행에만 있는 행",
            &format!("{}/{runs}", got.len()),
        ));
    }
    row.disagreements = notes;
    row
}

fn zone_disagreement(got: &[&ExtractedRow], row: &mut ExtractedRow, notes: &mut Vec<String>) {
    let timed: Vec<&ExtractedRow> = got.iter().copied().filter(|r| r.start.is_some()).collect();
    let Some(first) = timed.first() else {
        return;
    };
    let first = zone_key(first.tz.as_deref());
    if timed.iter().any(|r| zone_key(r.tz.as_deref()) != first) {
        notes.push(warning(
            "E10 실행 간 시간대 불일치",
            &shown_values(&timed, |r| zone_key(r.tz.as_deref())),
        ));
        if row.status == RowStatus::Planned.into_str() {
            RowStatus::Tentative.into_str().clone_into(&mut row.status);
        }
    }
}

fn most_common<'a>(got: &[&'a ExtractedRow]) -> (&'a ExtractedRow, usize) {
    let keys: Vec<String> = got.iter().map(|row| text_badges_key(row)).collect();
    let mut best = (got[0], 0);
    for (&row, key) in got.iter().zip(&keys) {
        let n = keys.iter().filter(|other| *other == key).count();
        if n > best.1 {
            best = (row, n);
        }
    }
    best
}

fn clock_shown(clock: Option<&str>) -> String {
    let key = clock_key(clock);
    if key.is_empty() {
        "없음".to_owned()
    } else {
        key
    }
}

pub fn zone_key(tz: Option<&str>) -> String {
    let label = tz.unwrap_or_default();
    lookup_zone(label).map_or_else(|_| label.to_owned(), |zone| zone.key)
}

fn zone_label(tz: Option<&str>) -> String {
    let label = tz.unwrap_or_default().trim().to_uppercase();
    match lookup_zone(&label) {
        Ok(zone) if !zone.converted => String::new(),
        _ => label,
    }
}

fn voted_zone(got: &[&ExtractedRow], from: &ExtractedRow) -> Option<String> {
    let key = zone_key(from.tz.as_deref());
    let (mut best, mut best_count, mut best_plain) = (from, 0, false);
    for row in got.iter().filter(|row| zone_key(row.tz.as_deref()) == key) {
        let label = zone_label(row.tz.as_deref());
        let n = got
            .iter()
            .filter(|other| zone_label(other.tz.as_deref()) == label)
            .count();
        let plain = label.is_empty();
        if n > best_count || (n == best_count && plain && !best_plain) {
            (best, best_count, best_plain) = (row, n, plain);
        }
    }
    best.tz.clone()
}

fn text_badges_shown(row: &ExtractedRow) -> String {
    if row.badges.is_empty() {
        return clip(&row.text);
    }
    clip(&format!("{} [{}]", row.text, row.badges.join(", ")))
}

fn text_badges_key(row: &ExtractedRow) -> String {
    let mut forms: Vec<String> = row.badges.iter().map(|badge| badge_form(badge)).collect();
    forms.sort();
    format!(
        "{}\u{0}{}\u{0}{}",
        text_key(&row.text).into_iter().collect::<String>(),
        forms.len(),
        forms.join("\u{0}")
    )
}

fn badge_form(badge: &str) -> String {
    fields(&fold(&nfkc(badge)))
        .join(" ")
        .trim_matches([' ', '#', '＃'])
        .to_owned()
}

fn order_key(row: &ExtractedRow) -> String {
    let clock = clock_key(row.start.as_deref());
    format!(
        "{} {}",
        row.date,
        if clock.is_empty() { "99" } else { &clock }
    )
}

fn insertion_point(rows: &[ExtractedRow], row: &ExtractedRow) -> usize {
    let key = order_key(row);
    rows.iter()
        .position(|other| order_key(other) > key)
        .unwrap_or(rows.len())
}

fn dropped_target(rows: &[ExtractedRow], row: &ExtractedRow) -> usize {
    rows.iter()
        .position(|other| other.date == row.date)
        .unwrap_or_else(|| insertion_point(rows, row).saturating_sub(1))
}

fn dropped_detail(row: &ExtractedRow) -> String {
    let mut parts = vec![row.date.clone()];
    parts.extend(row.start.clone());
    parts.push(clip(&row.text));
    parts.join(" ")
}
