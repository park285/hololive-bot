INSERT INTO schedule_posters (id, channel_id, x_user_id, post_url, image_url, posted_at, text_excerpt, review_status, week_start, week_end, reviewed_at, reviewed_by, revision, created_at, updated_at, review_requested_at, rows_status, rows_extracted_at, rows_revision)
VALUES (201, 'UCROQtXcp2loQEmvpe5rhJzQ', '2054825907916054528', 'https://x.com/i/status/201', 'https://pbs.twimg.com/media/a.jpg?name=orig', '2026-11-08 12:00:00+00', '週間スケジュール', 'confirmed', '2026-11-09', '2026-11-15', '2026-11-08 12:10:00+00', 'admin', 2, '2026-11-08 12:01:00+00', '2026-11-08 13:00:00+00', '2026-11-08 12:01:00+00', 'succeeded', '2026-11-08 13:00:00+00', 1);

INSERT INTO schedule_poster_rows (poster_id, ordinal, day, start_time, end_time, tz, source_zone, status, source_text, badges, title_ko, with_ko, place_ko, tags_ko, note_ko, doubt_ko, warnings, edited_at)
VALUES
(201, 1, '2026-11-09', '20:00', '21:00', 'JST', 'JST', 'planned', '20:00 雑談', '{新衣装}', '잡담', '{미코}', 'YouTube', '{잡담}', '', '', '{}', NULL),
(201, 2, '2026-11-10', NULL, NULL, '', '', 'off', 'お休み', '{}', '휴방', '{}', '', '{}', '', '', '{}', NULL),
(201, 3, '2026-11-11', '21:00', NULL, 'JST', 'JST', 'tentative', '21:00 歌枠?', '{}', '노래 방송', '{}', '', '{노래}', '미정', '시간 불확실', '{time_guess}', '2026-11-08 14:00:00+00');

INSERT INTO schedule_poster_posts (post_id, channel_id, posted_at, body, status, reason, schedule_info, kind, matched_poster_id, matched_rows_at, created_at)
VALUES
(9001, 'UCROQtXcp2loQEmvpe5rhJzQ', '2026-11-09 03:00:00+00', E'雑談は21時からに変更です\n\nAttached photo: https://pbs.twimg.com/media/b.jpg', 'matched', '', 0.9, 'change', 201, '2026-11-08 13:00:00+00', '2026-11-09 03:01:00+00'),
(9002, 'UCROQtXcp2loQEmvpe5rhJzQ', '2026-11-10 03:00:00+00', '金曜に歌枠やります', 'relevant', '', 0.8, 'announce', NULL, NULL, '2026-11-10 03:01:00+00'),
(9003, 'UCROQtXcp2loQEmvpe5rhJzQ', '2026-11-11 03:00:00+00', '今日の歌枠はお休みします', 'revoked', '', 0.7, 'cancel', NULL, NULL, '2026-11-11 03:01:00+00'),
(9004, 'UCROQtXcp2loQEmvpe5rhJzQ', '2026-11-12 03:00:00+00', 'おはよう', 'not_relevant', '', 0.1, 'other', NULL, NULL, '2026-11-12 03:01:00+00'),
(9005, 'UCROQtXcp2loQEmvpe5rhJzQ', '2026-11-12 04:00:00+00', '水曜の枠は中止', 'match_failed', 'no_slot', 0.9, 'change', 201, '2026-11-08 13:00:00+00', '2026-11-12 04:01:00+00');

INSERT INTO schedule_poster_changes (post_id, item, kind, reason, slot, target_post_id, target_item, day, start_time, status, source_text, title_ko, with_ko, place_ko, tags_ko, note_ko, created_at, edited_at, channel_id)
VALUES
(9001, 1, 'time_changed', '', 1, NULL, NULL, '2026-11-09', '21:00', 'planned', '雑談 21時に変更', '잡담', '{미코}', 'YouTube', '{잡담}', '', '2026-11-09 03:05:00+00', NULL, 'UCROQtXcp2loQEmvpe5rhJzQ'),
(9001, 2, 'added', '', NULL, NULL, NULL, '2026-11-13', '19:00', 'planned', '金曜 19時 歌枠', '노래 방송', '{}', '', '{노래}', '추가 방송', '2026-11-09 03:05:00+00', '2026-11-09 04:00:00+00', 'UCROQtXcp2loQEmvpe5rhJzQ'),
(9001, 3, 'rejected', 'duplicate', NULL, NULL, NULL, NULL, NULL, NULL, '', NULL, '{}', '', '{}', '', '2026-11-09 03:05:00+00', NULL, 'UCROQtXcp2loQEmvpe5rhJzQ'),
(9002, 1, 'same', '', NULL, NULL, NULL, '2026-11-13', '19:00', 'planned', '金曜に歌枠', NULL, '{}', '', '{}', '', '2026-11-10 03:05:00+00', NULL, 'UCROQtXcp2loQEmvpe5rhJzQ'),
(9005, 1, 'cancelled', '', 3, NULL, NULL, '2026-11-11', '21:00', 'cancelled', '水曜の枠は中止', '노래 방송', '{}', '', '{}', '', '2026-11-12 04:05:00+00', NULL, 'UCROQtXcp2loQEmvpe5rhJzQ');

INSERT INTO alarm_dispatch_events (id, event_key, payload_hash, alarm_type, channel_id, stream_id, payload, created_at, updated_at)
VALUES (7001, 'success-event', repeat('a', 64), 'LIVE', 'UCROQtXcp2loQEmvpe5rhJzQ', 'stream-0001', '{}', '2026-11-20 01:00:00+00', '2026-11-20 01:00:00+00');

INSERT INTO alarm_dispatch_send_units (id, unit_key, dispatch_group_key, room_id, client_request_id, created_at)
VALUES
(8001, repeat('b', 64), 'success-group', '9007199254740993', 'success-request-0001', '2026-11-20 01:00:00+00'),
(8002, repeat('c', 64), 'success-single', '9007199254740993', 'success-request-0002', '2026-11-20 01:00:00+00');

INSERT INTO alarm_dispatch_deliveries (id, event_id, room_id, dedupe_key, dispatch_group_key, send_unit_id, status, attempt_count, next_attempt_at, dlq_at, last_error, last_error_code, created_at, updated_at)
VALUES
(9007199254740993, 7001, '9007199254740993', 'success-delivery-1', 'success-group', 8001, 'dlq', 4, '2026-11-20 01:00:00+00', '2026-11-20 01:02:03.456789+00', 'send failed', 'SEND_FAILED', '2026-11-20 01:00:00+00', '2026-11-20 01:02:03.456789+00'),
(9007199254740994, 7001, '9007199254740993', 'success-delivery-2', 'success-group', 8001, 'dlq', 4, '2026-11-20 01:00:00+00', '2026-11-20 01:02:03.456789+00', 'send failed', 'SEND_FAILED', '2026-11-20 01:00:00+00', '2026-11-20 01:02:03.456789+00'),
(9007199254740995, 7001, '9007199254740993', 'success-delivery-3', 'success-single', 8002, 'dlq', 2, '2026-11-20 01:00:00+00', '2026-11-20 01:05:00+00', 'timeout', 'SEND_TIMEOUT', '2026-11-20 01:00:00+00', '2026-11-20 01:05:00+00');
