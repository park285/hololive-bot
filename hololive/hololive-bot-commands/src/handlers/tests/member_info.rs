use hololive_shared::member::{Aliases, Member};

use super::{FakeReply, cmd, test_formatter, test_now};
use crate::handlers::fixture::FakeLookup;
use crate::handlers::{DispatchContext, MemberInfoHandler, ReplySink};
use crate::messaging::ErrorKey;

fn sample_members() -> Vec<Member> {
    let mut miko = Member {
        id: 1,
        channel_id: "UC-hM6YJuNYVAmUWxeIr9FeA".to_owned(),
        name: "Sakura Miko".to_owned(),
        name_ko: "사쿠라 미코".to_owned(),
        name_ja: "さくらみこ".to_owned(),
        org: "Hololive".to_owned(),
        units: vec!["홀로라이브 0기생".to_owned()],
        aliases: Aliases {
            ko: vec!["엘리트".to_owned()],
            ja: Vec::new(),
        },
        ..Member::default()
    };
    miko.short_korean_name = "미코".to_owned();
    let custom = Member {
        id: 2,
        channel_id: "UCcustom0000000000000001".to_owned(),
        name: "Alpha Test".to_owned(),
        name_ko: "알파 테스트".to_owned(),
        org: "Hololive".to_owned(),
        ..Member::default()
    };
    let park = Member {
        id: 3,
        channel_id: "UCmekpark000000000000001".to_owned(),
        name: "Park Host".to_owned(),
        org: "mekPark".to_owned(),
        ..Member::default()
    };
    let graduated = Member {
        id: 4,
        channel_id: "UCgrad000000000000000001".to_owned(),
        name: "Old Friend".to_owned(),
        name_ko: "졸업 멤버".to_owned(),
        org: "Hololive".to_owned(),
        is_graduated: true,
        ..Member::default()
    };
    vec![custom, miko, park, graduated]
}

#[tokio::test]
async fn member_info_directory_orders_groups_and_handles_empty_roster() {
    let (_db, formatter) = test_formatter().await;
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-info-1");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    MemberInfoHandler::new(FakeLookup::new(sample_members()))
        .execute(&ctx, "")
        .await
        .expect("directory");
    MemberInfoHandler::new(FakeLookup::new(Vec::new()))
        .execute(&ctx, "   ")
        .await
        .expect("empty");

    let messages = reply.messages();
    assert_eq!(messages.len(), 2);
    let holo_pos = messages[0].find("홀로라이브 0기생").expect("0기생");
    let park_pos = messages[0].find("mekPark").expect("mekPark");
    let unregistered_pos = messages[0]
        .find("Hololive (기수 미등록)")
        .expect("unregistered");
    assert!(holo_pos < park_pos);
    assert!(park_pos < unregistered_pos);
    assert!(!messages[0].contains("졸업 멤버"));
    assert_eq!(
        messages[1],
        formatter.resolve_error(ErrorKey::NoMemberInfoFound)
    );
}

#[tokio::test]
async fn member_info_looks_up_profile_graduated_warning_ambiguous_and_missing() {
    let (_db, formatter) = test_formatter().await;
    let mut members = sample_members();
    members.push(Member {
        id: 5,
        channel_id: "UCdup0000000000000000001".to_owned(),
        name: "Sakura Two".to_owned(),
        name_ko: "사쿠라 둘".to_owned(),
        org: "Indies".to_owned(),
        ..Member::default()
    });
    let handler = MemberInfoHandler::new(FakeLookup::new(members));
    let reply = FakeReply::plain();
    let command_ctx = cmd("room-info-2");
    let ctx = DispatchContext {
        cmd: &command_ctx,
        reply: &reply,
        formatter: &formatter,
        now: test_now(),
    };

    handler.execute(&ctx, "엘리트").await.expect("alias exact");
    handler.execute(&ctx, "사쿠라").await.expect("ambiguous");
    handler.execute(&ctx, "졸업 멤버").await.expect("graduated");
    handler.execute(&ctx, "없는멤버").await.expect("missing");

    let messages = reply.messages();
    assert_eq!(messages.len(), 4);
    assert!(messages[0].contains("Sakura Miko"));
    assert!(messages[1].contains("Sakura"));
    assert!(
        messages[2].starts_with(
            &formatter
                .reply(reply.format(), test_now())
                .graduated_member_warning()
        )
    );
    assert!(messages[3].contains("없는멤버"));
}
