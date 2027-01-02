use hololive_api_shared::scheduleposter::{RowsStatus, Term, Week};
use hololive_store::member::Member;
use llm::gemini::ApiError;

use serde::Deserialize;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::super::check::{RowChecker, validate_extracted};
use super::super::extracted::{ExtractedRow, TranslatedRow};
use super::super::models::StageError;
use super::super::prompt::{
    TranslateInput, build_extract_prompt, build_translate_prompt, earlier_renderings,
    name_table_members, poster_owner, poster_zone,
};
use super::super::vertex::VertexError;
use super::{EXTRACT_RUNS, ExtractFailure, RowsLoop, combine};
use crate::tests::harness::{
    date, members as harness_members, rows_fixture as fixture, rows_text as fixture_text,
};
use crate::tests::pipeline::{Pipeline, allow_row_inserts, jpeg, model_reply, refuse_row_inserts};
use crate::tests::server::Reply;

#[derive(Deserialize)]
struct HarnessPoster {
    name: String,
    owner_channel: String,
    week: [String; 2],
    rows: Vec<ExtractedRow>,
    out: Vec<TranslatedRow>,
}

#[derive(Deserialize)]
struct Inputs {
    glossary: BTreeMap<String, String>,
    week_terms: Vec<WeekTerm>,
}

#[derive(Deserialize)]
struct WeekTerm {
    source: String,
    ko: String,
}

type Expectations = BTreeMap<String, Vec<Expected>>;

#[derive(Deserialize)]
struct Expected {
    row: usize,
    warning: String,
}

fn expected_warnings(poster: &HarnessPoster, expected: &Expectations) -> Vec<Vec<String>> {
    let mut want = vec![Vec::new(); poster.rows.len()];
    for found in expected.get(&poster.name).into_iter().flatten() {
        want[found.row - 1].push(found.warning.clone());
    }
    want
}

fn translate_prompt(
    poster: &HarnessPoster,
    owner: &Member,
    named: &[&Member],
    inputs: &Inputs,
) -> String {
    let terms: Vec<Term> = inputs
        .week_terms
        .iter()
        .map(|term| Term {
            source: term.source.clone(),
            ko: term.ko.clone(),
            basis: String::new(),
        })
        .collect();
    build_translate_prompt(
        &poster.rows,
        &TranslateInput {
            zone: &poster_zone(
                poster
                    .rows
                    .iter()
                    .map(|row| row.tz.as_deref().unwrap_or_default()),
            ),
            owner,
            named,
            glossary: &inputs.glossary,
            renderings: &earlier_renderings(&terms),
            memo: "",
        },
    )
}

#[test]
fn harness_prompts_and_warnings_match_go() {
    let members = harness_members();
    let named = name_table_members(&members);
    let inputs: Inputs = fixture("inputs.json");
    let expected: Expectations = fixture("expected_warnings.json");
    let posters: Vec<HarnessPoster> = fixture("posters.json");
    let want_extract = fixture_text("extract_prompt.txt");
    assert_eq!(posters.len(), 4);
    for poster in &posters {
        check_poster(poster, &members, &named, &inputs, &expected, &want_extract);
    }
}

fn check_poster(
    poster: &HarnessPoster,
    members: &[Member],
    named: &[&Member],
    inputs: &Inputs,
    expected: &Expectations,
    want_extract: &str,
) {
    let week = Week::new(date(&poster.week[0]), date(&poster.week[1])).expect("week");
    assert_eq!(
        build_extract_prompt(week, named),
        want_extract,
        "{}",
        poster.name
    );
    let owner = poster_owner(&poster.owner_channel, members).expect("owner is a member");
    let want_prompt = fixture_text(&format!("translate_prompt_{}.txt", poster.name));
    assert_eq!(
        translate_prompt(poster, owner, named, inputs),
        want_prompt,
        "{}",
        poster.name
    );
    let base = validate_extracted(&poster.rows).expect("harness rows are valid");
    let checker = RowChecker::new(owner, named);
    let rows =
        combine(&base, &poster.rows, &poster.out, week, &checker).expect("harness rows combine");
    check_rows(poster, &rows, &expected_warnings(poster, expected));
}

