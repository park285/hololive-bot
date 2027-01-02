use hololive_api_shared::scheduleposter::{
    Change, ChangeKind, Post, PostStatus, Row, RowStatus, Week, apply_changes, validate_changes,
};
use serde::Deserialize;
use time::{OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

use super::super::extracted::{ExtractedRow, MatchItem};
use super::collect::{clean_post_text, display_name, one_line};
use super::items::fold_item_text;
use super::items::{Judged, judge_candidates, judge_items};
use super::linked_videos;
use super::own_words;
use super::prompt::{
    PosterMatch, PosterWindow, build_match_prompt, build_poster_match_prompt,
    format_extracted_poster_rows, match_rows, poster_judge_body,
};
use crate::tests::harness::{date, go_testdata};
use crate::tests::server::{Reply, Seen};

mod collect;
mod detect;
mod official;
mod official_edge;
mod official_pov;
mod official_regression;
mod track2;
mod weekly;

const MATCH_PROMPT: &str = include_str!("../prompts/match.txt");

#[test]
fn schedule_posts_require_both_relevance_and_sufficient_evidence() {
    use hololive_api_shared::scheduleposter::{PostAnswer, PostKind};

    use super::decision::decision;

    let minimum = 0.7_f64;
    let below = minimum.next_down();
    for (kind, score, photo, expected) in [
        (PostKind::Announce, minimum, false, PostStatus::Relevant),
        (PostKind::Change, minimum, false, PostStatus::Relevant),
        (PostKind::Cancel, minimum, false, PostStatus::Relevant),
        (PostKind::Change, below, false, PostStatus::NotRelevant),
        (PostKind::Weekly, minimum, true, PostStatus::Relevant),
        (PostKind::Weekly, below, true, PostStatus::NotRelevant),
        (PostKind::Weekly, 1.0, false, PostStatus::NotRelevant),
        (PostKind::Other, 1.0, true, PostStatus::NotRelevant),
    ] {
        let answer = PostAnswer {
            kind,
            schedule_info: score,
        };
        let result = decision(answer, minimum, photo);
        assert_eq!(result.status, expected, "{answer:?}, photo={photo}");
        assert_eq!(result.answer, Some(answer));
    }
}

fn weekly_attachment_reply(seen: &Seen) -> Reply {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;

    use crate::tests::pipeline::{jpeg, model_reply};

    match seen.path() {
        "/pbs.twimg.com/media/uncertain.jpg" => Reply::bytes(jpeg("uncertain")),
        "/pbs.twimg.com/media/past.jpg" => Reply::bytes(jpeg("past")),
        "/pbs.twimg.com/media/next.jpg" => Reply::bytes(jpeg("next")),
        "/v1beta/decisions" => {
            let body = seen.text();
            let score = if body.contains(&STANDARD.encode(jpeg("uncertain"))) {
                0.944
            } else {
                0.95
            };
            let year = if body.contains(&STANDARD.encode(jpeg("past"))) {
                0.99
            } else {
                0.01
            };
            let scores = serde_json::json!({"answers": {
                "is_schedule": {"noul": 0.99},
                "one_week": {"noul": 0.99},
                "one_streamer": {"noul": score},
                "year_mismatch": {"noul": year}
            }});
            Reply::json(200, scores.to_string())
        }
        path if path.contains(":streamGenerateContent") => model_reply(
            r#"{"first_month":11,"first_day":16,"first_weekday":1,"last_month":11,"last_day":22,"last_weekday":7}"#,
        ),
        _ => Reply::json(404, ""),
    }
}

#[tokio::test]
async fn weekly_attachment_checks_channel_year_and_week_and_preserves_text_changes() {
    use hololive_api_shared::scheduleposter::PostKind;

    use super::{Case, Work, collect};
    use crate::tests::pipeline::{Pipeline, SOPHIA_CHANNEL, now};

    let fx = Pipeline::new(true, weekly_attachment_reply).await;
    fx.publish_rows().await;
    let schedule = fx
        .shared
        .store
        .published_rows(SOPHIA_CHANNEL, date("2026-11-11"))
        .await
        .expect("load schedule")
        .expect("published");
    for (kind, image, expected, readings) in [
        (PostKind::Weekly, "uncertain", Some(Vec::new()), 0),
        (PostKind::Change, "uncertain", None, 0),
        (PostKind::Weekly, "past", Some(Vec::new()), 0),
        (PostKind::Cancel, "past", None, 0),
        (PostKind::Weekly, "next", Some(Vec::new()), 1),
    ] {
        let photo = format!("https://pbs.twimg.com/media/{image}.jpg");
        let body = "配信予定を更新しました";
        let mut notice = post(31, now(), &collect::with_photo(body, &photo));
        notice.kind = Some(kind);
        notice.status = PostStatus::Relevant;
        let case = Case {
            target: &fx.shared.config.targets[0],
            schedule: &schedule,
            post: &notice,
        };
        let work = Work {
            case: &case,
            members: &[],
            deadline: tokio::time::Instant::now() + std::time::Duration::from_secs(15),
        };
        let outcome = fx
            .shared
            .judge_weekly_poster(&work, body, &photo, &[], &mut None)
            .await
            .expect("attachment")
            .map(super::progress::JudgedChanges::into_changes);
        assert_eq!(outcome, expected);
        assert_eq!(fx.server.requests(":streamGenerateContent").len(), readings);
    }
    assert_eq!(fx.server.requests("/v1beta/decisions").len(), 5);
}

#[derive(Deserialize)]
struct PosterRow {
    date: String,
    start: String,
    tz: String,
    status: String,
    text: String,
}

#[derive(Deserialize)]
struct Expect {
    kind: String,
    #[serde(default)]
    reason: String,
}

#[derive(Deserialize)]
struct TailFix {
    harness: String,
    go: String,
}

#[derive(Deserialize)]
struct RecordedPost {
    #[serde(default)]
    name: String,
    #[serde(default)]
    id: i64,
    member: String,
    posted_at: String,
    body: String,
    items: Vec<MatchItem>,
    expect: Vec<Expect>,
    #[serde(default)]
    tail: String,
    #[serde(default)]
    tail_fix: Vec<TailFix>,
}

#[derive(Deserialize)]
struct Run {
    name: String,
    posts: Vec<RecordedPost>,
}

#[derive(Deserialize)]
struct Sample {
    week: [String; 2],
    posters: std::collections::HashMap<String, Vec<PosterRow>>,
    runs: Vec<Run>,
    probes: Vec<RecordedPost>,
}

fn at(text: &str) -> OffsetDateTime {
    let (day, clock) = text.split_once(' ').expect("date and clock");
    let (hour, minute) = clock.split_once(':').expect("clock");
    let time = Time::from_hms(
        hour.parse().expect("hour"),
        minute.parse().expect("minute"),
        0,
    )
    .expect("time");
    let jst = UtcOffset::from_hms(9, 0, 0).expect("offset");
    PrimitiveDateTime::new(date(day), time).assume_offset(jst)
}

fn post(id: i64, posted_at: OffsetDateTime, body: &str) -> Post {
    Post {
        id,
        posted_at,
        body: body.to_owned(),
        status: PostStatus::Unjudged,
        kind: None,
        created_at: posted_at,
        matched: None,
    }
}

fn expected(recorded: &RecordedPost) -> Vec<String> {
    recorded
        .expect
        .iter()
        .map(|e| {
            if e.reason.is_empty() {
                e.kind.clone()
            } else {
                format!("{}:{}", e.kind, e.reason)
            }
        })
        .collect()
}

fn outcomes(changes: &[Change]) -> Vec<String> {
    changes
        .iter()
        .map(|change| {
            if change.reason.is_empty() {
                change.kind.into_str().to_owned()
            } else {
                format!("{}:{}", change.kind.into_str(), change.reason)
            }
        })
        .collect()
}

type ByMember = std::collections::HashMap<String, Vec<Change>>;

impl Sample {
    fn replay(&self, run: &Run, tails: &mut usize) -> ByMember {
        assert_eq!(run.posts.len(), 30, "{}", run.name);
        let mut prior = ByMember::new();
        for recorded in &run.posts {
            let name = format!("{}/{}/{}", run.name, recorded.member, recorded.posted_at);
            let kept = prior.remove(&recorded.member).unwrap_or_default();
            let next = self.check(&name, recorded, recorded.id, &kept, tails);
            prior.insert(recorded.member.clone(), next);
        }
        prior
    }

    fn load() -> Self {
        let path = go_testdata("changes/recorded.json");
        serde_json::from_slice(&std::fs::read(path).expect("recorded harness is readable"))
            .expect("recorded harness decodes")
    }

    fn week(&self) -> Week {
        Week::new(date(&self.week[0]), date(&self.week[1])).expect("week")
    }

    fn rows(&self, member: &str) -> Vec<Row> {
        self.posters[member]
            .iter()
            .zip(1..)
            .map(|(row, ordinal)| Row {
                ordinal,
                start: row.start.clone(),
                tz: row.tz.clone(),
                ..Row::new(
                    date(&row.date),
                    row.status.parse().expect("status"),
                    &row.text,
                )
            })
            .collect()
    }

    fn check_tail(
        &self,
        name: &str,
        recorded: &RecordedPost,
        post: &Post,
        rows: &[Row],
        prior: &[Change],
    ) {
        let mut want = recorded.tail.clone();
        for fix in &recorded.tail_fix {
            assert!(want.contains(&fix.harness), "{name}");
            want = want.replacen(&fix.harness, &fix.go, 1);
        }
        let prompt =
            build_match_prompt(post, self.week(), &match_rows(&apply_changes(rows, prior)));
        assert_eq!(
            prompt.strip_prefix(MATCH_PROMPT),
            Some(want.as_str()),
            "{name}"
        );
    }

    fn check(
        &self,
        name: &str,
        recorded: &RecordedPost,
        id: i64,
        prior: &[Change],
        tails: &mut usize,
    ) -> Vec<Change> {
        let rows = self.rows(&recorded.member);
        let post = post(id, at(&recorded.posted_at), &recorded.body);
        if !recorded.tail.is_empty() {
            *tails += 1;
            self.check_tail(name, recorded, &post, &rows, prior);
        }
        let week = self.week();
        let judged = Judged {
            post: &post,
            week: (week.start(), week.end()),
            rows: &rows,
            prior,
        };
        let (got, _) = judge_candidates(&judged, &recorded.items);
        assert_eq!(outcomes(&got), expected(recorded), "{name}");
        validate_changes(&got).expect(name);
        prior.iter().cloned().chain(got).collect()
    }
}

#[test]
fn candidate_changes_match_the_recorded_harness() {
    let sample = Sample::load();
    assert_eq!(sample.runs.len(), 3);
    assert_eq!(sample.probes.len(), 34);
    let mut tails = 0;
    let mut run1 = ByMember::new();
    for run in &sample.runs {
        let prior = sample.replay(run, &mut tails);
        if run.name == "run1" {
            run1 = prior;
        }
    }
    for (index, probe) in sample.probes.iter().enumerate() {
        let cutoff = at(&probe.posted_at);
        let prior: Vec<Change> = run1
            .get(&probe.member)
            .into_iter()
            .flatten()
            .filter(|change| change.posted_at.is_some_and(|posted| posted < cutoff))
            .cloned()
            .collect();
        let id = 1000 + i64::try_from(index).expect("index");
        sample.check(&probe.name, probe, id, &prior, &mut tails);
    }
    assert_eq!(tails, 38);
}

#[test]
fn content_requires_a_new_fact_quoted_from_the_source_and_the_update() {
    let mut row = Row::new(
        date("2026-11-10"),
        RowStatus::Planned,
        "ロボ子とＭＩＮＥＣＲＡＦＴ",
    );
    row.ordinal = 1;
    row.start = "20:00".to_owned();
    let post = post(
        7,
        at("2026-11-10 09:00"),
        "Minecraft ロボ子とコラボ！みこも参加",
    );
    let input = Judged {
        post: &post,
        rows: &[row],
        prior: &[],
        week: (date("2026-11-09"), date("2026-11-15")),
    };
    let item = MatchItem {
        row: Some(1),
        date: "2026-11-10".to_owned(),
        start: Some("20:00".to_owned()),
        status: "planned".to_owned(),
        evidence: "ロボ子とコラボ".to_owned(),
        text: "Minecraft ロボ子とコラボ！みこ マリオ".to_owned(),
        ..MatchItem::default()
    };
    for (quote, replaces, expected) in [
        ("", "", ChangeKind::Same),
        ("Minecraft", "", ChangeKind::Same),
        ("ロボ子", "", ChangeKind::Same),
        ("マリオ", "", ChangeKind::Same),
        ("参加", "", ChangeKind::Same),
        ("みこ", "いろは", ChangeKind::Same),
        ("みこ", "", ChangeKind::ContentChanged),
    ] {
        let item = MatchItem {
            new_detail: quote.to_owned(),
            replaces: replaces.to_owned(),
            ..item.clone()
        };
        assert_eq!(judge_items(&input, &[item])[0].kind, expected, "{quote}");
    }
}

#[test]
fn the_same_source_cannot_trigger_a_second_translation_after_a_no_op() {
    let mut row = Row::new(date("2026-11-10"), RowStatus::Planned, "？？？");
    row.ordinal = 1;
    let item = MatchItem {
        row: Some(1),
        date: "2026-11-10".to_owned(),
        status: "planned".to_owned(),
        evidence: "歌枠".to_owned(),
        text: "歌枠".to_owned(),
        new_detail: "歌枠".to_owned(),
        replaces: "???".to_owned(),
        ..MatchItem::default()
    };
    let input = Judged {
        post: &post(7, at("2026-11-10 09:00"), "今日は歌枠！"),
        rows: &[row],
        prior: &[],
        week: (date("2026-11-09"), date("2026-11-15")),
    };
    let mut prior = judge_items(&input, std::slice::from_ref(&item));
    assert_eq!(prior[0].kind, ChangeKind::ContentChanged);
    prior[0].kind = ChangeKind::Same;
    let repeated = Judged {
        post: &post(8, at("2026-11-10 10:00"), "歌枠です"),
        prior: &prior,
        ..input
    };
    assert_eq!(judge_items(&repeated, &[item])[0].kind, ChangeKind::Same);
}

#[test]
fn a_source_reversion_must_replace_the_latest_value() {
    let mut row = Row::new(date("2026-11-10"), RowStatus::Planned, "歌枠");
    row.ordinal = 1;
    let mut changed = Change::new(1, 1, ChangeKind::ContentChanged);
    changed.slot = 1;
    changed.text = "雑談".to_owned();
    let mut item = MatchItem {
        row: Some(1),
        date: "2026-11-10".to_owned(),
        status: "planned".to_owned(),
        evidence: "歌枠".to_owned(),
        text: "歌枠".to_owned(),
        new_detail: "歌枠".to_owned(),
        ..MatchItem::default()
    };
    let input = Judged {
        post: &post(7, at("2026-11-10 09:00"), "歌枠に戻ります"),
        rows: &[row],
        prior: &[changed],
        week: (date("2026-11-09"), date("2026-11-15")),
    };
    let kind = |item: &MatchItem| judge_items(&input, std::slice::from_ref(item))[0].kind;
    assert_eq!(kind(&item), ChangeKind::Same);
    item.replaces = "雑談".to_owned();
    assert_eq!(kind(&item), ChangeKind::ContentChanged);
    let restored = judge_items(&input, std::slice::from_ref(&item));
    let mut history = input.prior.to_vec();
    history.extend(restored);
    let updated = Judged {
        prior: &history,
        ..input
    };
    assert_eq!(judge_items(&updated, &[item])[0].kind, ChangeKind::Same);
}

#[test]
fn own_words_drop_quotes_and_attached_schedule_entries() {
    assert_eq!(own_words("hello\n\nQuoted post by A: x"), "hello");
    assert_eq!(
        own_words("hello\n\nOfficial schedule entry (this streamer is the host):\nStart"),
        "hello"
    );
    assert_eq!(
        own_words("Official schedule entry (this streamer is the host)"),
        "Official schedule entry (this streamer is the host)"
    );
}

type TextCase = (&'static str, &'static str, &'static str, &'static str);

const TEXTS: [TextCase; 7] = [
    ("\t\ttab", "  tab", "tab", "tab"),
    (
        "  hello\r\nworld  ",
        "  hello\r\nw",
        "hello w",
        "hello / world",
    ),
    ("<b>&amp;</b>", "<b>&amp;</", "<b>&amp;</", "<b>&amp;</b>"),
    (
        "a\u{200b}b\u{a0}c",
        "a\u{200b}b\u{a0}c",
        "a\u{200b}b c",
        "a\u{200b}b\u{a0}c",
    ),
    (
        "line1\n\n\n\nline2",
        "line1\n\n\n\nl",
        "line1 l",
        "line1 /  /  /  / line2",
    ),
    ("x\u{0}y\u{7f}z", "x y z", "x y z", "x y z"),
    (
        "長い文章です。長い文章です。",
        "長い文章です。長い文",
        "長い文章です。長い文",
        "長い文章です。長い文章です。",
    ),
];

#[test]
fn post_text_helpers_match_go_vectors() {
    let cases = TEXTS;
    for (text, clean, line, fold) in cases {
        assert_eq!(clean_post_text(text, 10), clean, "{text:?}");
        assert_eq!(one_line(text, 10), line, "{text:?}");
        assert_eq!(fold_item_text(text), fold, "{text:?}");
    }
}

#[test]
fn display_names_and_linked_videos_match_go_vectors() {
    let long = "長い名前".repeat(19);
    for (name, want) in [
        ("", ""),
        ("  ", ""),
        ("Sophia🌟", "Sophia🌟"),
        ("a\nb", "a b"),
        (long.as_str(), "長い名前".repeat(15).as_str()),
    ] {
        assert_eq!(display_name(name), want, "{name:?}");
    }
    assert_eq!(
        linked_videos(&[
            "https://youtube.com/watch?v=AAAAAAAAAAA https://youtu.be/BBBBBBBBBBB?t=1",
            "youtube.com/live/CCCCCCCCCCC https://www.youtube.com/watch?feature=x&v=DDDDDDDDDDD youtube.com/watch?v=EEEEEEEEEEEE",
        ]),
        ["AAAAAAAAAAA", "BBBBBBBBBBB", "CCCCCCCCCCC"]
    );
    assert_eq!(
        linked_videos(&[
            "https://www.youtube.com/watch?feature=x&v=DDDDDDDDDDD youtube.com/watch?v=EEEEEEEEEEEE youtube.com/watch?a=b c&v=FFFFFFFFFFF youtube.com/watch?x=\u{a0}&v=GGGGGGGGGGG"
        ]),
        ["DDDDDDDDDDD", "GGGGGGGGGGG"]
    );
}

fn extracted(date: &str, start: Option<&str>, status: &str, text: &str) -> ExtractedRow {
    ExtractedRow {
        date: date.to_owned(),
        start: start.map(str::to_owned),
        status: status.to_owned(),
        text: text.to_owned(),
        ..ExtractedRow::default()
    }
}

fn poster_rows() -> Vec<ExtractedRow> {
    let mut badged = extracted("2026-11-10", Some("23:00"), "planned", "歌枠 [Day Off]");
    badged.badges = vec!["EN] [x".to_owned(), "メン限".to_owned()];
    vec![
        extracted("2026-11-08", Some("21:00"), "planned", "before week"),
        extracted("2026-11-09", Some("21:00"), "planned", "before lower"),
        extracted("2026-11-10", Some("20:00"), "planned", "before posted"),
        badged,
        extracted("2026-11-11", Some("25:30"), "tentative", "深夜"),
        extracted("2026-11-12", None, "off", "お休み"),
        extracted("2026-11-16", None, "planned", "after week"),
    ]
}

const POSTER_BLOCK: &str = "- 2026-11-10 23:00 (planned) \u{6b4c}\u{67a0} (Day Off) (badges: EN] [x, \u{30e1}\u{30f3}\u{9650})\n- 2026-11-11 25:30 (tentative) \u{6df1}\u{591c}\n- 2026-11-12 (off) \u{304a}\u{4f11}\u{307f}";

#[test]
fn poster_match_prompts_match_go_bytes() {
    let week = Week::new(date("2026-11-09"), date("2026-11-15")).expect("week");
    let window = PosterWindow {
        week,
        lower: date("2026-11-10"),
        posted: "2026-11-10 21:00",
    };
    let block = format_extracted_poster_rows(&poster_rows(), &window);
    assert_eq!(block, POSTER_BLOCK);
    let rows = [
        Row {
            ordinal: 1,
            start: "21:00".to_owned(),
            tz: "JST".to_owned(),
            ..Row::new(date("2026-11-10"), RowStatus::Planned, "雑談")
        },
        Row {
            ordinal: 2,
            tz: "JST".to_owned(),
            ..Row::new(date("2026-11-12"), RowStatus::Off, "お休み")
        },
    ];
    let posted_at = OffsetDateTime::from_unix_timestamp(1_794_312_000).expect("posted");
    let post = post(9, posted_at, "body");
    let prompt = build_poster_match_prompt(&PosterMatch {
        post: &post,
        body: "本文",
        poster_block: &block,
        week,
        rows: &match_rows(&apply_changes(&rows, &[])),
    });
    assert_eq!(prompt, include_str!("../testdata/poster_match_prompt.txt"));
    assert_eq!(
        poster_judge_body("自分の言葉\n\nQuoted post by A: 引用", &block),
        format!("自分の言葉\n\n{POSTER_BLOCK}\n\nQuoted post by A: 引用")
    );
    assert_eq!(
        poster_judge_body("自分の言葉", "BLOCK"),
        "自分の言葉\n\nBLOCK"
    );
}
