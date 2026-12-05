use serde::Deserialize;

use super::{
    Host, Participant, display_name, find_subscription_host, identify, subscription_host,
    supports_hosts,
};

type Labeled = (&'static str, &'static str, &'static str);
type Role = (&'static str, &'static [&'static str], &'static str);
type Matched = (&'static str, &'static str, &'static str, bool);

const UNIT_B: &str = "UC3OH5FKQ3qtl4uRme_vZTgA";
const ACHRORA: &str = "UChpRPsAeSZn5DistGacR3iA";

#[derive(Deserialize)]
struct Corpus {
    cases: Vec<TitleCase>,
}

#[derive(Deserialize)]
struct TitleCase {
    unit: String,
    channel_id: String,
    video_id: String,
    title: String,
    hosts: Vec<String>,
    guests: Vec<String>,
}

fn ids(participants: &[Participant]) -> Vec<&str> {
    participants
        .iter()
        .map(|participant| participant.id)
        .collect()
}

fn label(channel_id: &str, title: &str) -> String {
    identify(channel_id, title).label()
}

fn assert_identified(case: &TitleCase) {
    let identity = identify(&case.channel_id, &case.title);
    assert_eq!(
        identity.unit.unwrap_or_default(),
        case.unit,
        "{}",
        case.title
    );
    assert_eq!(ids(&identity.hosts), case.hosts, "{}", case.title);
    assert_eq!(ids(&identity.guests), case.guests, "{}", case.title);
    let people = identity.hosts.iter().chain(&identity.guests);
    assert!(
        people
            .into_iter()
            .all(|person| !person.name.is_empty() && !person.evidence.is_empty())
    );
}

#[test]
fn the_captured_title_corpus_identifies_like_go() {
    let corpus: Corpus = serde_json::from_str(include_str!("testdata/title_corpus.json"))
        .expect("title corpus decodes");
    assert!(!corpus.cases.is_empty());
    let mut seen = std::collections::HashSet::new();
    for case in &corpus.cases {
        assert!(
            seen.insert(case.video_id.as_str()),
            "duplicate {}",
            case.video_id
        );
        assert_identified(case);
    }
}

const TITLE_LABELS: [Labeled; 42] = [
    (UNIT_B, "【 #UNIT_B / #宵凪ネオン 】", "네온"),
    (UNIT_B, "【 #UNIT_B / # 玲銘ミラ】", "미라"),
    (UNIT_B, "【 #UNIT_B / #清澄ライラ 】", "라이라"),
    (ACHRORA, "#さやな時間", "사야나"),
    (ACHRORA, "#りららだいびんぐ", "리라라"),
    (ACHRORA, "#ひなみ通信", "히나미"),
    (
        ACHRORA,
        "ストゼロを飲んだ瞬間世界が鮮やかになる女 #ACHRORA #きりとりらら",
        "리라라",
    ),
    (
        ACHRORA,
        "ポンデリングが言えない #ACHRORA #さやなカット",
        "사야나",
    ),
    (
        ACHRORA,
        "リスナーの髪が無くなっても大丈夫 #ACHRORA #ぴよつまみ",
        "히나미",
    ),
    (ACHRORA, "＃　ひなみ通信", "히나미"),
    (UNIT_B, "#玲銘ミ\u{200b}ラ", "미라"),
    (UNIT_B, "#玲銘ﾐﾗ", "미라"),
    (ACHRORA, "【#あさやなストレッチ夏】", "사야나"),
    (
        ACHRORA,
        "【#由比河ひなみ】#あさやなストレッチ夏 #墨汐さやな",
        "사야나 (게스트: 히나미)",
    ),
    (
        ACHRORA,
        "【#玲銘ミラ】#あさやなストレッチ夏 #墨汐さやな",
        "사야나 (게스트: 미라)",
    ),
    (ACHRORA, "#墨汐さやな × #琉海垣りらら", "리라라 / 사야나"),
    (ACHRORA, "【ひなみ視点】R.E.P.O.", "히나미"),
    (ACHRORA, "【初配信】さやなパート", "사야나"),
    (
        UNIT_B,
        "【ネオンの枠】収益化記念！歌枠リレー！【 #UNIT_B 】",
        "네온",
    ),
    (
        UNIT_B,
        "【ミラの枠】収益化記念！歌枠リレー！【 #UNIT_B 】",
        "미라",
    ),
    (
        UNIT_B,
        "【ライラの枠】収益化記念！歌枠リレー！【 #UNIT_B 】",
        "라이라",
    ),
    (
        ACHRORA,
        "【本人閲覧禁止】墨汐さやなと琉海垣りららにラブレターを書くので手伝ってください💌【#ひなみ通信】#ACHRORA #由比河ひなみ",
        "히나미",
    ),
    (
        UNIT_B,
        "清澄ライラと宵凪ネオンへ【 #UNIT_B / ＃ 玲銘ﾐﾗ 】",
        "미라",
    ),
    (
        UNIT_B,
        "ロキ / みきとP(cover)宵凪ネオン×清澄ライラ【歌ってみた】",
        "라이라 / 네온",
    ),
    (
        UNIT_B,
        "【#宵凪ネオン × #清澄ライラ】玲銘ミラに届け",
        "라이라 / 네온",
    ),
    (UNIT_B, "玲銘ミラ × #琉海垣りらら", "미라 (게스트: 리라라)"),
    (UNIT_B, "【カメラのミラの枠】", ""),
    (
        UNIT_B,
        "【延長戦】りらら×ミラのアソビ大全!!【 #UNIT_B / #ACHRORA 】",
        "미라 (게스트: 리라라)",
    ),
    (UNIT_B, "【りらら × ＃ ミラ】", "미라 (게스트: 리라라)"),
    (ACHRORA, "【りらら×ミラ】", "리라라 (게스트: 미라)"),
    (UNIT_B, "リズム天国ミラクルスターズ #宵凪ネオン", "네온"),
    (
        ACHRORA,
        "今日はひなみが一緒 #あさやなストレッチ夏",
        "사야나",
    ),
    (UNIT_B, "メンバーシップ解禁 #UNIT_B", ""),
    (ACHRORA, "?", ""),
    (UNIT_B, "ネオン ミラ ライラ PON", ""),
    (UNIT_B, "りらら x ミラ", ""),
    (UNIT_B, "りらら×ミラクル", ""),
    (UNIT_B, "そっくりらら×ミラ", ""),
    (UNIT_B, "#墨汐さやな", ""),
    ("UC_other", "#UNIT_B #玲銘ミラ", ""),
    ("", "#UNIT_B #玲銘ミラ", ""),
    (
        UNIT_B,
        "宵凪ネオン×清澄ライラの曲を弾く【#玲銘ミラ】",
        "미라",
    ),
];

#[test]
fn titles_label_their_hosts_and_guests() {
    for (channel_id, title, expected) in TITLE_LABELS {
        assert_eq!(label(channel_id, title), expected, "{title}");
    }
}

const BOUNDARY_LABELS: [Labeled; 8] = [
    (UNIT_B, "【カメラのミラの枠ミラの枠】", ""),
    (UNIT_B, "【カメラのミラの枠メン限ミラの枠】", ""),
    (UNIT_B, "カメラのミラの枠 【ミラの枠】", "미라"),
    (ACHRORA, "ひなみ視点メン限ひなみ視点", ""),
    (ACHRORA, "カメラひなみ視点 メン限ひなみ視点", "히나미"),
    (
        UNIT_B,
        "ロキ / みきとP(cover)#宵凪ネオン×清澄ライラ【歌ってみた】",
        "라이라 / 네온",
    ),
    (UNIT_B, "【清澄ライラ × #宵凪ネオン】", "라이라 / 네온"),
    (
        ACHRORA,
        "【#琉海垣りらら × 玲銘ミラ】アソビ大全",
        "리라라 (게스트: 미라)",
    ),
];

#[test]
fn repeated_tokens_and_mixed_tags_respect_title_boundaries() {
    for (channel_id, title, expected) in BOUNDARY_LABELS {
        assert_eq!(label(channel_id, title), expected, "{title}");
    }
}

const MEMBERSHIP_ROLES: [Role; 8] = [
    (
        "【BOMBANANA!】🐣メン限ひなみ視点🐣焦るとすぐ聞か猿になっちゃいます🙉☁\u{fe0f} #ACHRORA #ACHRORAコラボ",
        &["yuikawa-hinami"],
        "아크로라 · 히나미",
    ),
    (
        "【BOMBANANA!】🖤メン限さやな視点🖤今日は名前、間違えません😉 #ACHRORA #ACHRORAコラボ",
        &["sumishio-sayana"],
        "아크로라 · 사야나",
    ),
    (
        "【BOMBANANA!】🖤メン限さやな視点🖤猿になっても強いです😉 #ACHRORA #ACHRORAコラボ",
        &["sumishio-sayana"],
        "아크로라 · 사야나",
    ),
    (
        "【BOMBANANA!】🐳メン限りらら視点🐳あくろらの絆見せつけます💪 #ACHRORA #ACHRORAコラボ",
        &["rumigaki-rirara"],
        "아크로라 · 리라라",
    ),
    (
        "🐣ﾒﾝ限ひなみ視点🐣",
        &["yuikawa-hinami"],
        "아크로라 · 히나미",
    ),
    (
        "【BOMBANANA!】活動開始から3か月‼\u{fe0f}友情崩壊の危機…⁉\u{fe0f}🙈🙊🙉#ACHRORA #ACHRORAコラボ【#9月のあくろら観測会議】",
        &[],
        "아크로라",
    ),
    ("ラーメン限ひなみ視点", &[], "아크로라"),
    ("メン限ひなみ雑談", &[], "아크로라"),
];

#[test]
fn membership_prefixed_roles_name_the_host() {
    for (title, hosts, display) in MEMBERSHIP_ROLES {
        let identity = identify(ACHRORA, title);
        assert_eq!(ids(&identity.hosts), hosts, "{title}");
        assert_eq!(identity.guests, Vec::<Participant>::new(), "{title}");
        assert_eq!(display_name(ACHRORA, title, "아크로라"), display, "{title}");
    }
}

#[test]
fn explicit_host_evidence_excludes_mentioned_guests() {
    let identity = identify(UNIT_B, "墨汐さやなと清澄ライラへ【#玲銘ミラ】");
    assert_eq!(ids(&identity.hosts), ["reimei-mira"]);
    assert_eq!(identity.guests, Vec::<Participant>::new());
    assert_eq!(identity.hosts[0].evidence, ["玲銘ミラ"]);
}

#[test]
fn display_names_join_the_channel_and_the_label() {
    assert_eq!(display_name(UNIT_B, "#玲銘ミラ", "유닛 B"), "유닛 B · 미라");
    assert_eq!(display_name(UNIT_B, "?", "유닛 B"), "유닛 B");
    assert_eq!(
        display_name("UC_other", "#玲銘ミラ", "다른 채널"),
        "다른 채널"
    );
    assert_eq!(display_name(UNIT_B, "#玲銘ミラ", ""), "미라");
}

#[test]
fn only_unit_b_members_on_the_unit_b_channel_are_subscription_hosts() {
    assert!(supports_hosts(UNIT_B));
    assert!(!supports_hosts(ACHRORA));
    assert_eq!(
        subscription_host(UNIT_B, "kiyosumi-lyra"),
        Some(Host {
            id: "kiyosumi-lyra",
            display_name: "라이라[유닛b]".to_owned(),
        })
    );
    for (channel, host) in [
        (UNIT_B, "rumigaki-rirara"),
        (ACHRORA, "rumigaki-rirara"),
        (ACHRORA, "kiyosumi-lyra"),
        (UNIT_B, ""),
    ] {
        assert_eq!(subscription_host(channel, host), None, "{channel} {host}");
    }
}

#[test]
fn subscription_hosts_are_found_by_any_of_their_names() {
    let mira = Host {
        id: "reimei-mira",
        display_name: "미라[유닛b]".to_owned(),
    };
    for query in [
        "미라",
        "유닛 B 미라",
        "UNIT B ミラ",
        "玲銘ミラ",
        "reimei-mira",
        "玲銘ﾐﾗ",
    ] {
        assert_eq!(
            find_subscription_host(query),
            Some((UNIT_B, mira.clone())),
            "{query}"
        );
    }
    for query in [
        "",
        "유닛 B",
        "네온 미라",
        "ミラクル",
        "히나미",
        "유닛 B 히나미",
    ] {
        assert_eq!(find_subscription_host(query), None, "{query}");
    }
}

const SUBSCRIPTION_MATCHES: [Matched; 15] = [
    (UNIT_B, "#宵凪ネオン", "", true),
    (UNIT_B, "#玲銘ミラ", "reimei-mira", true),
    (UNIT_B, "#宵凪ネオン", "reimei-mira", false),
    (UNIT_B, "#宵凪ネオン #玲銘ミラ", "reimei-mira", true),
    (UNIT_B, "【#宵凪ネオン × 玲銘ミラ】", "reimei-mira", true),
    (UNIT_B, "メンバーシップ解禁 #UNIT_B", "kiyosumi-lyra", true),
    (UNIT_B, "", "yoinagi-neon", true),
    (UNIT_B, "#墨汐さやな", "yoinagi-neon", true),
    (UNIT_B, "りらら×ミラ", "kiyosumi-lyra", false),
    (UNIT_B, "清澄ライラへ【#玲銘ミラ】", "kiyosumi-lyra", false),
    (UNIT_B, "清澄ライラへ【#玲銘ミラ】", "reimei-mira", true),
    (UNIT_B, "【ミラの枠】歌枠リレー！", "reimei-mira", true),
    (UNIT_B, "【ミラの枠】歌枠リレー！", "yoinagi-neon", false),
    (UNIT_B, "", "unknown-person", false),
    (ACHRORA, "", "reimei-mira", false),
];

#[test]
fn subscriptions_match_identified_hosts() {
    for (channel_id, title, host, expected) in SUBSCRIPTION_MATCHES {
        assert_eq!(
            identify(channel_id, title).matches_subscription(host),
            expected,
            "{title} {host}"
        );
    }
}