fn check_rows(
    poster: &HarnessPoster,
    rows: &[hololive_api_shared::scheduleposter::Row],
    want: &[Vec<String>],
) {
    for (index, (row, out)) in rows.iter().zip(&poster.out).enumerate() {
        let src = &poster.rows[index];
        let terms: Vec<Term> = out
            .terms
            .iter()
            .map(super::super::extracted::TermOut::term)
            .collect();
        let got = (
            row.day,
            &row.source_text,
            &row.badges,
            (&row.title_ko, &row.with_ko, &row.note_ko),
            &row.terms,
            &row.warnings,
        );
        let expected = (
            date(&src.date),
            &src.text,
            &src.badges,
            (&out.title_ko, &out.with_ko, &out.note_ko),
            &terms,
            &want[index],
        );
        assert_eq!(got, expected, "{} row {}", poster.name, index + 1);
    }
}

const EXTRACTED: &str = r#"{"rows":[{"date":"2026-11-10","start":"21:00","end":null,"tz":"JST","status":"planned","text":"雑談","badges":[]}]}"#;
const TRANSLATED: &str = r#"{"rows":[{"index":1,"title_ko":"잡담","with_ko":[],"place_ko":"","tags_ko":[],"note_ko":"","terms":[],"doubt_ko":""}]}"#;

async fn confirmed_poster(extracted: &'static str) -> Pipeline {
    let fx = Pipeline::new(false, move |seen| {
        if seen.path().contains(":streamGenerateContent") {
            model_reply(if seen.text().contains("\"inlineData\"") {
                extracted
            } else {
                TRANSLATED
            })
        } else if seen.path() == "/pbs.twimg.com/media/poster.jpg" {
            Reply::bytes(jpeg("poster"))
        } else {
            Reply::json(404, "")
        }
    })
    .await;
    fx.confirm_poster(7).await;
    fx
}

#[tokio::test]
async fn confirmed_posters_get_voted_and_translated_rows() {
    let fx = confirmed_poster(EXTRACTED).await;
    let mut state = RowsLoop::new(&fx.shared.config.translation.rows);
    fx.shared
        .extract_pending_rows(&mut state)
        .await
        .expect("rows");
    let poster = fx.shared.store.get(7).await.expect("poster");
    assert_eq!(
        (poster.rows_status, poster.rows_count),
        (RowsStatus::Succeeded, 1)
    );
    let calls = fx.server.requests(":streamGenerateContent");
    let extracts = calls
        .iter()
        .filter(|seen| seen.text().contains("\"inlineData\""))
        .count();
    assert_eq!((extracts, calls.len() - extracts), (3, 1));
    assert!(
        fx.metrics()
            .lines()
            .any(|line| line == r#"hololive_schedule_poster_rows_total{result="succeeded"} 1"#)
    );
    fx.shared
        .extract_pending_rows(&mut state)
        .await
        .expect("nothing pending");
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 4);
}

#[tokio::test]
async fn a_refused_save_reuses_the_voted_translation_for_the_same_revision() {
    let fx = confirmed_poster(EXTRACTED).await;
    let mut state = RowsLoop::new(&fx.shared.config.translation.rows);
    refuse_row_inserts(&fx.db).await;
    for _ in 0..2 {
        fx.shared
            .extract_pending_rows(&mut state)
            .await
            .expect_err("the save is refused");
        let poster = fx.shared.store.get(7).await.expect("poster");
        assert_eq!(poster.rows_status, RowsStatus::Pending);
        assert_eq!(fx.server.requests(":streamGenerateContent").len(), 4);
    }
    allow_row_inserts(&fx.db).await;
    fx.shared
        .extract_pending_rows(&mut state)
        .await
        .expect("retry the save");
    let poster = fx.shared.store.get(7).await.expect("poster");
    assert_eq!(
        (poster.rows_status, poster.rows_count),
        (RowsStatus::Succeeded, 1)
    );
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 4);
}

