use std::collections::{BTreeMap, HashSet};

use serde::Deserialize;

use super::review::VideoReview;
use super::rules::Rules;
use super::{
    Classification, ClassificationSource, Decision, MIN_DECISION_CONFIDENCE, Signals, Type,
    VideoInput, classify, classify_video, classify_with_source, validate_video_reviews,
};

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
        assert_eq!(Type::from_code(kind.code()), Some(kind));
        assert_eq!(kind.code().parse(), Ok(kind));
    }
    assert_eq!(Type::from_code("Game"), None);
    assert_eq!(Type::News.label(), "뉴스/공지");
    assert_eq!(Type::Unknown.label(), "미분류");
    assert_eq!(Type::HorseRacing.code(), "horse_racing");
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
        assert_eq!(classify(topic, title), want, "{topic:?} / {title:?}");
    }
}

type TitleCase = (&'static str, &'static str, Type, ClassificationSource);

const TITLE_CASES: [TitleCase; 18] = [
    (
        "",
        "【Members Only】 yuru camp △ s1 ep.7-12 ゆるキャン",
        Type::Membership,
        ClassificationSource::Title,
    ),
    (
        "",
        "【member's only】we do be hanging out",
        Type::Membership,
        ClassificationSource::Title,
    ),
    (
        "",
        "【同時視聴】脳がとろける♡「ゼットンの甘々ASMR」みんなで観よ♩",
        Type::Watchalong,
        ClassificationSource::Title,
    ),
    (
        "",
        "【ウマ娘】有馬記念を勝ちたい！！",
        Type::Game,
        ClassificationSource::Title,
    ),
    (
        "",
        "【生誕祭】ウマ娘やる！",
        Type::Event,
        ClassificationSource::Title,
    ),
    (
        "",
        "【有馬記念】ウマ娘声優さんと予想する",
        Type::HorseRacing,
        ClassificationSource::Title,
    ),
    (
        "",
        "【NTE】Neverness to Evernessを遊ぶ",
        Type::Game,
        ClassificationSource::Title,
    ),
    (
        "",
        "NEXT CONTENT PLANNING",
        Type::Unknown,
        ClassificationSource::Unknown,
    ),
    (
        "",
        "【Portal2】協力するぞ！ #ポルーナ のポータル2！",
        Type::Game,
        ClassificationSource::Title,
    ),
    (
        "",
        "【Forza Horizon 6】夜のドライブ",
        Type::Game,
        ClassificationSource::Title,
    ),
    (
        "",
        "【RUSTY】",
        Type::Unknown,
        ClassificationSource::Unknown,
    ),
    (
        "",
        "【 RUST DAY2 】",
        Type::Game,
        ClassificationSource::Title,
    ),
    (
        "singing",
        "【雑談】",
        Type::Singing,
        ClassificationSource::Topic,
    ),
    (
        "endurance",
        "【雑談】",
        Type::Talk,
        ClassificationSource::Title,
    ),
    (
        "minecraft",
        "【Members Only】 yuru camp △ s1 ep.7-12 ゆるキャン",
        Type::Membership,
        ClassificationSource::Title,
    ),
    (
        "minecraft",
        "【Minecraft】雑談しながら整地",
        Type::Game,
        ClassificationSource::Topic,
    ),
    (
        "ark",
        "【ARK】打ち上げ&振り返り配信!",
        Type::Talk,
        ClassificationSource::Title,
    ),
    (
        "hololive_Dreams",
        "【#第1回ポカジャン王決定戦】hololive Dreams",
        Type::Event,
        ClassificationSource::Title,
    ),
];

#[test]
fn classifies_title_fallbacks_and_override_sources() {
    for (topic, title, want_kind, want_source) in TITLE_CASES {
        assert_eq!(
            classify_with_source(topic, title),
            Classification {
                kind: want_kind,
                source: want_source,
            },
            "{topic:?} / {title:?}"
        );
    }
}

