use std::time::{Duration, SystemTime};

use hololive_shared::contracts::eventgrade::{
    Binding, CatalogObservation, Chapter, CutoffObservation, Rank, Score,
};
use hololive_shared::rfc3339::Timestamp;
use time::OffsetDateTime;

use super::{Rejected, border, check_catalog, cutoffs};

fn rank(rank: i32, score: i64) -> Rank {
    Rank {
        rank,
        score: Some(Score(score)),
    }
}

fn ladder() -> Vec<Rank> {
    vec![
        rank(100, 130),
        rank(1000, 70),
        rank(5000, 20),
        rank(500, 100),
    ]
}

fn at(seconds: i64) -> Timestamp {
    Timestamp::new(OffsetDateTime::from_unix_timestamp(1_800_000_000 + seconds).expect("unix time"))
        .expect("rfc3339 range")
}

fn chapter(id: &str) -> Chapter {
    Chapter {
        event_id: id.to_owned(),
        chapter_id: format!("{id}-chapter"),
        event_type: "relay".to_owned(),
        starts_at: at(-4 * 3600),
        ends_at: at(0),
        event_ends_at: at(60),
        reveals_at: at(120),
    }
}

fn catalog(chapters: Vec<Chapter>) -> CatalogObservation {
    CatalogObservation {
        bindings: chapters
            .iter()
            .map(|chapter| Binding {
                event_id: chapter.event_id.clone(),
                chapter_id: chapter.chapter_id.clone(),
            })
            .collect(),
        chapters,
        conflicts: Vec::new(),
        quarantine_missing: false,
    }
}

#[test]
fn cutoffs_sort_dynamic_ranks_and_refuse_ambiguity() {
    assert_eq!(
        cutoffs(&ladder()),
        Some((vec![100, 500, 1000, 5000], vec![130, 100, 70, 20]))
    );
    let mut duplicate = ladder();
    duplicate.push(rank(5000, 20));
    let unscored = Rank {
        rank: 1,
        score: None,
    };
    let refused = [
        duplicate,
        Vec::new(),
        vec![rank(500, 10), rank(1000, 20)],
        vec![rank(0, 10)],
        vec![rank(1, -1)],
        vec![unscored],
        vec![rank(1, 1); 33],
    ];
    for rows in refused {
        assert_eq!(cutoffs(&rows), None, "{rows:?}");
    }
}

#[test]
fn borders_need_a_final_flag_and_an_ordered_window() {
    let started = SystemTime::UNIX_EPOCH + Duration::from_hours(500_000);
    let body = CutoffObservation {
        event_id: "e".to_owned(),
        chapter_id: "c".to_owned(),
        board_kind: "marathon_score".to_owned(),
        is_final: Some(true),
        ranks: ladder(),
    };
    let accepted = border(body.clone(), started, started).expect("valid border");
    assert_eq!(
        (accepted.ranks, accepted.is_final),
        (vec![100, 500, 1000, 5000], true)
    );
    let invalid = Err(Rejected("invalid marathon border"));
    let early = started - Duration::from_secs(1);
    assert_eq!(border(body.clone(), started, early), invalid);
    let open = CutoffObservation {
        is_final: None,
        ..body.clone()
    };
    assert_eq!(border(open, started, started), invalid);
    let kind = CutoffObservation {
        board_kind: "event_point".to_owned(),
        ..body.clone()
    };
    assert_eq!(border(kind, started, started), invalid);
    let id = CutoffObservation {
        event_id: "a b".to_owned(),
        ..body
    };
    assert_eq!(border(id, started, started), invalid);
}

#[test]
fn catalogs_must_bind_every_chapter_once() {
    let a = chapter("a");
    assert_eq!(check_catalog(&catalog(vec![a.clone()])), Ok(()));
    assert_eq!(check_catalog(&catalog(Vec::new())), Ok(()));
    let mut unbound = catalog(vec![a.clone()]);
    unbound.bindings[0].event_id = "b".to_owned();
    assert_eq!(
        check_catalog(&unbound),
        Err(Rejected("chapter missing matching binding"))
    );
    let mut conflicted = catalog(vec![a.clone()]);
    conflicted.conflicts.push(a.chapter_id);
    assert_eq!(
        check_catalog(&conflicted),
        Err(Rejected("confirmed chapter marked conflicting"))
    );
    let mut twice = catalog(vec![chapter("a")]);
    twice.bindings.push(twice.bindings[0].clone());
    assert_eq!(
        check_catalog(&twice),
        Err(Rejected("duplicate chapter binding"))
    );
    let crowded = catalog((0..129).map(|n| chapter(&format!("c{n}"))).collect());
    assert_eq!(
        check_catalog(&crowded),
        Err(Rejected("invalid event grade catalog"))
    );
}

#[test]
fn catalog_chapters_need_a_valid_identity_and_window() {
    let a = chapter("a");
    let invalid = Err(Rejected("invalid event grade chapter"));
    let inverted = Chapter {
        ends_at: a.starts_at,
        ..a.clone()
    };
    let undated = Chapter {
        starts_at: Timestamp::default(),
        ..a.clone()
    };
    let early_reveal = Chapter {
        reveals_at: at(-1),
        ..a.clone()
    };
    let early_end = Chapter {
        event_ends_at: at(-1),
        ..a.clone()
    };
    let kind = Chapter {
        event_type: "special".to_owned(),
        ..a.clone()
    };
    for chapter in [inverted, undated, early_reveal, early_end, kind] {
        assert_eq!(check_catalog(&catalog(vec![chapter])), invalid);
    }
    let long = Chapter {
        event_id: "x".repeat(97),
        ..a
    };
    assert_eq!(
        check_catalog(&catalog(vec![long])),
        Err(Rejected("invalid chapter binding"))
    );
}
