SELECT refresh_youtube_live_runtime_state(ARRAY(
		SELECT video_id FROM youtube_live_runtime_state
		UNION SELECT video_id FROM youtube_live_sessions
		UNION SELECT video_id FROM youtube_live_reconciliation_heads))
