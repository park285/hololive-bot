use std::collections::{BTreeMap, HashSet};

use hololive_api_shared::broadcasttype::MIN_DECISION_CONFIDENCE;
use hololive_shared::rfc3339::Timestamp;
use serde::Deserialize;

use super::classify::classify_text;
use super::rules::{RULES_JSON, RawGameTagRules, RawTitleRule, Rules};
use super::{
    Decision, Signals, Type, VideoInput, classify_video, classify_video_with_min_confidence,
};
use crate::thumbnails::is_valid_youtube_video_id;

const CORPUS_JSON: &str = include_str!("corpus.json");

const REVIEWED_TALK_VIDEO_ID: &str = "JstSA5yRsj8";
const REVIEWED_TALK_CHANNEL_ID: &str = "UCOyYb1c43VlX9rc_lT6NKQw";
const REVIEWED_TALK_TITLE: &str = "Prisuners, hello";

#[derive(Deserialize)]
struct Corpus {
    cases: Vec<CorpusCase>,
}

#[derive(Deserialize)]
struct CorpusCase {
    video_id: String,
    channel_id: String,
    topic_id: String,
    title: String,
    expected_type: String,
}

#[test]
fn parse_normalizes_width_case_hash_and_spaces() {
    for (raw, want) in [
        ("게임", Type::Game),
        ("#게임", Type::Game),
        ("ｇａｍｅ", Type::Game),
        ("ＡＳＭＲ", Type::Asmr),
        ("Watch Party", Type::Watchalong),
        ("＃競馬", Type::HorseRacing),
        ("  KARAOKE ", Type::Singing),
        ("미분류", Type::Unknown),
    ] {
        assert_eq!(raw.parse(), Ok(want), "{raw}");
    }
}

#[test]
fn parse_rejects_unknown_and_bare_member_korean() {
    assert!("정체불명".parse::<Type>().is_err());
    assert!("멤버".parse::<Type>().is_err());
    assert!(!Type::is_alias(""));
}

#[test]
fn codes_round_trip_and_labels_match_go() {
    for kind in Type::ALL {
        assert_eq!(Type::from_code(kind.into_str()), Some(kind));
        assert_eq!(kind.into_str().parse(), Ok(kind));
    }
    assert_eq!(Type::from_code("Game"), None);
    assert_eq!(Type::News.label(), "뉴스/공지");
    assert_eq!(Type::Unknown.label(), "미분류");
    assert_eq!(Type::HorseRacing.into_str(), "horse_racing");
}

#[test]
fn json_names_are_the_codes() {
    let parse = |code: &str| serde_json::from_value::<Type>(code.into()).ok();
    for kind in Type::ALL {
        assert_eq!(parse(kind.into_str()), Some(kind));
    }
    assert_eq!(parse("unsupported"), None);
}

#[test]
fn rule_order_is_pinned() {
    let rules = Rules::embedded();
    let got_strong: Vec<Type> = rules.title.iter().map(|rule| rule.kind).collect();
    assert_eq!(
        got_strong,
        [
            Type::Membership,
            Type::Watchalong,
            Type::Singing,
            Type::News,
            Type::Asmr,
            Type::HorseRacing,
            Type::Event,
            Type::Event,
            Type::News,
            Type::Talk,
        ]
    );
    let got_generic: Vec<Type> = rules.generic.iter().map(|rule| rule.kind).collect();
    assert_eq!(
        got_generic,
        [
            Type::Game,
            Type::Event,
            Type::Singing,
            Type::Talk,
            Type::Other,
            Type::News,
        ]
    );
}

