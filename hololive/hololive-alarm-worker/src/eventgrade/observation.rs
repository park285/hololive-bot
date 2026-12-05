use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::SystemTime;

use hololive_shared::contracts::eventgrade::{
    BOARD_KIND_SCORE, Binding, CatalogObservation, Chapter, CutoffObservation, Rank,
};

#[cfg(test)]
mod tests;

const CATALOG_LIMIT: usize = 128;
const RANK_LIMIT: usize = 32;
const GAME_ID_LIMIT: usize = 96;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejected(pub &'static str);

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "event grade observation rejected: {}", self.0)
    }
}

impl std::error::Error for Rejected {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Border {
    pub event_id: String,
    pub chapter_id: String,
    pub started: SystemTime,
    pub observed: SystemTime,
    pub is_final: bool,
    pub ranks: Vec<i32>,
    pub scores: Vec<i64>,
}

pub fn border(
    body: CutoffObservation,
    started: SystemTime,
    observed: SystemTime,
) -> Result<Border, Rejected> {
    const INVALID: Rejected = Rejected("invalid marathon border");
    let (ranks, scores) = cutoffs(&body.ranks).ok_or(INVALID)?;
    let shaped = game_id(&body.event_id)
        && game_id(&body.chapter_id)
        && body.board_kind == BOARD_KIND_SCORE
        && started <= observed;
    let is_final = body.is_final.filter(|_| shaped).ok_or(INVALID)?;
    Ok(Border {
        event_id: body.event_id,
        chapter_id: body.chapter_id,
        started,
        observed,
        is_final,
        ranks,
        scores,
    })
}

pub type Cutoffs = (Vec<i32>, Vec<i64>);

pub fn cutoffs(rows: &[Rank]) -> Option<Cutoffs> {
    if rows.is_empty() || rows.len() > RANK_LIMIT {
        return None;
    }
    let mut pairs = rows
        .iter()
        .map(|row| {
            let score = row.score?.0;
            (row.rank > 0 && score >= 0).then_some((row.rank, score))
        })
        .collect::<Option<Vec<_>>>()?;
    pairs.sort_unstable_by_key(|(rank, _)| *rank);
    let descending = pairs
        .windows(2)
        .all(|pair| pair[0].0 < pair[1].0 && pair[0].1 >= pair[1].1);
    descending.then(|| pairs.into_iter().unzip())
}

pub fn check_catalog(body: &CatalogObservation) -> Result<(), Rejected> {
    let sizes = [
        body.chapters.len(),
        body.bindings.len(),
        body.conflicts.len(),
    ];
    if sizes.iter().any(|size| *size > CATALOG_LIMIT) {
        return Err(Rejected("invalid event grade catalog"));
    }
    let bound = bindings(&body.bindings, &body.conflicts)?;
    chapters(&body.chapters, &bound)
}

fn bindings<'a>(
    bindings: &'a [Binding],
    conflicts: &'a [String],
) -> Result<HashMap<&'a str, &'a str>, Rejected> {
    let mut bound = HashMap::with_capacity(bindings.len() + conflicts.len());
    for binding in bindings {
        if !game_id(&binding.event_id) || !game_id(&binding.chapter_id) {
            return Err(Rejected("invalid chapter binding"));
        }
        if bound
            .insert(binding.chapter_id.as_str(), binding.event_id.as_str())
            .is_some()
        {
            return Err(Rejected("duplicate chapter binding"));
        }
    }
    for chapter_id in conflicts {
        if !game_id(chapter_id) {
            return Err(Rejected("invalid conflicting chapter identity"));
        }
        if bound.insert(chapter_id.as_str(), "").is_some() {
            return Err(Rejected("confirmed chapter marked conflicting"));
        }
    }
    Ok(bound)
}

fn chapters(chapters: &[Chapter], bound: &HashMap<&str, &str>) -> Result<(), Rejected> {
    let mut seen = HashSet::with_capacity(chapters.len());
    for chapter in chapters {
        if !chapter_valid(chapter) {
            return Err(Rejected("invalid event grade chapter"));
        }
        if bound.get(chapter.chapter_id.as_str()) != Some(&chapter.event_id.as_str()) {
            return Err(Rejected("chapter missing matching binding"));
        }
        if !seen.insert(chapter.chapter_id.as_str()) {
            return Err(Rejected("duplicate chapter identity"));
        }
    }
    Ok(())
}

fn chapter_valid(chapter: &Chapter) -> bool {
    let ends = chapter.ends_at.get();
    game_id(&chapter.event_id)
        && game_id(&chapter.chapter_id)
        && matches!(chapter.event_type.as_str(), "normal" | "relay")
        && !chapter.starts_at.is_zero()
        && chapter.starts_at.get() < ends
        && chapter.event_ends_at.get() >= ends
        && chapter.reveals_at.get() >= ends
}

fn game_id(id: &str) -> bool {
    (1..=GAME_ID_LIMIT).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}
