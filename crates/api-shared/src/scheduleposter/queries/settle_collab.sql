UPDATE youtube_collab_decisions d
SET outcome = $4, participating = $5, absent = $6, uncertain = $7, updated_at = now()
WHERE d.video_id = $1 AND d.input_hash = $2 AND d.updated_at = $3 AND d.outcome = 'requested'
  AND EXISTS (SELECT FROM youtube_collab_inputs i WHERE i.video_id = $1 AND i.input_hash = $2)