#[test]
fn classifies_observed_topics_and_ambiguous_topic_fallbacks() {
    for (topic, title, want) in [
        ("Forza", "", Type::Game),
        ("News_Show", "", Type::News),
        ("membersonly", "", Type::Membership),
        ("Vlog", "", Type::Other),
        ("Outfit_Reveal", "", Type::Event),
        ("Musical_Instrument", "", Type::Singing),
        ("Puyo_Puyo_Tetris", "", Type::Game),
        ("Co-Working_&_Studying", "", Type::Other),
        ("Hololive_Dreams", "", Type::Game),
        ("Horse_Racing", "", Type::HorseRacing),
        (
            "announce",
            "【緊急ゲリラ】ガチャガチャ屋さんの店長になりました【Gacha Capsule Shop Simulator - Akihabara】",
            Type::Game,
        ),
        (
            "drawing",
            "【めっちゃカメレオン】自分を塗って景色に溶け込むお絵描きかくれんぼゲーム!",
            Type::Game,
        ),
        ("endurance", "【めっちゃカメレオン】参加型", Type::Game),
        ("morning", "【雑談】朝のんびり話す", Type::Talk),
        ("morning", "【緊急ゲリラ】ありがとう", Type::Unknown),
    ] {
        assert_eq!(classify_text(topic, title), want, "{topic:?} / {title:?}");
    }
}

type TitleCase = (&'static str, &'static str, Type);

const TITLE_CASES: [TitleCase; 18] = [
    (
        "",
        "【Members Only】 yuru camp △ s1 ep.7-12 ゆるキャン",
        Type::Membership,
    ),
    (
        "",
        "【member's only】we do be hanging out",
        Type::Membership,
    ),
    (
        "",
        "【同時視聴】脳がとろける♡「ゼットンの甘々ASMR」みんなで観よ♩",
        Type::Watchalong,
    ),
    ("", "【ウマ娘】有馬記念を勝ちたい！！", Type::Game),
    ("", "【生誕祭】ウマ娘やる！", Type::Event),
    (
        "",
        "【有馬記念】ウマ娘声優さんと予想する",
        Type::HorseRacing,
    ),
    ("", "【NTE】Neverness to Evernessを遊ぶ", Type::Game),
    ("", "NEXT CONTENT PLANNING", Type::Unknown),
    (
        "",
        "【Portal2】協力するぞ！ #ポルーナ のポータル2！",
        Type::Game,
    ),
    ("", "【Forza Horizon 6】夜のドライブ", Type::Game),
    ("", "【RUSTY】", Type::Unknown),
    ("", "【 RUST DAY2 】", Type::Game),
    ("singing", "【雑談】", Type::Singing),
    ("endurance", "【雑談】", Type::Talk),
    (
        "minecraft",
        "【Members Only】 yuru camp △ s1 ep.7-12 ゆるキャン",
        Type::Membership,
    ),
    ("minecraft", "【Minecraft】雑談しながら整地", Type::Game),
    ("ark", "【ARK】打ち上げ&振り返り配信!", Type::Talk),
    (
        "hololive_Dreams",
        "【#第1回ポカジャン王決定戦】hololive Dreams",
        Type::Event,
    ),
];

#[test]
fn classifies_title_fallbacks_and_overrides() {
    for (topic, title, want) in TITLE_CASES {
        assert_eq!(classify_text(topic, title), want, "{topic:?} / {title:?}");
    }
}

struct PrecedenceCase {
    video_id: &'static str,
    channel_id: &'static str,
    topic_id: &'static str,
    title: &'static str,
    signals: Signals,
    kind: Type,
}

fn review_cases() -> [PrecedenceCase; 3] {
    [
        PrecedenceCase {
            video_id: REVIEWED_TALK_VIDEO_ID,
            channel_id: REVIEWED_TALK_CHANNEL_ID,
            topic_id: "",
            title: REVIEWED_TALK_TITLE,
            signals: Signals::default(),
            kind: Type::Talk,
        },
        PrecedenceCase {
            video_id: REVIEWED_TALK_VIDEO_ID,
            channel_id: "UCOtherDifferentChannel00",
            topic_id: "",
            title: REVIEWED_TALK_TITLE,
            signals: Signals::default(),
            kind: Type::Unknown,
        },
        PrecedenceCase {
            video_id: "raD2SDEffE8",
            channel_id: "UCzUNASdzI4PV5SlqtYwAkKQ",
            topic_id: "singing",
            title: "",
            signals: Signals::default(),
            kind: Type::Membership,
        },
    ]
}