#[tokio::test]
async fn a_poster_without_rows_records_no_rows() {
    let fx = confirmed_poster(r#"{"rows":[]}"#).await;
    let mut state = RowsLoop::new(&fx.shared.config.translation.rows);
    fx.shared
        .extract_pending_rows(&mut state)
        .await
        .expect("rows");
    let poster = fx.shared.store.get(7).await.expect("poster");
    assert_eq!(
        (poster.rows_status, poster.rows_error.as_str()),
        (RowsStatus::Failed, "no_rows")
    );
    assert!(
        fx.metrics()
            .lines()
            .any(|line| line == r#"hololive_schedule_poster_rows_total{result="failed"} 1"#)
    );
}

const UNAVAILABLE: &str = r#"{"error":{"code":503,"message":"overloaded","status":"UNAVAILABLE"}}"#;

#[tokio::test]
async fn an_unavailable_model_service_leaves_the_poster_pending() {
    let healthy = Arc::new(AtomicU8::new(0));
    let stages = Arc::clone(&healthy);
    let fx = Pipeline::new(false, move |seen| {
        if seen.path() == "/pbs.twimg.com/media/poster.jpg" {
            return Reply::bytes(jpeg("poster"));
        }
        if !seen.path().contains(":streamGenerateContent") {
            return Reply::json(404, "");
        }
        let extract = seen.text().contains("\"inlineData\"");
        match (stages.load(Ordering::Relaxed), extract) {
            (0, _) | (1, false) => Reply::json(503, UNAVAILABLE),
            (_, true) => model_reply(EXTRACTED),
            (_, false) => model_reply(TRANSLATED),
        }
    })
    .await;
    fx.confirm_poster(7).await;
    let mut state = RowsLoop::new(&fx.shared.config.translation.rows);
    for paused in 1..=2 {
        healthy.store(paused - 1, Ordering::Relaxed);
        fx.shared
            .extract_pending_rows(&mut state)
            .await
            .expect("a paused poster is not an error");
        let poster = fx.shared.store.get(7).await.expect("poster");
        assert_eq!(poster.rows_status, RowsStatus::Pending);
        let line = format!(r#"hololive_schedule_poster_rows_total{{result="paused"}} {paused}"#);
        assert!(fx.metrics().lines().any(|got| got == line), "{line}");
    }
    healthy.store(2, Ordering::Relaxed);
    fx.shared
        .extract_pending_rows(&mut state)
        .await
        .expect("rows");
    let poster = fx.shared.store.get(7).await.expect("poster");
    assert_eq!(
        (poster.rows_status, poster.rows_count),
        (RowsStatus::Succeeded, 1)
    );
}

const REJECTED: &str = r#"{"error":{"code":400,"message":"Unable to process input image","status":"INVALID_ARGUMENT"}}"#;

#[tokio::test]
async fn a_rejected_model_request_fails_the_poster() {
    let fx = Pipeline::new(false, |seen| {
        if seen.path() == "/pbs.twimg.com/media/poster.jpg" {
            return Reply::bytes(jpeg("poster"));
        }
        if seen.path().contains(":streamGenerateContent") {
            return Reply::json(400, REJECTED);
        }
        Reply::json(404, "")
    })
    .await;
    fx.confirm_poster(7).await;
    let mut state = RowsLoop::new(&fx.shared.config.translation.rows);
    fx.shared
        .extract_pending_rows(&mut state)
        .await
        .expect("a failed poster is not an error");
    let poster = fx.shared.store.get(7).await.expect("poster");
    assert_eq!(
        (poster.rows_status, poster.rows_error.as_str()),
        (RowsStatus::Failed, "extraction_failed")
    );
    assert_eq!(fx.server.requests(":streamGenerateContent").len(), 3);
}

type RunCase = (&'static [Option<i64>], (bool, bool));

fn run_failure(code: Option<i64>) -> StageError {
    StageError::Vertex {
        action: "extract poster rows",
        source: code.map_or_else(
            || VertexError::Unreachable(Box::from("connection refused")),
            |code| {
                VertexError::Api(ApiError {
                    code,
                    ..ApiError::default()
                })
            },
        ),
    }
}

#[test]
fn extract_run_failures_are_classified_regardless_of_their_order() {
    let cases: [RunCase; 10] = [
        (&[Some(500), Some(503)], (true, false)),
        (&[Some(503), Some(500)], (true, false)),
        (&[Some(400), Some(503)], (true, true)),
        (&[Some(503), Some(400)], (true, true)),
        (&[None, None, Some(500)], (true, false)),
        (&[None, Some(500), None], (true, false)),
        (&[Some(500), None, None], (true, false)),
        (&[None, Some(400)], (true, true)),
        (&[Some(400), None], (true, true)),
        (&[Some(500), Some(500), Some(500)], (false, false)),
    ];
    for (codes, expected) in cases {
        let errors: Vec<StageError> = codes.iter().copied().map(run_failure).collect();
        let failure = ExtractFailure::from_runs(EXTRACT_RUNS - errors.len(), errors);
        assert_eq!(
            (failure.service_failure, failure.rejected),
            expected,
            "{codes:?}"
        );
    }
}
