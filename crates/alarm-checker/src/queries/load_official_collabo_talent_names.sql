SELECT video_id, participating
FROM youtube_confirmed_collabs
WHERE video_id = ANY($1)
