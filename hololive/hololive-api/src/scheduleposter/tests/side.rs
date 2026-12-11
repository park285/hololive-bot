use super::fixture::{Fixture, SOPHIA, utc};
use super::posts::{published_with_post, retitle};
use crate::scheduleposter::{ChangeTarget, Error, Korean, OfficialStream, SlotEdit, SlotKey};

fn korean(title: &str) -> Korean {
    Korean {
        title_ko: title.to_owned(),
        with_ko: vec!["소라".to_owned()],
        place_ko: String::new(),
        tags_ko: Vec::new(),
        note_ko: String::new(),
    }
}

async fn polish_fixture(fx: &Fixture) -> SlotEdit {
    fx.confirm_101().await;
    assert!(fx.record(101, "2026-11-09", "잡담").await);
    fx.exec(
        "UPDATE schedule_posters SET rows_extracted_at = rows_extracted_at - interval '1 minute'",
        &[],
    )
    .await;
    let schedule = fx.published("2026-11-10").await;
    SlotEdit {
        key: SlotKey::Row(1),
        seen: schedule.updated_at().replace_nanosecond(0).expect("seen"),
        korean: korean("노래"),
    }
}

#[tokio::test]
async fn polishing_a_slot_writes_the_korean_fields_once_per_seen_version() {
    let fx = Fixture::new().await;
    let edit = polish_fixture(&fx).await;
    fx.take_targets();
    fx.store.polish_slot(101, &edit).await.expect("polish");
    assert_eq!(
        fx.take_targets(),
        [ChangeTarget::Channel(SOPHIA.to_owned())]
    );
    let polished = fx.published("2026-11-10").await;
    assert_eq!(polished.rows[0].title_ko, "노래");
    assert_eq!(polished.rows[0].with_ko, ["소라"]);
    assert!(polished.rows[0].edited_at.is_some());
    let stale = fx.store.polish_slot(101, &edit).await;
    assert!(matches!(stale, Err(Error::RevisionConflict)));
    let missing = SlotEdit {
        key: SlotKey::Row(9),
        seen: polished.updated_at().replace_nanosecond(0).expect("seen"),
        korean: korean("x"),
    };
    let missing = fx.store.polish_slot(101, &missing).await;
    assert!(matches!(missing, Err(Error::RevisionConflict)));
}

#[tokio::test]
async fn polishing_rejects_invalid_korean_and_unpublished_posters() {
    let fx = Fixture::new().await;
    let edit = polish_fixture(&fx).await;
    let blank = SlotEdit {
        korean: korean(""),
        ..edit
    };
    assert!(matches!(
        fx.store.polish_slot(101, &blank).await,
        Err(Error::InvalidKorean(_))
    ));
    let pending = SlotEdit {
        korean: korean("x"),
        ..blank
    };
    assert!(matches!(
        fx.store.polish_slot(102, &pending).await,
        Err(Error::InvalidState)
    ));
    assert!(matches!(
        fx.store.polish_slot(999, &pending).await,
        Err(Error::NotFound)
    ));
}

#[tokio::test]
async fn the_translation_memo_is_saved_by_revision() {
    let fx = Fixture::new().await;
    let memo = fx.store.translation_memo().await.expect("memo");
    let saved = fx
        .store
        .save_translation_memo(memo.revision, "歌枠 = 노래\n")
        .await
        .expect("save");
    assert_eq!(saved, memo.revision + 1);
    let read = fx.store.translation_memo().await.expect("memo");
    assert_eq!(
        (read.body.as_str(), read.revision),
        ("歌枠 = 노래\n", saved)
    );
    assert!(read.updated_at.is_some());
    assert!(matches!(
        fx.store.save_translation_memo(memo.revision, "x").await,
        Err(Error::RevisionConflict)
    ));
    assert!(matches!(
        fx.store.save_translation_memo(saved, "\u{7}").await,
        Err(Error::InvalidMemo)
    ));
}

#[tokio::test]
async fn official_streams_are_looked_up_by_video_id() {
    let fx = Fixture::new().await;
    assert!(
        fx.store
            .official_streams(&[])
            .await
            .expect("empty")
            .is_empty()
    );
    let unknown = fx
        .store
        .official_streams(&[SOPHIA.to_owned()])
        .await
        .expect("unknown");
    assert!(unknown.is_empty());
}

fn stream(video_id: &str, hour: u8, guests: &[&str], channel_id: &str) -> OfficialStream {
    OfficialStream {
        video_id: video_id.to_owned(),
        title: format!("{video_id} 공식"),
        starts_at: utc("2026-11-10", hour),
        guests: guests.iter().map(|&guest| guest.to_owned()).collect(),
        channel_id: channel_id.to_owned(),
    }
}

