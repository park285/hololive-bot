use std::assert_matches;
use std::time::Duration;

use hololive_db::postgres::Querier;
use hololive_dbtest::TestDatabase;

use super::*;

const ROLE: &str = "hololive_runtime";
const HOST: &str = "UC_collab_host";

const SEED: &str = "INSERT INTO members(id,slug,channel_id,english_name,japanese_name,short_korean_name,org,sync_source) VALUES
 (990101,'collab-host','UC_collab_host','Collab Host','ホストみこ','호스트','Hololive','manual'),
 (990102,'collab-sui','UC_collab_sui','Collab Sui','ほしまちテスト','스이테스트','Hololive','manual');
 INSERT INTO youtube_schedule_items(group_key,provider,external_id,video_id,channel_id,title,scheduled_at,collabo_talent_names,updated_at) VALUES
 ('g','hololive_official','old','collab00001','UC_collab_host','방송',now(),ARRAY['Gawr Gura'],now()-interval '1 hour'),
 ('g','hololive_official','new','collab00001','UC_collab_host','방송',now(),ARRAY['ホストみこ','ほしまちテスト','Gawr Gura','ほしまちテスト'],now()),
 ('g','holodex','other','collab00002','UC_collab_host','방송',now(),ARRAY['ほしまちテスト'],now()),
 ('g','hololive_official','second','collab00003','UC_collab_host','방송',now(),ARRAY['ほしまちテスト'],now()),
 ('g','hololive_official','solo','solo0000001','UC_collab_host','방송',now(),'{}',now())";

fn video(id: &str) -> Video {
    Video {
        id: id.to_owned(),
        host_channel_id: HOST.to_owned(),
    }
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

#[tokio::test]
async fn display_names_require_confirmation_from_either_source_and_skip_host() {
    let db = TestDatabase::new().await;
    let lease = db.pool().acquire().await.expect("admin lease");
    lease.batch_execute(SEED).await.expect("seed");
    let pool = db.open_role_pool(ROLE).await;
    let reader = Reader::new(pool.clone(), Arc::new(Directory::new(pool)));
    let videos = [
        video("collab00001"),
        video("collab00002"),
        video(" collab00003 "),
        video("solo0000001"),
        video(" "),
    ];
    assert_eq!(
        reader
            .display_names(&videos, deadline())
            .await
            .expect("pending"),
        HashMap::new()
    );
    hololive_dbtest::confirm_collabs(&db).await;
    let got = reader
        .display_names(&videos, deadline())
        .await
        .expect("names");
    let want = HashMap::from([
        (
            "collab00001".to_owned(),
            vec!["스이테스트".to_owned(), "Gawr Gura".to_owned()],
        ),
        ("collab00002".to_owned(), vec!["스이테스트".to_owned()]),
        ("collab00003".to_owned(), vec!["스이테스트".to_owned()]),
    ]);
    assert_eq!(got, want);
    assert!(
        reader
            .display_names(&[], deadline())
            .await
            .expect("empty")
            .is_empty()
    );
}

#[tokio::test]
async fn display_names_fail_past_the_deadline() {
    let db = TestDatabase::new().await;
    let pool = db.open_role_pool(ROLE).await;
    let reader = Reader::new(pool.clone(), Arc::new(Directory::new(pool)));
    let error = reader
        .display_names(&[video("collab00001")], Instant::now())
        .await;
    assert_matches!(error, Err(Error::Query(_)));
}
