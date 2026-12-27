use super::*;

fn member(id: i32, channel_id: &str, name: &str) -> Member {
    Member {
        id,
        channel_id: channel_id.to_owned(),
        name: name.to_owned(),
        ..Member::default()
    }
}

fn roster() -> Roster {
    let mut miko = member(2, "UC_miko", "Sakura Miko");
    miko.name_ko = "사쿠라 미코".to_owned();
    miko.short_korean_name = "미코".to_owned();
    miko.aliases.ja = vec!["みこち".to_owned()];
    let mut duplicate = member(1, "UC_miko", "Miko Duplicate");
    duplicate.name_ko = "중복 미코".to_owned();
    let mut pekora = member(3, "UC_peko", "Usada Pekora");
    pekora.aliases.ko = vec!["페코".to_owned(), "공유".to_owned()];
    let mut shared = member(4, "UC_other", "Other");
    shared.aliases.ko = vec!["공유".to_owned()];
    Roster::new(vec![
        miko,
        duplicate,
        pekora,
        shared,
        member(5, "", "No Channel"),
    ])
}

#[test]
fn channel_representative_is_lowest_id_and_order_is_kept() {
    let roster = roster();
    assert_eq!(roster.find("UC_miko").map(|member| member.id), Some(1));
    let ids: Vec<i32> = roster.members().iter().map(|member| member.id).collect();
    assert_eq!(ids, [2, 1, 3, 4, 5]);
    assert!(roster.find("").is_none());
}

#[test]
fn resolve_requires_a_single_channel_after_normalizing() {
    let roster = roster();
    assert_eq!(roster.resolve("  SAKURA miko "), Some("UC_miko"));
    assert_eq!(roster.resolve("みこち"), Some("UC_miko"));
    assert_eq!(roster.resolve("공유"), None);
    assert_eq!(roster.resolve("No Channel"), None);
}

#[test]
fn collab_names_skip_host_map_known_and_dedupe() {
    let roster = roster();
    let names = [
        "Sakura Miko",
        "UC_miko",
        "UC_peko",
        "페코",
        "Usada Pekora",
        "공유",
        "Unknown Talent",
        "  ",
    ]
    .map(str::to_owned);
    assert_eq!(
        roster.collab_names(&names, " UC_miko "),
        ["Usada Pekora", "공유", "Unknown Talent"]
    );
    assert_eq!(roster.collab_names(&names[..1], ""), ["중복 미코"]);
}

#[test]
fn member_names_follow_display_fallbacks() {
    let mut member = member(1, "UC", "English");
    assert_eq!(member.display_name(), "English");
    assert_eq!(member.org(), "Hololive");
    assert_eq!(member.qualified_name(), "English (Hololive)");
    member.org = "Independents".to_owned();
    member.name_ko = "한국어".to_owned();
    assert_eq!(member.display_name(), "한국어");
    assert_eq!(member.qualified_name(), "English (Independents)");
}

#[test]
fn collab_label_prefers_short_korean_name() {
    let mut member = member(1, "UC", "English");
    member.name_ko = "한국어".to_owned();
    member.short_korean_name = "짧은".to_owned();
    assert_eq!(member.display_name(), "짧은");
    assert_eq!(Member::collab_label(None, "공식"), "공식");
    assert_eq!(Member::collab_label(Some(&member), "공식"), "짧은");
}
