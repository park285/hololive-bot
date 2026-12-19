UPDATE youtube_videos AS video
SET title = incoming.title,
    published_at = COALESCE(incoming.published_at, video.published_at),
    last_seen_at = $4
FROM unnest($1::text[], $2::text[], $3::timestamptz[]) AS incoming(video_id, title, published_at)
WHERE video.video_id = incoming.video_id
  AND (video.title, video.published_at) IS DISTINCT FROM (incoming.title, incoming.published_at)
