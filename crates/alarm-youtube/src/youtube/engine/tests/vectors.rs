use hololive_model::contracts::youtube::OutboxKind;
use hololive_store::iris::Prepared;
use time::OffsetDateTime;

use super::{CHANNEL, Fixture, MEMBER_ROW};
use crate::youtube::engine::{Message, Metrics};
use crate::youtube::store::Outbox;

struct Case {
    name: &'static str,
    group: bool,
    kind: OutboxKind,
    channel_id: &'static str,
    payloads: &'static [&'static str],
    plain: &'static str,
    rich: &'static str,
    text: &'static str,
}

async fn stored(fx: &Fixture, case: &Case) -> Vec<Outbox> {
    let mut ids = Vec::new();
    for (index, payload) in case.payloads.iter().enumerate() {
        let content_id = format!("{}-{index}", case.name);
        ids.push(
            fx.scalar(
                &super::OUTBOX,
                &[
                    &case.kind.into_str(),
                    &case.channel_id,
                    &content_id,
                    payload,
                ],
            )
            .await,
        );
    }
    let mut outboxes = fx
        .engine
        .inner
        .store
        .load_outboxes(&ids)
        .await
        .expect("load outboxes");
    outboxes.sort_by_key(|outbox| outbox.id);
    outboxes
}

async fn render(fx: &Fixture, case: &Case, metrics: &Metrics) -> Message {
    let outboxes = stored(fx, case).await;
    let items: Vec<&Outbox> = outboxes.iter().collect();
    let formatter = &fx.engine.inner.formatter;
    if case.group {
        return formatter
            .grouped(case.kind, &items, metrics)
            .await
            .expect("grouped message");
    }
    formatter
        .posts(&items, OffsetDateTime::now_utc(), metrics)
        .await
        .expect("post batch")
        .remove(0)
        .expect("post message")
}

