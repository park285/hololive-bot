use hololive_api_shared::scheduleposter::{Change, ChangeKind, Row, RowStatus, apply_changes};

use super::{TranslationFill, fill_from_translation};
use crate::check::RowChecker;
use crate::collab::MAX_KOREAN_CAST;
use crate::extracted::{ExtractedRow, TermOut, TranslatedRow};
use crate::prompt::{name_table_members, poster_owner};
use crate::tests::harness::{date, members};
use crate::tests::pipeline::SOPHIA_CHANNEL;

#[test]
fn fill_from_translation_tracks_final_note_and_truncated_tags_for_terms() {
    let all = members();
    let named = name_table_members(&all);
    let owner = poster_owner(SOPHIA_CHANNEL, &all).expect("sopia");
    let checker = RowChecker::new(owner, &named);

    let mut base = Row::new(date("2026-11-10"), RowStatus::Planned, "コラボ");
    base.ordinal = 1;
    base.start = "20:00".to_owned();
    base.title_ko = "합방".to_owned();
    base.tags_ko = (0..MAX_KOREAN_CAST)
        .map(|idx| format!("기존태그{idx}"))
        .collect();
    let slots = apply_changes(&[base], &[]);
    let title_source = ExtractedRow {
        status: "planned".to_owned(),
        text: "謎解きイベント特別編".to_owned(),
        ..ExtractedRow::default()
    };
    let translated = TranslatedRow {
        index: 1,
        title_ko: "수수께끼 이벤트".to_owned(),
        with_ko: vec!["라덴".to_owned()],
        place_ko: "특별 스튜디오".to_owned(),
        tags_ko: vec!["잘릴태그".to_owned()],
        note_ko: "특별 스튜디오에서 진행".to_owned(),
        terms: vec![
            TermOut {
                source: "特別編".to_owned(),
                ko: "특별 스튜디오".to_owned(),
                basis: "translated".to_owned(),
            },
            TermOut {
                source: "謎解き".to_owned(),
                ko: "잘릴태그".to_owned(),
                basis: "translated".to_owned(),
            },
        ],
        doubt_ko: String::new(),
    };
    let mut change = Change::new(1, 1, ChangeKind::ContentChanged);
    fill_from_translation(
        &mut change,
        translated,
        TranslationFill {
            title_source: &title_source,
            name_source: "謎解きイベント特別編",
            checker: &checker,
            with_ko: vec!["라덴".to_owned()],
            place_ko: String::new(),
            existing: Some(&slots[0]),
        },
    );
    assert_eq!(change.terms.len(), 1);
    assert_eq!(change.terms[0].ko, "특별 스튜디오");
    assert!(
        !change.warnings.iter().any(|w| w.contains("T8")),
        "{:?}",
        change.warnings
    );
}
