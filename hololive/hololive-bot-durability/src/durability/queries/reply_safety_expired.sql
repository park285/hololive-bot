coalesce(
    attempts >= ?2 + operator_replay_grants
    OR {{replay_window_closed}},
    0
)