fn signal_case(title: &'static str, signals: Signals, kind: Type) -> PrecedenceCase {
    PrecedenceCase {
        video_id: "00000000000",
        channel_id: "",
        topic_id: "",
        title,
        signals,
        kind,
    }
}

fn signal_cases() -> [PrecedenceCase; 4] {
    let low_conf = MIN_DECISION_CONFIDENCE - 0.01;
    let decided = |kind, confidence| Signals {
        player_members_only: false,
        decision: Some(Decision { kind, confidence }),
    };
    [
        signal_case(REVIEWED_TALK_TITLE, decided(Type::Talk, 0.8), Type::Talk),
        signal_case(
            REVIEWED_TALK_TITLE,
            decided(Type::Talk, low_conf),
            Type::Unknown,
        ),
        signal_case(
            REVIEWED_TALK_TITLE,
            Signals {
                player_members_only: true,
                decision: Some(Decision {
                    kind: Type::Talk,
                    confidence: 0.99,
                }),
            },
            Type::Membership,
        ),
        signal_case(
            "【歌枠】",
            Signals {
                player_members_only: true,
                decision: None,
            },
            Type::Singing,
        ),
    ]
}

#[test]
fn classifies_video_with_review_and_signal_precedence() {
    for case in review_cases().into_iter().chain(signal_cases()) {
        assert_eq!(
            classify_video(
                VideoInput {
                    video_id: case.video_id,
                    channel_id: case.channel_id,
                    topic_id: case.topic_id,
                    title: case.title,
                },
                case.signals,
            ),
            case.kind,
            "{} / {:?}",
            case.video_id,
            case.title,
        );
    }
}

