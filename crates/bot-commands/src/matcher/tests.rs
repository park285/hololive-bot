use std::sync::Arc;

use hololive_store::member::{Aliases, Member, Roster};

use super::snapshot::Snapshot;
use super::*;

fn member(id: i32, channel_id: &str, name: &str) -> Member {
    Member {
        id,
        channel_id: channel_id.to_owned(),
        name: name.to_owned(),
        ..Member::default()
    }
}

fn snapshot(members: Vec<Member>) -> Snapshot {
    Snapshot::new(Arc::new(Roster::new(members)))
}

fn in_unit(mut member: Member, unit: &str) -> Member {
    member.units = vec![unit.to_owned()];
    member
}

fn group_roster() -> Snapshot {
    let graduated = |mut member: Member| {
        member.is_graduated = true;
        member
    };
    let mut asobi = in_unit(
        member(27, "ch-asobi", "ASOBI★MAWARI-TAI!"),
        "ASOBI★MAWARI-TAI!",
    );
    asobi.aliases.ko = vec!["아소비".to_owned()];
    let mut miko = in_unit(member(37, "ch-miko", "Sakura Miko"), "홀로라이브 0기생");
    miko.name_ko = "사쿠라 미코".to_owned();
    let mut niko = in_unit(member(51, "ch-niko", ""), "FLOW GLOW");
    niko.name_ja = "虎金妃笑虎".to_owned();
    let mut devis = member(90, "ch-devis-regloss", "DEV_IS ReGLOSS");
    devis.aliases = Aliases {
        ko: vec!["리글로스".to_owned()],
        ja: vec!["ReGLOSS".to_owned()],
    };
    snapshot(vec![
        in_unit(member(40, "ch-ao", "Hiodoshi Ao"), "ReGLOSS"),
        in_unit(member(39, "ch-kanade", "Otonose Kanade"), "ReGLOSS"),
        graduated(in_unit(member(41, "ch-old", "Graduated"), "ReGLOSS")),
        in_unit(member(50, "ch-riona", "Isaki Riona"), "FLOW GLOW"),
        niko,
        asobi,
        in_unit(member(61, "ch-kyoko", "Hyakuto Kyoko"), "ASOBI★MAWARI-TAI!"),
        in_unit(member(70, "ch-sayaka", "Hanazono Sayaka"), "holoAN"),
        graduated(in_unit(
            member(80, "ch-shion", "Murasaki Shion"),
            "홀로라이브 2기생",
        )),
        miko,
        devis,
        member(91, "ch-holoan-room", "holoAN"),
    ])
}

