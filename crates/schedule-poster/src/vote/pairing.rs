use std::collections::HashMap;

use super::super::extracted::ExtractedRow;
use super::{clock_key, text_key};

const SAME_DAY_SIMILARITY: f64 = 0.6;
const ANY_DAY_SIMILARITY: f64 = 0.85;
const AUTOJUNK_MIN_RUNES: usize = 200;

struct Pairing<'a> {
    a: &'a [&'a ExtractedRow],
    b: &'a [ExtractedRow],
    keys_a: Vec<Vec<char>>,
    keys_b: Vec<Vec<char>>,
    used_a: Vec<bool>,
    used_b: Vec<bool>,
    similarities: HashMap<(usize, usize), f64>,
    pairs: Vec<(usize, usize)>,
}

#[derive(Clone, Copy)]
enum Pass {
    Exact,
    SameSlot,
    SameDay,
    AnyDay,
}

impl Pairing<'_> {
    fn same_slot(&self, i: usize, j: usize) -> bool {
        self.a[i].date == self.b[j].date
            && clock_key(self.a[i].start.as_deref()) == clock_key(self.b[j].start.as_deref())
    }

    fn similar(&mut self, i: usize, j: usize) -> f64 {
        if let Some(score) = self.similarities.get(&(i, j)) {
            return *score;
        }
        let score = similarity(&self.keys_a[i], &self.keys_b[j]);
        self.similarities.insert((i, j), score);
        score
    }

    fn score(&mut self, pass: Pass, i: usize, j: usize) -> Option<f64> {
        match pass {
            Pass::Exact => {
                (self.same_slot(i, j) && self.keys_a[i] == self.keys_b[j]).then_some(1.0)
            }
            Pass::SameSlot => self.same_slot(i, j).then(|| self.similar(i, j)),
            Pass::SameDay => {
                let score = self.similar(i, j);
                (self.a[i].date == self.b[j].date && score >= SAME_DAY_SIMILARITY).then_some(score)
            }
            Pass::AnyDay => {
                let score = self.similar(i, j);
                (score >= ANY_DAY_SIMILARITY).then_some(score)
            }
        }
    }

    fn take(&mut self, pass: Pass) {
        let open: Vec<(usize, usize)> = (0..self.a.len())
            .flat_map(|i| (0..self.b.len()).map(move |j| (i, j)))
            .filter(|&(i, j)| !self.used_a[i] && !self.used_b[j])
            .collect();
        let mut candidates: Vec<(f64, usize, usize)> = Vec::new();
        for (i, j) in open {
            candidates.extend(self.score(pass, i, j).map(|score| (score, i, j)));
        }
        candidates.sort_by(|x, y| y.0.total_cmp(&x.0).then(y.1.cmp(&x.1)).then(y.2.cmp(&x.2)));
        for (_, i, j) in candidates {
            if self.used_a[i] || self.used_b[j] {
                continue;
            }
            self.used_a[i] = true;
            self.used_b[j] = true;
            self.pairs.push((i, j));
        }
    }
}

type Paired = (Vec<(usize, usize)>, Vec<usize>);

pub(super) fn pair_runs(a: &[&ExtractedRow], b: &[ExtractedRow]) -> Paired {
    let mut pairing = Pairing {
        a,
        b,
        keys_a: a.iter().map(|row| text_key(&row.text)).collect(),
        keys_b: b.iter().map(|row| text_key(&row.text)).collect(),
        used_a: vec![false; a.len()],
        used_b: vec![false; b.len()],
        similarities: HashMap::new(),
        pairs: Vec::new(),
    };
    for pass in [Pass::Exact, Pass::SameSlot, Pass::SameDay, Pass::AnyDay] {
        pairing.take(pass);
    }
    let unmatched = (0..b.len()).filter(|&j| !pairing.used_b[j]).collect();
    (pairing.pairs, unmatched)
}

pub(super) fn similarity(a: &[char], b: &[char]) -> f64 {
    let total = a.len() + b.len();
    if total == 0 {
        return 1.0;
    }
    let matched = u32::try_from(matching_runes(a, b)).unwrap_or(u32::MAX);
    2.0 * f64::from(matched) / f64::from(u32::try_from(total).unwrap_or(u32::MAX))
}

#[derive(Clone, Copy)]
struct Span {
    alo: usize,
    ahi: usize,
    blo: usize,
    bhi: usize,
}

fn positions(b: &[char]) -> HashMap<char, Vec<usize>> {
    let mut positions: HashMap<char, Vec<usize>> = HashMap::new();
    for (j, c) in b.iter().enumerate() {
        positions.entry(*c).or_default().push(j);
    }
    if b.len() >= AUTOJUNK_MIN_RUNES {
        let limit = b.len() / 100 + 1;
        positions.retain(|_, at| at.len() <= limit);
    }
    positions
}

#[derive(Clone, Copy)]
struct Found {
    a: usize,
    b: usize,
    size: usize,
}

fn matching_runes(a: &[char], b: &[char]) -> usize {
    let positions = positions(b);
    let mut matched = 0;
    let mut queue = vec![Span {
        alo: 0,
        ahi: a.len(),
        blo: 0,
        bhi: b.len(),
    }];
    while let Some(span) = queue.pop() {
        let found = longest_match((a, b), &positions, span);
        if found.size == 0 {
            continue;
        }
        matched += found.size;
        if span.alo < found.a && span.blo < found.b {
            queue.push(Span {
                alo: span.alo,
                ahi: found.a,
                blo: span.blo,
                bhi: found.b,
            });
        }
        if found.a + found.size < span.ahi && found.b + found.size < span.bhi {
            queue.push(Span {
                alo: found.a + found.size,
                ahi: span.ahi,
                blo: found.b + found.size,
                bhi: span.bhi,
            });
        }
    }
    matched
}

fn runs_at(at: &[usize], span: Span, lengths: &HashMap<usize, usize>) -> Vec<(usize, usize)> {
    at.iter()
        .copied()
        .filter(|&j| j >= span.blo)
        .take_while(|&j| j < span.bhi)
        .map(|j| {
            let previous = j
                .checked_sub(1)
                .and_then(|p| lengths.get(&p))
                .copied()
                .unwrap_or_default();
            (j, previous + 1)
        })
        .collect()
}

fn longest_match(
    (a, b): (&[char], &[char]),
    positions: &HashMap<char, Vec<usize>>,
    span: Span,
) -> Found {
    let mut best = Found {
        a: span.alo,
        b: span.blo,
        size: 0,
    };
    let mut lengths: HashMap<usize, usize> = HashMap::new();
    for (i, rune) in a.iter().enumerate().take(span.ahi).skip(span.alo) {
        let runs = runs_at(
            positions.get(rune).map_or(&[][..], Vec::as_slice),
            span,
            &lengths,
        );
        let longest = runs
            .iter()
            .copied()
            .max_by(|x, y| x.1.cmp(&y.1).then(y.0.cmp(&x.0)));
        if let Some((j, size)) = longest.filter(|&(_, size)| size > best.size) {
            best = Found {
                a: i + 1 - size,
                b: j + 1 - size,
                size,
            };
        }
        lengths = runs.into_iter().collect();
    }
    while best.a > span.alo && best.b > span.blo && a[best.a - 1] == b[best.b - 1] {
        best = Found {
            a: best.a - 1,
            b: best.b - 1,
            size: best.size + 1,
        };
    }
    while best.a + best.size < span.ahi
        && best.b + best.size < span.bhi
        && a[best.a + best.size] == b[best.b + best.size]
    {
        best.size += 1;
    }
    best
}