#[test]
fn classifies_video_decision_confidence_boundaries_and_custom_threshold() {
    let input = VideoInput {
        video_id: "00000000000",
        channel_id: "",
        topic_id: "",
        title: REVIEWED_TALK_TITLE,
    };
    let decided = |confidence| Signals {
        player_members_only: false,
        decision: Some(Decision {
            kind: Type::Talk,
            confidence,
        }),
    };
    for (signals, expected) in [
        (Signals::default(), Type::Unknown),
        (decided(0.299), Type::Unknown),
        (decided(0.300), Type::Talk),
        (decided(0.301), Type::Talk),
    ] {
        assert_eq!(classify_video(input, signals), expected, "{signals:?}");
    }
    assert_eq!(
        classify_video_with_min_confidence(input, decided(0.400), 0.5),
        Type::Unknown
    );
    assert_eq!(
        classify_video_with_min_confidence(input, decided(0.500), 0.5),
        Type::Talk
    );
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrictRules {
    version: String,
    source_notes: Vec<String>,
    topics: BTreeMap<String, Type>,
    title_rules: Vec<RawTitleRule>,
    generic_title_rules: Vec<RawTitleRule>,
    game_title_tag: RawGameTagRules,
    reviewed_videos: BTreeMap<String, VideoReview>,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct VideoReview {
    channel_id: String,
    #[serde(rename = "type")]
    kind: Type,
    reviewed_at: String,
    source_url: String,
    evidence_kind: String,
    evidence: String,
}

fn validate_review(video_id: &str, review: &VideoReview) -> Result<(), &'static str> {
    let source_url = format!("https://www.youtube.com/watch?v={video_id}");
    let checks = [
        (
            is_valid_youtube_video_id(video_id) && video_id == video_id.trim(),
            "video ID",
        ),
        (
            review.channel_id.len() == 24 && review.channel_id.starts_with("UC"),
            "channel ID",
        ),
        (review.kind != Type::Unknown, "type"),
        (
            review.reviewed_at.parse::<Timestamp>().is_ok(),
            "review time",
        ),
        (review.source_url == source_url, "source URL"),
        (!review.evidence_kind.trim().is_empty(), "evidence kind"),
        (!review.evidence.trim().is_empty(), "evidence"),
    ];
    match checks.into_iter().find(|(valid, _)| !valid) {
        Some((_, field)) => Err(field),
        None => Ok(()),
    }
}

fn strict_rules() -> StrictRules {
    serde_json::from_str(RULES_JSON).expect("strict rules")
}

#[test]
fn embedded_rules_have_a_version_and_no_empty_section_or_rule() {
    let rules = strict_rules();
    assert_ne!(rules.version.trim(), "");
    let sections = [
        rules.source_notes.len(),
        rules.topics.len(),
        rules.game_title_tag.contains.len(),
        rules.reviewed_videos.len(),
    ];
    assert!(!sections.contains(&0), "{sections:?}");
    for rule in rules.title_rules.iter().chain(&rules.generic_title_rules) {
        assert!(!rule.keywords.is_empty() || !rule.exact_tags.is_empty());
    }
}

#[test]
fn every_embedded_review_is_valid() {
    for (video_id, review) in &strict_rules().reviewed_videos {
        assert_eq!(validate_review(video_id, review), Ok(()), "{video_id}");
    }
}

type ReviewMutation = (fn(&mut VideoReview), &'static str);

#[test]
fn validates_video_review_constraints() {
    let valid = VideoReview {
        channel_id: REVIEWED_TALK_CHANNEL_ID.to_owned(),
        kind: Type::Talk,
        reviewed_at: "2026-09-11T08:25:39Z".to_owned(),
        source_url: format!("https://www.youtube.com/watch?v={REVIEWED_TALK_VIDEO_ID}"),
        evidence_kind: "creator_tags".to_owned(),
        evidence: "creator tagged this video as free talk".to_owned(),
    };
    assert_eq!(validate_review(REVIEWED_TALK_VIDEO_ID, &valid), Ok(()));
    for video_id in ["bad-id", " JstSA5yRsj8"] {
        assert_eq!(validate_review(video_id, &valid), Err("video ID"));
    }

    let mutations: [ReviewMutation; 6] = [
        (|r| r.channel_id.clear(), "channel ID"),
        (|r| r.kind = Type::Unknown, "type"),
        (|r| r.reviewed_at = "yesterday".to_owned(), "review time"),
        (
            |r| r.source_url = "https://www.youtube.com/watch?v=00000000000".to_owned(),
            "source URL",
        ),
        (|r| r.evidence_kind.clear(), "evidence kind"),
        (|r| r.evidence = " ".to_owned(), "evidence"),
    ];
    for (mutate, field) in mutations {
        let mut mutated = valid.clone();
        mutate(&mut mutated);
        assert_eq!(
            validate_review(REVIEWED_TALK_VIDEO_ID, &mutated),
            Err(field)
        );
    }
}

#[test]
fn classifies_full_go_corpus_identically() {
    let corpus: Corpus = serde_json::from_str(CORPUS_JSON).expect("decode corpus");
    assert!(!corpus.cases.is_empty());
    let mut seen = HashSet::with_capacity(corpus.cases.len());
    for case in &corpus.cases {
        assert_ne!(case.video_id, "");
        assert!(seen.insert(case.video_id.as_str()), "{}", case.video_id);
        let want = Type::from_code(&case.expected_type).expect("valid expected type");
        let got = classify_video(
            VideoInput {
                video_id: &case.video_id,
                channel_id: &case.channel_id,
                topic_id: &case.topic_id,
                title: &case.title,
            },
            Signals::default(),
        );
        assert_eq!(
            got, want,
            "{}: {:?} / {:?}",
            case.video_id, case.topic_id, case.title
        );
    }
}