const CASES: [Case; 10] = [
    Case {
        name: "video",
        group: false,
        kind: OutboxKind::NewVideo,
        channel_id: CHANNEL,
        payloads: &[
            r#"{"video_id":"vid00000001","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","title":"새 영상 \"제목\" <b>&</b>","is_short":false}"#,
        ],
        plain: "🔔 페코라 새 영상\n\u{200b}새 영상 \"제목\" \\<b>\\&\\</b>\nhttps://youtu.be/vid00000001",
        rich: "🔔 **페코라** 새 영상\n새 영상 \"제목\" \\<b>\\&\\</b>\nhttps://youtu.be/vid00000001",
        text: "🔔 페코라 새 영상\n\u{200b}새 영상 \"제목\" <b>&</b>\nhttps://youtu.be/vid00000001",
    },
    Case {
        name: "video-literal",
        group: false,
        kind: OutboxKind::NewVideo,
        channel_id: "UC_literal",
        payloads: &[
            r#"{"video_id":"a_b-c","channel_id":"UC_literal","title":"1. ||가격|| **제목** _원문_","is_short":false}"#,
        ],
        plain: "🔔 \\|\\|멤버\\|\\| \\*\\*끝\\*\\* 새 영상\n\u{200b}1\\. \\|\\|가격\\|\\| \\*\\*제목\\*\\* \\_원문\\_\nhttps://youtu.be/a_b-c",
        rich: "🔔 **\\|\\|멤버\\|\\| \\*\\*끝\\*\\*** 새 영상\n1\\. \\|\\|가격\\|\\| \\*\\*제목\\*\\* \\_원문\\_\nhttps://youtu.be/a_b-c",
        text: "🔔 ||멤버|| **끝** 새 영상\n\u{200b}1. ||가격|| **제목** _원문_\nhttps://youtu.be/a_b-c",
    },
    Case {
        name: "live",
        group: false,
        kind: OutboxKind::LiveStream,
        channel_id: CHANNEL,
        payloads: &[
            r#"{"video_id":"vidlive0001","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","title":"【歌枠】 live","is_short":false}"#,
        ],
        plain: "🔴 페코라 방송 시작\n\u{200b}【歌枠】 live\nhttps://youtu.be/vidlive0001",
        rich: "🔴 **페코라** 방송 시작\n【歌枠】 live\nhttps://youtu.be/vidlive0001",
        text: "🔴 페코라 방송 시작\n\u{200b}【歌枠】 live\nhttps://youtu.be/vidlive0001",
    },
    Case {
        name: "short",
        group: false,
        kind: OutboxKind::NewShort,
        channel_id: CHANNEL,
        payloads: &[
            r#"{"video_id":"shrt0000001","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","title":"short _title_","is_short":true}"#,
        ],
        plain: "🔔 페코라 새 쇼츠\n\u{200b}short \\_title\\_\nhttps://www.youtube.com/shorts/shrt0000001",
        rich: "🔔 **페코라** 새 쇼츠\nshort \\_title\\_\nhttps://www.youtube.com/shorts/shrt0000001",
        text: "🔔 페코라 새 쇼츠\n\u{200b}short _title_\nhttps://www.youtube.com/shorts/shrt0000001",
    },
    Case {
        name: "community",
        group: false,
        kind: OutboxKind::CommunityPost,
        channel_id: CHANNEL,
        payloads: &[
            r#"{"post_id":"UgkxPOST0001","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","content_text":"본문 & <tag>\n둘째 줄 ||x||  셋째"}"#,
        ],
        plain: "🔔 페코라 커뮤니티 글\n\u{200b}본문 \\& \\<tag> 둘째 줄 \\|\\|x\\|\\|  셋째\nhttps://www.youtube.com/post/UgkxPOST0001",
        rich: "🔔 **페코라** 커뮤니티 글\n본문 \\& \\<tag> 둘째 줄 \\|\\|x\\|\\|  셋째\nhttps://www.youtube.com/post/UgkxPOST0001",
        text: "🔔 페코라 커뮤니티 글\n\u{200b}본문 & <tag> 둘째 줄 ||x||  셋째\nhttps://www.youtube.com/post/UgkxPOST0001",
    },
    Case {
        name: "fallback-name",
        group: false,
        kind: OutboxKind::NewShort,
        channel_id: "UCnamelessChannel0000001",
        payloads: &[
            r#"{"video_id":"shrt0000002","channel_id":"UCnamelessChannel0000001","title":"no name","is_short":true}"#,
        ],
        plain: "🔔 VTuber 새 쇼츠\n\u{200b}no name\nhttps://www.youtube.com/shorts/shrt0000002",
        rich: "🔔 **VTuber** 새 쇼츠\nno name\nhttps://www.youtube.com/shorts/shrt0000002",
        text: "🔔 VTuber 새 쇼츠\n\u{200b}no name\nhttps://www.youtube.com/shorts/shrt0000002",
    },
    Case {
        name: "group-video",
        group: true,
        kind: OutboxKind::NewVideo,
        channel_id: "UC3OH5FKQ3qtl4uRme_vZTgA",
        payloads: &[
            r##"{"video_id":"vidgrp00001","channel_id":"UC3OH5FKQ3qtl4uRme_vZTgA","title":"#玲銘ミラ"}"##,
            r##"{"video_id":"vidgrp00002","channel_id":"UC3OH5FKQ3qtl4uRme_vZTgA","title":"#宵凪ネオン"}"##,
            r#"{"video_id":"vidgrp00003","channel_id":"UC3OH5FKQ3qtl4uRme_vZTgA","title":"?"}"#,
        ],
        plain: "🔔 유닛 B 새 영상 · 3개\n\n1 · 미라 · \\#玲銘ミラ\nhttps://youtu.be/vidgrp00001\n──────────\n2 · 네온 · \\#宵凪ネオン\nhttps://youtu.be/vidgrp00002\n──────────\n3 · ?\nhttps://youtu.be/vidgrp00003",
        rich: "🔔 **유닛 B** 새 영상 · 3개\n\n미라 · \\#玲銘ミラ\nhttps://youtu.be/vidgrp00001\n──────────\n네온 · \\#宵凪ネオン\nhttps://youtu.be/vidgrp00002\n──────────\n?\nhttps://youtu.be/vidgrp00003",
        text: "🔔 유닛 B 새 영상 · 3개\n\n1 · 미라 · #玲銘ミラ\nhttps://youtu.be/vidgrp00001\n──────────\n2 · 네온 · #宵凪ネオン\nhttps://youtu.be/vidgrp00002\n──────────\n3 · ?\nhttps://youtu.be/vidgrp00003",
    },
    Case {
        name: "group-live",
        group: true,
        kind: OutboxKind::LiveStream,
        channel_id: CHANNEL,
        payloads: &[
            r#"{"video_id":"vidlive0002","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","title":"live one"}"#,
            r#"{"video_id":"vidlive0003","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","title":"live two"}"#,
        ],
        plain: "🔴 페코라 방송 시작 · 2개\n\n1 · live one\nhttps://youtu.be/vidlive0002\n──────────\n2 · live two\nhttps://youtu.be/vidlive0003",
        rich: "🔴 **페코라** 방송 시작 · 2개\n\nlive one\nhttps://youtu.be/vidlive0002\n──────────\nlive two\nhttps://youtu.be/vidlive0003",
        text: "🔴 페코라 방송 시작 · 2개\n\n1 · live one\nhttps://youtu.be/vidlive0002\n──────────\n2 · live two\nhttps://youtu.be/vidlive0003",
    },
    Case {
        name: "group-short",
        group: true,
        kind: OutboxKind::NewShort,
        channel_id: CHANNEL,
        payloads: &[
            r#"{"video_id":"shrtgrp0001","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","title":"short one","is_short":true}"#,
            r#"{"video_id":"shrtgrp0002","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","title":"short two","is_short":true}"#,
        ],
        plain: "🔔 페코라 새 쇼츠 · 2개\n\n1 · short one\nhttps://www.youtube.com/shorts/shrtgrp0001\n──────────\n2 · short two\nhttps://www.youtube.com/shorts/shrtgrp0002",
        rich: "🔔 **페코라** 새 쇼츠 · 2개\n\nshort one\nhttps://www.youtube.com/shorts/shrtgrp0001\n──────────\nshort two\nhttps://www.youtube.com/shorts/shrtgrp0002",
        text: "🔔 페코라 새 쇼츠 · 2개\n\n1 · short one\nhttps://www.youtube.com/shorts/shrtgrp0001\n──────────\n2 · short two\nhttps://www.youtube.com/shorts/shrtgrp0002",
    },
    Case {
        name: "group-community",
        group: true,
        kind: OutboxKind::CommunityPost,
        channel_id: CHANNEL,
        payloads: &[
            r#"{"post_id":"UgkxGRP0001","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","content_text":"첫 글"}"#,
            r#"{"post_id":"UgkxGRP0002","channel_id":"UC1DCedRgGHBdm81E1llLhOQ","content_text":"둘째 글\n줄바꿈"}"#,
        ],
        plain: "🔔 페코라 커뮤니티 글 · 2개\n\n1 · 첫 글\nhttps://www.youtube.com/post/UgkxGRP0001\n──────────\n2 · 둘째 글 줄바꿈\nhttps://www.youtube.com/post/UgkxGRP0002",
        rich: "🔔 **페코라** 커뮤니티 글 · 2개\n\n첫 글\nhttps://www.youtube.com/post/UgkxGRP0001\n──────────\n둘째 글 줄바꿈\nhttps://www.youtube.com/post/UgkxGRP0002",
        text: "🔔 페코라 커뮤니티 글 · 2개\n\n1 · 첫 글\nhttps://www.youtube.com/post/UgkxGRP0001\n──────────\n2 · 둘째 글 줄바꿈\nhttps://www.youtube.com/post/UgkxGRP0002",
    },
];

