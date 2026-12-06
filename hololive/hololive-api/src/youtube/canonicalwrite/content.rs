use std::time::SystemTime;

use hololive_shared::contracts::youtube::Thumbnail;
use hololive_shared::postgres::{Json, Querier, Statement, Template, ToSql};
use hololive_shared::youtube::timestamp::canonical;

use super::BATCH_MAX_SIZE;
use super::error::WriteError;
use super::rows::{PLACEHOLDER, Rows};
use crate::youtube::model::{CommunityPost, Video, Watermark};

const UPSERT_VIDEOS: Template = Template::asset(include_str!("queries/upsert_videos.sql"));
const UPSERT_POSTS: Template = Template::asset(include_str!("queries/upsert_community_posts.sql"));
const UPSERT_WATERMARK: Statement = Statement::asset(include_str!("queries/upsert_watermark.sql"));
const VIDEO_COLUMNS: usize = 12;
const POST_COLUMNS: usize = 13;

fn thumbnails(entries: &[Thumbnail]) -> Option<Json<&[Thumbnail]>> {
    (!entries.is_empty()).then_some(Json(entries))
}

struct VideoRow<'a> {
    video: &'a Video,
    thumbnail: Option<Json<&'a [Thumbnail]>>,
    first_seen_at: SystemTime,
    last_seen_at: SystemTime,
}

pub(super) async fn upsert_videos(
    querier: &impl Querier,
    videos: &[Video],
) -> Result<(), WriteError> {
    for chunk in videos.chunks(BATCH_MAX_SIZE) {
        let now = canonical(SystemTime::now());
        let rows: Vec<VideoRow<'_>> = chunk
            .iter()
            .map(|video| VideoRow {
                video,
                thumbnail: thumbnails(&video.thumbnail),
                first_seen_at: video.first_seen_at.unwrap_or(now),
                last_seen_at: video.last_seen_at.unwrap_or(now),
            })
            .collect();
        let mut params: Vec<&(dyn ToSql + Sync)> = Vec::with_capacity(rows.len() * VIDEO_COLUMNS);
        for row in &rows {
            let video = row.video;
            params.extend_from_slice(&[
                &video.video_id,
                &video.channel_id,
                &video.title,
                &row.thumbnail,
                &video.duration,
                &video.published_text,
                &video.published_at,
                &video.is_short,
                &video.is_live_replay,
                &video.view_count,
                &row.first_seen_at,
                &row.last_seen_at,
            ]);
        }
        let statement = UPSERT_VIDEOS.fill(PLACEHOLDER, &Rows::new(rows.len(), VIDEO_COLUMNS));
        querier
            .execute(&statement, &params)
            .await
            .map_err(WriteError::query("exec video upsert chunk"))?;
    }
    Ok(())
}

struct PostRow<'a> {
    post: &'a CommunityPost,
    author_photo: Option<Json<&'a [Thumbnail]>>,
    images: Option<Json<&'a [Thumbnail]>>,
}

pub(super) async fn upsert_posts(
    querier: &impl Querier,
    posts: &[CommunityPost],
) -> Result<(), WriteError> {
    for chunk in posts.chunks(BATCH_MAX_SIZE) {
        let now = canonical(SystemTime::now());
        let rows: Vec<PostRow<'_>> = chunk
            .iter()
            .map(|post| PostRow {
                post,
                author_photo: thumbnails(&post.author_photo),
                images: thumbnails(&post.images),
            })
            .collect();
        let mut params: Vec<&(dyn ToSql + Sync)> = Vec::with_capacity(rows.len() * POST_COLUMNS);
        for row in &rows {
            let post = row.post;
            params.extend_from_slice(&[
                &post.post_id,
                &post.channel_id,
                &post.author_name,
                &row.author_photo,
                &post.content_text,
                &post.published_text,
                &post.published_at,
                &post.like_count,
                &post.comment_count,
                &row.images,
                &post.attached_video,
                &now,
                &now,
            ]);
        }
        let statement = UPSERT_POSTS.fill(PLACEHOLDER, &Rows::new(rows.len(), POST_COLUMNS));
        querier
            .execute(&statement, &params)
            .await
            .map_err(WriteError::query("exec community post upsert chunk"))?;
    }
    Ok(())
}

pub(super) async fn upsert_watermark(
    querier: &impl Querier,
    watermark: Option<&Watermark>,
) -> Result<(), WriteError> {
    let Some(watermark) = watermark else {
        return Ok(());
    };
    let now = canonical(SystemTime::now());
    querier
        .execute(
            &UPSERT_WATERMARK,
            &[
                &watermark.channel_id,
                &watermark.kind.label(),
                &watermark.initialized,
                &watermark.last_content_id,
                &now,
            ],
        )
        .await
        .map_err(WriteError::query("exec watermark upsert"))?;
    Ok(())
}