#[tokio::test]
async fn official_streams_prefer_session_then_other_provider_times_and_channels() {
    let fx = Fixture::new().await;
    fx.exec(
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g1', 'hololive_official', 'old', 'vSession', '', '예전 제목', '2026-11-10T09:00:00Z', false, NULL, '2026-11-01T00:00:00Z', '{소라}'), \
         ('g2', 'hololive_official', 'new', 'vSession', '', 'vSession 공식', '2026-11-10T10:00:00Z', false, NULL, '2026-11-02T00:00:00Z', '{소라,미코}'), \
         ('g2', 'holodex', 'h1', 'vSession', 'UC_holodex', '홀로덱스', '2026-11-10T11:00:00Z', false, NULL, '2026-11-02T00:00:00Z', '{}'), \
         ('g3', 'hololive_official', 'o3', 'vHolodex', '', 'vHolodex 공식', '2026-11-10T10:00:00Z', false, NULL, '2026-11-02T00:00:00Z', '{스이세이}'), \
         ('g3', 'youtubejs', 'y3', 'vHolodex', 'UC_youtubejs', '유튜브', '2026-11-10T13:00:00Z', false, NULL, '2026-11-02T00:00:00Z', '{}'), \
         ('g4', 'hololive_official', 'o4', 'vOfficial', '', 'vOfficial 공식', '2026-11-10T14:00:00Z', false, NULL, '2026-11-02T00:00:00Z', '{페코라}'), \
         ('g5', 'hololive_official', 'o5', 'vSolo', '', '솔로', '2026-11-10T10:00:00Z', false, NULL, '2026-11-02T00:00:00Z', '{}'), \
         ('g6', 'hololive_official', 'o6', 'vLive', '', '방송 중', '2026-11-10T10:00:00Z', false, NULL, '2026-11-02T00:00:00Z', '{소라}')",
        &[],
    )
    .await;
    fx.exec(
        "INSERT INTO youtube_live_sessions (video_id, channel_id, status, scheduled_start_time, started_at, lifecycle_origin) VALUES \
         ('vSession', 'UC_session', 'UPCOMING', '2026-11-10T12:00:00Z', NULL, 'observed'), \
         ('vLive', 'UC_live', 'LIVE', '2026-11-10T10:00:00Z', '2026-11-10T10:01:00Z', 'observed')",
        &[],
    )
    .await;
    let ids = [
        "vSession",
        "vHolodex",
        "vOfficial",
        "vSolo",
        "vLive",
        "vMissing",
    ]
    .map(str::to_owned);
    let mut streams: Vec<_> = fx
        .store
        .official_streams(&ids)
        .await
        .expect("streams")
        .into_iter()
        .collect();
    streams.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        streams,
        [
            stream("vHolodex", 13, &["스이세이"], "UC_youtubejs"),
            stream("vOfficial", 14, &["페코라"], ""),
            stream("vSession", 12, &["소라", "미코"], "UC_session"),
        ]
        .map(|stream| (stream.video_id.clone(), stream))
    );
}

#[tokio::test]
async fn holodex_guests_survive_a_newer_row_from_another_provider() {
    let fx = Fixture::new().await;
    fx.exec(
        "INSERT INTO youtube_schedule_items (group_key, provider, external_id, video_id, channel_id, title, scheduled_at, is_live, ended_at, updated_at, collabo_talent_names) VALUES \
         ('g7', 'holodex', 'h7', 'vMention', 'UC_holodex', '홀로덱스', '2026-11-10T15:00:00Z', false, NULL, '2026-11-02T00:00:00Z', '{UC_guest}'), \
         ('g7', 'youtubejs', 'y7', 'vMention', 'UC_youtubejs', '유튜브', '2026-11-10T16:00:00Z', false, NULL, '2026-11-03T00:00:00Z', '{}')",
        &[],
    )
    .await;
    let streams = fx
        .store
        .official_streams(&["vMention".to_owned()])
        .await
        .expect("streams");
    assert_eq!(
        streams.get("vMention"),
        Some(&OfficialStream {
            video_id: "vMention".to_owned(),
            title: "유튜브".to_owned(),
            starts_at: utc("2026-11-10", 16),
            guests: vec!["UC_guest".to_owned()],
            channel_id: "UC_youtubejs".to_owned(),
        })
    );
}

#[tokio::test]
async fn polishing_a_changed_slot_rewrites_the_change_that_set_its_korean() {
    let fx = Fixture::new().await;
    let (schedule, read) = published_with_post(&fx).await;
    let recorded = fx
        .store
        .record_match(&schedule, &read, &retitle(201, "노래"))
        .await;
    assert!(recorded.expect("match"));
    let current = fx.published("2026-11-10").await;
    let edit = SlotEdit {
        key: SlotKey::Row(1),
        seen: current.updated_at().replace_nanosecond(0).expect("seen"),
        korean: korean("노래방송"),
    };
    fx.store
        .polish_slot(101, &edit)
        .await
        .expect("polish change");
    let polished = fx.published("2026-11-10").await;
    assert_eq!(polished.changes[0].title_ko, "노래방송");
    assert_eq!(polished.rows[0].title_ko, "잡담");
    assert_eq!(polished.slots()[0].row.title_ko, "노래방송");
}
