CASE
    WHEN operator_replay_grants > 0 THEN created_at <= ?1 - ?4
    ELSE first_attempt_at <= ?1 - ?3
END
