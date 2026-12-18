SELECT retention_window.deleted_count, retention_window.passed, retention_window.traversal_completed
FROM public.delete_source_observation_repeat_window($1, $2) retention_window