#[tokio::test]
async fn post_and_group_rendering_share_one_member_lookup_per_channel() {
    use hololive_db::postgres::Statement;
    let fx = Fixture::new().await;
    let case = CASES
        .iter()
        .find(|case| case.name == "group-community")
        .unwrap();
    let outboxes = stored(&fx, case).await;
    let items: Vec<_> = outboxes.iter().collect();
    let formatter = &fx.engine.inner.formatter;
    let metrics = Metrics::default();
    let batch = formatter.batch(&items).await;
    let rename =
        Statement::asset("UPDATE members SET short_korean_name='다음 이름' WHERE channel_id=$1");
    assert_eq!(fx.run(&rename, &[&CHANNEL]).await, 1);
    let posts = batch
        .posts(&items, OffsetDateTime::now_utc(), &metrics)
        .await
        .unwrap();
    for post in posts {
        assert!(post.unwrap().plain.contains(super::MEMBER));
    }
    let group = batch.grouped(case.kind, &items, &metrics).await.unwrap();
    assert_eq!(group.plain, case.plain);
    assert_eq!(group.rich, case.rich);
    let refreshed = formatter
        .grouped(case.kind, &items, &metrics)
        .await
        .unwrap();
    assert!(refreshed.plain.contains("다음 이름"));
}

#[tokio::test]
async fn youtube_outbox_formatting_renders_plain_and_richtext_routes() {
    let fx = Fixture::new().await;
    fx.run(&MEMBER_ROW, &[&"UC_literal", &"||멤버|| **끝**"])
        .await;
    fx.run(&MEMBER_ROW, &[&"UC3OH5FKQ3qtl4uRme_vZTgA", &"유닛 B"])
        .await;
    let metrics = Metrics::default();
    let mut modes = Vec::new();
    for case in &CASES {
        let message = render(&fx, case, &metrics).await;
        assert_eq!(message.plain, case.plain, "{} plain", case.name);
        assert_eq!(message.rich, case.rich, "{} rich", case.name);
        assert_eq!(
            Prepared::new(false, &message.plain, &message.rich).body,
            case.text,
            "{} text route",
            case.name
        );
        assert_eq!(
            Prepared::new(true, &message.plain, &message.rich).body,
            case.rich,
            "{} richtext route",
            case.name
        );
        modes.push((case.group, case.kind));
    }
    for kind in OutboxKind::ALL {
        for group in [false, true] {
            assert!(
                modes.contains(&(group, kind)),
                "group={group} {kind} vector missing"
            );
        }
    }
}