struct PrecedenceCase {
    video_id: &'static str,
    channel_id: &'static str,
    topic_id: &'static str,
    title: &'static str,
    signals: Signals,
    kind: Type,
    source: ClassificationSource,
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
            source: ClassificationSource::Reviewed,
        },
        PrecedenceCase {
            video_id: REVIEWED_TALK_VIDEO_ID,
            channel_id: "UCOtherDifferentChannel00",
            topic_id: "",
            title: REVIEWED_TALK_TITLE,
            signals: Signals::default(),
            kind: Type::Unknown,
            source: ClassificationSource::Unknown,
        },
        PrecedenceCase {
            video_id: "raD2SDEffE8",
            channel_id: "UCzUNASdzI4PV5SlqtYwAkKQ",
            topic_id: "singing",
            title: "",
            signals: Signals::default(),
            kind: Type::Membership,
            source: ClassificationSource::Reviewed,
        },
    ]
}

fn signal_case(
    title: &'static str,
    signals: Signals,
    kind: Type,
    source: ClassificationSource,
) -> PrecedenceCase {
    PrecedenceCase {
        video_id: "00000000000",
        channel_id: "",
        topic_id: "",
        title,
        signals,
        kind,
        source,
    }
}

fn signal_cases() -> [PrecedenceCase; 4] {
    let low_conf = MIN_DECISION_CONFIDENCE - 0.01;
    let decided = |kind, confidence| Signals {
        player_members_only: false,
        decision: Some(Decision { kind, confidence }),
    };
    [
        signal_case(
            REVIEWED_TALK_TITLE,
            decided(Type::Talk, 0.8),
            Type::Talk,
            ClassificationSource::Gemini,
        ),
        signal_case(
            REVIEWED_TALK_TITLE,
            decided(Type::Talk, low_conf),
            Type::Unknown,
            ClassificationSource::Unknown,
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
            ClassificationSource::Player,
        ),
        signal_case(
            "【歌枠】",
            Signals {
                player_members_only: true,
                decision: None,
            },
            Type::Singing,
            ClassificationSource::Title,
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
            Classification {
                kind: case.kind,
                source: case.source,
            },
            "{} / {:?}",
            case.video_id,
            case.title,
        );
    }
}

#[test]
fn validates_video_review_constraints() {
    let valid = VideoReview {
        channel_id: REVIEWED_TALK_CHANNEL_ID.to_owned(),
        kind: "talk".to_owned(),
        reviewed_at: "2026-09-11T08:25:39Z".to_owned(),
        source_url: format!("https://www.youtube.com/watch?v={REVIEWED_TALK_VIDEO_ID}"),
        evidence_kind: "creator_tags".to_owned(),
        evidence: "creator tagged this video as free talk".to_owned(),
    };
    assert!(
        validate_video_reviews(&BTreeMap::from([(
            REVIEWED_TALK_VIDEO_ID.to_owned(),
            valid.clone()
        )]))
        .is_ok()
    );
    assert!(
        validate_video_reviews(&BTreeMap::from([("bad-id".to_owned(), valid.clone())])).is_err()
    );

    for mutate in [
        (|r: &mut VideoReview| r.channel_id.clear()) as fn(&mut VideoReview),
        |r| r.kind = "unknown".to_owned(),
        |r| r.kind = "unsupported".to_owned(),
        |r| r.reviewed_at = "yesterday".to_owned(),
        |r| r.source_url = "https://www.youtube.com/watch?v=00000000000".to_owned(),
        |r| r.evidence = " ".to_owned(),
        |r| r.evidence_kind.clear(),
    ] {
        let mut mutated = valid.clone();
        mutate(&mut mutated);
        assert!(
            validate_video_reviews(&BTreeMap::from([(
                REVIEWED_TALK_VIDEO_ID.to_owned(),
                mutated
            )]))
            .is_err()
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
            got.kind, want,
            "{}: {:?} / {:?}",
            case.video_id, case.topic_id, case.title
        );
    }
}