type GroupCase = (&'static str, &'static str, &'static [i32]);

#[test]
fn group_index_keeps_first_spelling_and_first_active_member_per_channel() {
    let mut graduated = in_unit(member(10, "old", "old"), "Flow-Glow");
    graduated.is_graduated = true;
    let mut repeated = in_unit(member(5, "ch", "first"), "Flow Glow");
    repeated.units.push("FLOW_GLOW".into());
    let roster = snapshot(vec![
        in_unit(member(0, "", "invalid"), "FLOW_GLOW"),
        graduated,
        repeated,
        in_unit(member(1, "ch", "duplicate"), "flowglow"),
        member(2, "by-name", "Flow-Glow"),
    ]);
    let found = group::find(&roster, "flowglow").expect("unit");
    assert_eq!(found.name, "Flow-Glow");
    assert_eq!(found.channel_ids(), ["by-name", "ch"]);
    assert_eq!(found.members[1].id, 5);
    assert!(group::find(&roster, "missing").is_none());
}

#[test]
fn find_group_resolves_units_and_aliases() {
    let snapshot = group_roster();
    let cases: [GroupCase; 12] = [
        ("리글로스", "ReGLOSS", &[39, 40, 90]),
        ("ReGLOSS", "ReGLOSS", &[39, 40, 90]),
        ("flow glow", "FLOW GLOW", &[50, 51]),
        ("FLOWGLOW", "FLOW GLOW", &[50, 51]),
        ("아소비", "ASOBI★MAWARI-TAI!", &[27, 61]),
        ("holoan", "holoAN", &[70, 91]),
        ("0기생", "홀로라이브 0기생", &[37]),
        ("2기생", "", &[]),
        ("저스티스", "", &[]),
        ("미코", "", &[]),
        ("사쿠라 미코", "", &[]),
        ("  ", "", &[]),
    ];
    for (query, name, ids) in cases {
        let found = group::target(query).and_then(|target| group::find(&snapshot, &target));
        let got = found.map_or((String::new(), Vec::new()), |group| {
            (
                group.name,
                group.members.iter().map(|member| member.id).collect(),
            )
        });
        assert_eq!(got, (name.to_owned(), ids.to_vec()), "{query}");
    }
    let flow = group::target("flow glow")
        .and_then(|target| group::find(&snapshot, &target))
        .expect("flow glow");
    let names: Vec<&str> = flow
        .members
        .iter()
        .map(|member| member.name.as_str())
        .collect();
    assert_eq!(names, ["Isaki Riona", "虎金妃笑虎"]);
}

#[test]
fn parse_name_with_org_matches_go_table() {
    let cases = [
        ("미코", "미코", None),
        ("미코 (Hololive)", "미코", Some("Hololive")),
        ("미코 (Nijisanji)", "미코", Some("Nijisanji")),
        ("치호 (VSPO)", "치호", Some("VSPO")),
        ("사쿠나 (Indie)", "사쿠나", Some("Independents")),
        ("미코  (Hololive) ", "미코", Some("Hololive")),
        ("사쿠라 미코 (Hololive)", "사쿠라 미코", Some("Hololive")),
        ("", "", None),
    ];
    for (input, name, org) in cases {
        let (got_name, got_org) = parse_name_with_org(input);
        assert_eq!((got_name, got_org.as_deref()), (name, org), "{input}");
    }
}

#[test]
fn normalize_suffix_and_key() {
    assert_eq!(normalize_suffix("  후부짱 "), "후부");
    assert_eq!(normalize_suffix("미코쨩"), "미코");
    assert_eq!(normalize_suffix("스이세이"), "스이세이");
    assert_eq!(normalize_key(" ASOBI★MAWARI-TAI! "), "asobi★mawaritai");
    assert_eq!(normalize_key("Hoshi・Machi'ー—_."), "hoshimachi");
}

fn search_roster() -> Snapshot {
    let mut miko = member(1, "UC_miko", "Sakura Miko");
    miko.name_ko = "사쿠라 미코".to_owned();
    miko.short_korean_name = "미코".to_owned();
    miko.aliases.ko = vec!["미꼬".to_owned()];
    let mut other_miko = member(2, "UC_other_miko", "Sakura Miko");
    other_miko.org = "Independents".to_owned();
    let mut shared_indie = member(3, "UC_shared_indie", "Shared");
    shared_indie.org = "VSpo".to_owned();
    shared_indie.aliases.ko = vec!["공유".to_owned()];
    let mut shared_holo = member(4, "UC_shared_holo", "Shared Holo");
    shared_holo.aliases.ko = vec!["공유".to_owned()];
    let mut japanese = member(5, "UC_ja", "");
    japanese.name_ja = "かなた".to_owned();
    snapshot(vec![
        miko,
        other_miko,
        shared_indie,
        shared_holo,
        japanese,
        member(6, "UC_bare", ""),
    ])
}

#[test]
fn best_match_follows_strategy_order_and_prefers_hololive() {
    let snapshot = search_roster();
    let channel =
        |query| best_match(&snapshot, query).map(|channel| (channel.id, channel.name, channel.org));
    let found =
        |id: &str, name: &str| Some((id.to_owned(), name.to_owned(), "Hololive".to_owned()));
    assert_eq!(channel("미꼬짱"), found("UC_miko", "미코"));
    assert_eq!(channel("공유"), found("UC_shared_holo", "Shared Holo"));
    assert_eq!(channel("sakura"), found("UC_miko", "미코"));
    assert_eq!(channel("かなた"), found("UC_ja", "かなた"));
    assert_eq!(channel("uc_bare"), found("UC_bare", "UC_bare"));
    assert_eq!(channel("없는 이름"), None);
}

#[test]
fn member_profile_reports_ambiguity_without_org() {
    let snapshot = search_roster();
    let Lookup::Ambiguous(candidates) = member_profile(&snapshot, "Sakura Miko") else {
        panic!("expected ambiguity");
    };
    let ids: Vec<i32> = candidates.iter().map(|member| member.id).collect();
    assert_eq!(ids, [1, 2]);
    let id = |query| match member_profile(&snapshot, query) {
        Lookup::Found(member) => Some(member.id),
        Lookup::Ambiguous(_) | Lookup::NotFound => None,
    };
    assert_eq!(id("Sakura Miko (Indie)"), Some(2));
    assert_eq!(id("Sakura Miko (Hololive)"), Some(1));
    assert_eq!(id("미코"), Some(1));
    assert_eq!(id("없는 이름"), None);
    let Lookup::Found(japanese) = member_profile(&snapshot, "かなた") else {
        panic!("expected japanese-only member");
    };
    assert_eq!(japanese.name, "かなた");
}

#[test]
fn an_alias_shared_outside_hololive_is_ambiguous() {
    let mut first = member(1, "UC_first", "First");
    first.org = "VSpo".to_owned();
    first.aliases.ko = vec!["동명".to_owned()];
    let mut second = member(2, "UC_second", "Second");
    second.org = "Independents".to_owned();
    second.aliases.ko = vec!["동명".to_owned()];
    let snapshot = snapshot(vec![first, second]);
    let Lookup::Ambiguous(candidates) = member_profile(&snapshot, "동명") else {
        panic!("expected ambiguity");
    };
    let ids: Vec<i32> = candidates.iter().map(|member| member.id).collect();
    assert_eq!(ids, [1, 2]);
    let Lookup::Found(member) = member_profile(&snapshot, "동명 (independents)") else {
        panic!("an org settles the alias");
    };
    assert_eq!(member.id, 2);
    let Lookup::Found(member) = member_profile(&snapshot, "동명 (indie)") else {
        panic!("the indie shorthand ignores case");
    };
    assert_eq!(member.id, 2);
}

#[test]
fn a_partial_match_shared_by_several_members_is_ambiguous() {
    let mut first = member(1, "UC_first", "First");
    first.org = "VSpo".to_owned();
    first.aliases.ko = vec!["동명".to_owned()];
    let mut second = member(2, "UC_second", "Second");
    second.org = "Independents".to_owned();
    second.aliases.ko = vec!["동명".to_owned()];
    let mut third = member(3, "UC_third", "Third");
    third.aliases.ko = vec!["단독".to_owned()];
    let snapshot = snapshot(vec![first, second, third]);
    let Lookup::Ambiguous(candidates) = member_profile(&snapshot, "동명 abc") else {
        panic!("expected ambiguity");
    };
    let ids: Vec<i32> = candidates.iter().map(|member| member.id).collect();
    assert_eq!(ids, [1, 2]);
    let Lookup::Found(member) = member_profile(&snapshot, "단독 abc") else {
        panic!("a single partial match is found");
    };
    assert_eq!(member.id, 3);
}

#[test]
fn a_broad_partial_match_lists_a_bounded_number_of_candidates() {
    let members = (1..=12)
        .map(|id| {
            let mut entry = member(id, &format!("UC_{id}"), &format!("Member{id}"));
            entry.org = "VSpo".to_owned();
            entry.aliases.ko = vec![format!("공통{id}")];
            entry
        })
        .collect();
    let snapshot = snapshot(members);
    let Lookup::Ambiguous(candidates) = member_profile(&snapshot, "공통") else {
        panic!("expected ambiguity");
    };
    let ids: Vec<i32> = candidates.iter().map(|member| member.id).collect();
    assert_eq!(ids, (1..=10).collect::<Vec<_>>());
}

#[test]
fn an_explicit_org_limits_every_fallback() {
    let snapshot = search_roster();
    let id = |query| match member_profile(&snapshot, query) {
        Lookup::Found(member) => Some(member.id),
        Lookup::Ambiguous(_) | Lookup::NotFound => None,
    };
    assert_eq!(id("Sakura Miko (VSpo)"), None);
    assert_eq!(id("미코 (Hololive)"), Some(1));
    assert_eq!(id("미코 (Independents)"), None);
    assert_eq!(id("미코 (hololive)"), Some(1));
    assert_eq!(id("Sakura Miko (HOLOLIVE)"), Some(1));
    assert_eq!(id("공유"), Some(4));
    assert_eq!(id("공유 (VSpo)"), Some(3));
}

#[test]
fn display_names_use_first_member_of_channel() {
    let mut first = member(2, "UC_dup", "Second");
    first.short_korean_name = "둘".to_owned();
    let snapshot = snapshot(vec![
        first,
        member(1, "UC_dup", "First"),
        member(3, "UC_x", "X"),
    ]);
    let names = display_names(&snapshot, &["UC_dup".to_owned(), "UC_missing".to_owned()]);
    assert_eq!(names.len(), 1);
    assert_eq!(names["UC_dup"], "둘");
}
