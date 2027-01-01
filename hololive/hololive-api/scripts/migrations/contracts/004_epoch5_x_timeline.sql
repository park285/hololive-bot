SELECT name, ok
FROM (VALUES
('roles.alarm_worker',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname='hololive_alarm_worker' AND NOT (
       pg_catalog.has_schema_privilege(r.oid,'public','USAGE') AND pg_catalog.has_table_privilege(r.oid,'public.alarms','SELECT')
       AND pg_catalog.has_table_privilege(r.oid,'public.alarm_dispatch_events','INSERT')
       AND pg_catalog.has_sequence_privilege(r.oid,'public.alarm_dispatch_events_id_seq','USAGE')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.source_observations','INSERT')))),
('roles.scraper',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname='hololive_scraper' AND NOT (
       pg_catalog.has_schema_privilege(r.oid,'public','USAGE')
       AND pg_catalog.has_table_privilege(r.oid,'public.source_observations','INSERT')
       AND pg_catalog.has_table_privilege(r.oid,'public.youtube_collection_job_leases','UPDATE')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.source_observations','DELETE')))),
('roles.runtime',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname='hololive_runtime' AND NOT (
       pg_catalog.has_schema_privilege(r.oid,'public','USAGE')
       AND pg_catalog.has_table_privilege(r.oid,'public.source_observations','SELECT')))),
('alarm.tables',
  pg_catalog.to_regclass('public.alarms') IS NOT NULL),
('alarm.request_routes',
  EXISTS (SELECT FROM pg_catalog.pg_constraint k
       WHERE k.conrelid = pg_catalog.to_regclass('public.alarm_dispatch_send_units')
         AND k.conname = 'chk_alarm_send_request_shape' AND k.contype = 'c' AND k.convalidated
         AND pg_catalog.strpos(pg_catalog.pg_get_constraintdef(k.oid), '''kakaocard''::text') > 0)),
('alarm.room_pauses',
  EXISTS (
       SELECT FROM pg_catalog.pg_class c
       JOIN pg_catalog.pg_attribute room ON room.attrelid = c.oid AND room.attname = 'room_id' AND room.attnotnull
            AND room.atttypid = 'varchar'::regtype AND room.atttypmod = 104
       JOIN pg_catalog.pg_attribute reason ON reason.attrelid = c.oid AND reason.attname = 'reason' AND reason.attnotnull
            AND reason.atttypid = 'text'::regtype
       JOIN pg_catalog.pg_attribute paused ON paused.attrelid = c.oid AND paused.attname = 'paused_at' AND paused.attnotnull
            AND paused.atttypid = 'timestamptz'::regtype
       WHERE c.oid = pg_catalog.to_regclass('public.kakao_room_delivery_pauses') AND c.relkind = 'r' AND c.relpersistence = 'p'
         AND (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) = 3
         AND EXISTS (SELECT FROM pg_catalog.pg_index i WHERE i.indrelid = c.oid AND i.indisprimary AND i.indisvalid AND i.indimmediate
                     AND i.indnkeyatts = 1 AND i.indkey[0] = room.attnum)
         AND EXISTS (SELECT FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.contype = 'c' AND k.convalidated
                     AND pg_catalog.pg_get_constraintdef(k.oid) = 'CHECK ((reason = ''room_not_joined''::text))')
         AND EXISTS (SELECT FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.contype = 'c' AND k.convalidated
                     AND pg_catalog.pg_get_constraintdef(k.oid) = 'CHECK ((length((room_id)::text) > 0))')
         AND NOT EXISTS (SELECT FROM pg_catalog.aclexplode(c.relacl) a
                         WHERE a.grantee <> c.relowner AND a.grantee IS DISTINCT FROM pg_catalog.to_regrole('hololive_alarm_worker')::oid
                           AND a.grantee IS DISTINCT FROM pg_catalog.to_regrole('hololive_runtime')::oid)
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute col CROSS JOIN LATERAL pg_catalog.aclexplode(col.attacl) a
                         WHERE col.attrelid = c.oid AND a.grantee <> c.relowner)
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_alarm_worker' AND NOT (
                         pg_catalog.has_table_privilege(r.oid, c.oid, 'SELECT') AND pg_catalog.has_table_privilege(r.oid, c.oid, 'INSERT')
                         AND NOT pg_catalog.has_table_privilege(r.oid, c.oid, 'UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')))
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime' AND NOT (
                         pg_catalog.has_table_privilege(r.oid, c.oid, 'SELECT') AND pg_catalog.has_table_privilege(r.oid, c.oid, 'DELETE')
                         AND NOT pg_catalog.has_table_privilege(r.oid, c.oid, 'INSERT,UPDATE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')))
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname IN ('hololive_scraper',
                         'hololive_collector_a','hololive_collector_b','hololive_collector_c','hololive_collector_d')
                         AND pg_catalog.has_table_privilege(r.oid, c.oid, 'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')))),
('bot_plane.retired',
  NOT EXISTS (SELECT FROM pg_catalog.pg_class c WHERE c.relnamespace = 'public'::pg_catalog.regnamespace
       AND c.relname ~ '^bot_(command_executions|reply_outbox|webhook_heads|webhook_inbox|webhook_nonces)')
  AND NOT EXISTS (SELECT FROM pg_catalog.unnest(ARRAY[
       'public.append_bot_reply_outbox_replay_claim_audit()',
       'public.discard_bot_reply_outbox_manual_review(bigint,text,text,text)',
       'public.enforce_bot_reply_outbox_discard_audit()',
       'public.grant_bot_reply_outbox_manual_replay(bigint,text,text)',
       'public.reject_bot_reply_outbox_replay_audit_mutation()',
       'public.reject_bot_reply_outbox_resolution_audit_mutation()',
       'public.reserve_bot_webhook_nonce(bytea,bigint)',
       'public.scrub_bot_command_execution_terminal_summary()']) retired(name)
       WHERE pg_catalog.to_regprocedure(retired.name) IS NOT NULL)),
('channel_profile.retired',
  NOT EXISTS (SELECT FROM pg_catalog.pg_trigger WHERE NOT tgisinternal AND tgname IN (
       'reject_retired_holodex_channel_profile', 'terminalize_retired_holodex_channel_profile', 'bot_command_execution_terminal_summary_scrub'))
  AND NOT EXISTS (SELECT FROM pg_catalog.unnest(ARRAY[
       'public.reject_retired_holodex_channel_profile()',
       'public.terminalize_retired_holodex_channel_profile()']) retired(name)
       WHERE pg_catalog.to_regprocedure(retired.name) IS NOT NULL)),
('templates.retired_backup',
  pg_catalog.to_regclass('public.notification_templates_go_backup') IS NULL),
('retired_tables.dropped',
  NOT EXISTS (SELECT FROM pg_catalog.unnest(ARRAY[
       'public.member_schedule_card_templates',
       'public.message_strings',
       'public.message_strings_id_seq',
       'public.notification_template_revisions',
       'public.notification_template_revisions_id_seq',
       'public.notification_templates',
       'public.notification_templates_id_seq',
       'public.source_observation_consumer_offsets',
       'public.youtube_channel_profiles',
       'public.youtube_community_shorts_source_posts',
       'public.youtube_notification_delivery_telemetry',
       'public.youtube_notification_delivery_telemetry_id_seq']) retired(name)
       WHERE pg_catalog.to_regclass(retired.name) IS NOT NULL)
  AND pg_catalog.to_regprocedure('public.notification_template_row_version()') IS NULL),
('event_grade.alarm_type',
  (SELECT count(*) FROM pg_catalog.pg_enum e WHERE e.enumtypid = pg_catalog.to_regtype('public.alarm_type') AND e.enumlabel = 'EVENT_GRADE') = 1),
('event_grade.objects',
  NOT EXISTS (SELECT FROM pg_catalog.unnest(ARRAY[
       'public.event_grade_catalogs',
       'public.event_grade_borders',
       'public.event_grade_requests',
       'public.event_grade_observations',
       'public.event_grade_requests_due',
       'public.event_grade_requests_pending',
       'public.event_grade_chapters_due']) required(name)
       WHERE pg_catalog.to_regclass(required.name) IS NULL)),
('event_grade.retired_targets',
  pg_catalog.to_regclass('public.event_grade_collection_targets') IS NULL
  AND pg_catalog.to_regprocedure('public.event_grade_apply_catalog_targets(text,jsonb)') IS NULL
  AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute a WHERE a.attrelid = pg_catalog.to_regclass('public.event_grade_collection_leases')
       AND a.attname = 'target_generation' AND NOT a.attisdropped)),
('event_grade.lease_chapter',
  EXISTS (SELECT FROM pg_catalog.pg_constraint WHERE conname = 'event_grade_collection_leases_chapter_fkey' AND contype = 'f'
       AND conrelid = pg_catalog.to_regclass('public.event_grade_collection_leases')
       AND confrelid = pg_catalog.to_regclass('public.event_grade_chapters') AND convalidated)),
('event_grade.functions',
  (SELECT count(*) FROM pg_catalog.pg_proc p WHERE p.oid IN (
       pg_catalog.to_regprocedure('public.event_grade_claim_catalog(text,text,integer)'),
       pg_catalog.to_regprocedure('public.event_grade_claim_cutoffs(text,text,integer,integer)'),
       pg_catalog.to_regprocedure('public.event_grade_release(text,text,bigint)'),
       pg_catalog.to_regprocedure('public.event_grade_publish(text,text,bigint,timestamp with time zone,timestamp with time zone,jsonb)')) AND p.prosecdef) = 4),
('event_grade.publish_retention',
  EXISTS (SELECT FROM pg_catalog.pg_proc p
       WHERE p.oid = pg_catalog.to_regprocedure('public.event_grade_publish(text,text,bigint,timestamp with time zone,timestamp with time zone,jsonb)')
         AND pg_catalog.strpos(p.prosrc, 'DELETE FROM public.event_grade_observations') > 0
         AND pg_catalog.strpos(p.prosrc, 'public.event_grade_consumer_offsets') > 0
         AND pg_catalog.strpos(p.prosrc, 'interval ''30 days''') > 0)),
('event_grade.regions',
  (SELECT count(*) FROM public.event_grade_regions) = 3
  AND (SELECT count(*) FROM public.event_grade_consumer_offsets) = 3),
('event_grade.public_access',
  NOT pg_catalog.has_function_privilege('public', 'public.event_grade_publish(text,text,bigint,timestamp with time zone,timestamp with time zone,jsonb)', 'EXECUTE')
  AND NOT pg_catalog.has_function_privilege('public', 'public.event_grade_claim_cutoffs(text,text,integer,integer)', 'EXECUTE')),
('event_grade.alarm_worker_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname='hololive_alarm_worker' AND NOT (
       pg_catalog.has_table_privilege(r.oid,'public.event_grade_requests','INSERT')
       AND pg_catalog.has_table_privilege(r.oid,'public.event_grade_observations','SELECT')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.event_grade_observations','INSERT')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.event_grade_observations','UPDATE')
       AND pg_catalog.has_table_privilege(r.oid,'public.event_grade_consumer_offsets','UPDATE')
       AND pg_catalog.has_table_privilege(r.oid,'public.event_grade_collection_leases','SELECT')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.event_grade_collection_leases','UPDATE')
       AND NOT pg_catalog.has_function_privilege(r.oid,'public.event_grade_publish(text,text,bigint,timestamp with time zone,timestamp with time zone,jsonb)','EXECUTE')))),
('event_grade.collector_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname='hololive_collector_c' AND NOT (
       pg_catalog.has_function_privilege(r.oid,'public.event_grade_publish(text,text,bigint,timestamp with time zone,timestamp with time zone,jsonb)','EXECUTE')
       AND pg_catalog.has_function_privilege(r.oid,'public.event_grade_claim_cutoffs(text,text,integer,integer)','EXECUTE')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.event_grade_observations','INSERT')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.event_grade_requests','SELECT')))),
('event_grade.other_role_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname IN ('hololive_scraper','hololive_runtime','hololive_collector_a','hololive_collector_b','hololive_collector_d') AND (
       pg_catalog.has_function_privilege(r.oid,'public.event_grade_publish(text,text,bigint,timestamp with time zone,timestamp with time zone,jsonb)','EXECUTE')
       OR pg_catalog.has_table_privilege(r.oid,'public.event_grade_observations','INSERT')))),
('youtube_collection.guard',
  (SELECT count(*) FROM pg_catalog.pg_trigger t WHERE NOT t.tgisinternal AND t.tgrelid IN (
       pg_catalog.to_regclass('public.youtube_collection_projection_generations'), pg_catalog.to_regclass('public.youtube_collection_targets'))) = 2
  AND (SELECT count(*) FROM pg_catalog.pg_trigger t JOIN pg_catalog.pg_proc p ON p.oid = t.tgfoid AND p.prosecdef
       WHERE NOT t.tgisinternal AND t.tgenabled IN ('O','A') AND t.tgname = 'youtube_collection_runtime_guard' AND t.tgtype = 62
       AND p.oid = pg_catalog.to_regprocedure('public.guard_youtube_collection_runtime_bundles()')
       AND t.tgrelid IN (pg_catalog.to_regclass('public.youtube_collection_projection_generations'), pg_catalog.to_regclass('public.youtube_collection_targets'))) = 2),
('youtube_collection.retired',
  NOT EXISTS (SELECT FROM pg_catalog.unnest(ARRAY[
       'public.youtube_collection_projection_guard',
       'public.youtube_collection_runtime_bundles']) retired(name)
       WHERE pg_catalog.to_regclass(retired.name) IS NOT NULL)
  AND NOT EXISTS (SELECT FROM pg_catalog.unnest(ARRAY[
       'public.refresh_youtube_collection_runtime_bundles_statement()',
       'public.refresh_youtube_collection_runtime_bundles(bigint[])',
       'public.refresh_youtube_collection_runtime_bundle_keys(bigint[],text[],text[])']) retired(name)
       WHERE pg_catalog.to_regprocedure(retired.name) IS NOT NULL)),
('youtube_collection.lock_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname='hololive_runtime' AND NOT
       pg_catalog.has_function_privilege(r.oid,'public.lock_youtube_collection_runtime_bundles()','EXECUTE'))
  AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname='hololive_scraper' AND NOT
       pg_catalog.has_function_privilege(r.oid,'public.lock_current_youtube_collection_projection()','EXECUTE'))),
('youtube_live.review_facts',
  EXISTS (SELECT FROM pg_catalog.pg_proc p
       WHERE p.oid = pg_catalog.to_regprocedure('public.youtube_live_review_source_facts(text,text,text,text,text,text,boolean,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,text,text,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,timestamp with time zone,smallint,bigint,text,bigint,timestamp with time zone,text,text,text,text,bigint,timestamp with time zone,timestamp with time zone,timestamp with time zone,boolean,boolean,text)')
         AND NOT pg_catalog.has_function_privilege('public', p.oid, 'EXECUTE')
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime'
                         AND NOT pg_catalog.has_function_privilege(r.oid, p.oid, 'EXECUTE')))),
('youtube_live.retired_review',
  NOT EXISTS (SELECT FROM pg_catalog.unnest(ARRAY[
       'public.youtube_live_review_value',
       'public.youtube_live_review_session_value',
       'public.youtube_live_review_head_value',
       'public.youtube_live_review_pending_value']) retired(name)
       WHERE pg_catalog.to_regtype(retired.name) IS NOT NULL)
  AND pg_catalog.to_regprocedure('public.youtube_live_review_receipt_value(jsonb)') IS NULL
  AND NOT EXISTS (SELECT FROM pg_catalog.pg_attribute a WHERE a.attrelid = pg_catalog.to_regclass('public.youtube_live_review_receipt_facts')
       AND a.attname = 'semantic_value' AND NOT a.attisdropped)),
('youtube_live.application_heads',
  EXISTS (SELECT FROM pg_catalog.pg_class c
       WHERE c.oid = pg_catalog.to_regclass('public.youtube_live_session_application_heads') AND c.relkind = 'r' AND c.relpersistence = 'p'
         AND (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) = 2
         AND EXISTS (SELECT FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.contype = 'p' AND k.convalidated
                     AND pg_catalog.pg_get_constraintdef(k.oid) = 'PRIMARY KEY (video_id)')
         AND EXISTS (SELECT FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.contype = 'f' AND k.convalidated
                     AND k.confrelid = pg_catalog.to_regclass('public.source_observations') AND k.confdeltype = 'c')
         AND EXISTS (SELECT FROM pg_catalog.pg_index i
                     WHERE i.indexrelid = pg_catalog.to_regclass('public.idx_youtube_live_session_application_heads_observation')
                       AND i.indrelid = c.oid AND i.indisvalid)
         AND NOT EXISTS (SELECT FROM pg_catalog.aclexplode(c.relacl) a
                         WHERE a.grantee <> c.relowner AND a.grantee IS DISTINCT FROM pg_catalog.to_regrole('hololive_runtime')::oid)
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime' AND NOT (
                         pg_catalog.has_table_privilege(r.oid, c.oid, 'SELECT') AND pg_catalog.has_table_privilege(r.oid, c.oid, 'INSERT')
                         AND pg_catalog.has_table_privilege(r.oid, c.oid, 'UPDATE')
                         AND NOT pg_catalog.has_table_privilege(r.oid, c.oid, 'DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')))
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname IN ('hololive_alarm_worker', 'hololive_scraper',
                         'hololive_collector_a','hololive_collector_b','hololive_collector_c','hololive_collector_d')
                         AND pg_catalog.has_table_privilege(r.oid, c.oid, 'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')))),
('youtube_delivery.settlement_proof',
  EXISTS (SELECT FROM pg_catalog.pg_class c
       WHERE c.oid = pg_catalog.to_regclass('public.youtube_notification_send_request')
         AND (SELECT count(*) FROM pg_catalog.pg_attribute a
              WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
                AND a.attname IN ('handoff_settled_action', 'handoff_settled_claim_xid')
                AND pg_catalog.format_type(a.atttypid, a.atttypmod) = 'text' AND NOT a.attnotnull) = 2
         AND EXISTS (SELECT FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.convalidated
                     AND k.conname = 'chk_youtube_send_request_handoff_settled'))),
('collector.session_instance',
  EXISTS (SELECT FROM pg_catalog.pg_proc p WHERE p.oid = pg_catalog.to_regprocedure('public.collector_session_instance()')
       AND NOT pg_catalog.has_function_privilege('public', p.oid, 'EXECUTE'))
  AND pg_catalog.to_regprocedure('public.youtube_collector_session_instance()') IS NULL
  AND (SELECT count(*) FROM pg_catalog.pg_proc p WHERE p.pronamespace = 'public'::regnamespace
       AND p.prokind = 'f' AND p.prosrc LIKE '%youtube_collector_session_instance%') = 0),
('collector.checkpoint_storage',
  (SELECT c.reloptions FROM pg_catalog.pg_class c WHERE c.oid = pg_catalog.to_regclass('public.source_collection_checkpoints')) = ARRAY['fillfactor=80']),
('schedule_poster.source',
  EXISTS (SELECT FROM pg_catalog.pg_constraint k
       CROSS JOIN LATERAL (SELECT pg_catalog.pg_get_constraintdef(k.oid) AS definition) source
       WHERE k.conrelid = pg_catalog.to_regclass('public.schedule_posters')
         AND k.conname = 'chk_schedule_posters_source' AND k.contype = 'c' AND k.convalidated
         AND source.definition LIKE '%''manual''::text%image_url = ''''::text%'
         AND pg_catalog.strpos(source.definition, '[^\x01-\x1F\x7F]*') > 0
         AND pg_catalog.strpos(source.definition, '''collected''::text') > 0
         AND pg_catalog.strpos(source.definition, 'image_data IS NULL') > 0)),
('schedule_poster.notices',
  EXISTS (SELECT FROM pg_catalog.pg_class c
       WHERE c.oid = pg_catalog.to_regclass('public.schedule_poster_notices') AND c.relkind = 'r' AND c.relpersistence = 'p'
         AND (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) = 10
         AND EXISTS (SELECT FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.contype = 'f' AND k.convalidated
                     AND k.confrelid = pg_catalog.to_regclass('public.schedule_posters') AND k.confdeltype = 'c')
         AND EXISTS (SELECT FROM pg_catalog.pg_index i WHERE i.indexrelid = pg_catalog.to_regclass('public.schedule_poster_notices_published_key')
                     AND i.indrelid = c.oid AND i.indisunique AND i.indisvalid AND i.indpred IS NOT NULL)
         AND EXISTS (SELECT FROM pg_catalog.pg_index i WHERE i.indexrelid = pg_catalog.to_regclass('public.schedule_poster_notices_changed_key')
                     AND i.indrelid = c.oid AND i.indisunique AND i.indisvalid AND i.indpred IS NOT NULL)
         AND NOT EXISTS (SELECT FROM pg_catalog.aclexplode(c.relacl) a
                         WHERE a.grantee <> c.relowner AND a.grantee IS DISTINCT FROM pg_catalog.to_regrole('hololive_runtime')::oid)
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime' AND NOT (
                         pg_catalog.has_table_privilege(r.oid, c.oid, 'SELECT') AND pg_catalog.has_table_privilege(r.oid, c.oid, 'INSERT')
                         AND pg_catalog.has_table_privilege(r.oid, c.oid, 'UPDATE')
                         AND NOT pg_catalog.has_table_privilege(r.oid, c.oid, 'DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')))
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname IN ('hololive_alarm_worker', 'hololive_scraper',
                         'hololive_collector_a','hololive_collector_b','hololive_collector_c','hololive_collector_d')
                         AND pg_catalog.has_table_privilege(r.oid, c.oid, 'SELECT,INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')))),
('source_observation.identity',
  EXISTS (SELECT FROM pg_catalog.pg_constraint k
       WHERE k.conrelid = pg_catalog.to_regclass('public.source_observations') AND k.conname = 'uq_source_observation_identity'
         AND k.contype = 'u' AND k.convalidated
         AND pg_catalog.pg_get_constraintdef(k.oid) = 'UNIQUE (observation_key, schema_version, contract_generation)')),
('source_observation.schedule_times',
  EXISTS (SELECT FROM pg_catalog.pg_attribute a WHERE a.attrelid = pg_catalog.to_regclass('public.source_observations')
       AND a.attname = 'schedule_observed_at' AND NOT a.attisdropped AND NOT a.attnotnull
       AND a.atttypid = pg_catalog.to_regtype('jsonb'))
  AND EXISTS (SELECT FROM pg_catalog.pg_constraint k WHERE k.conrelid = pg_catalog.to_regclass('public.source_observations')
       AND k.conname = 'chk_source_observation_schedule_observed_at' AND k.contype = 'c' AND k.convalidated
       AND pg_catalog.strpos(pg_catalog.pg_get_constraintdef(k.oid), '<= 4096') > 0)),
('source_observation.providers',
  (SELECT pg_catalog.array_agg(v.id::text || ':' || v.name ORDER BY v.id) FROM public.source_observation_providers v)
       = ARRAY['1:holodex', '2:youtubejs', '3:hololive_official']),
('source_observation.kinds',
  (SELECT pg_catalog.array_agg(v.id::text || ':' || v.name ORDER BY v.id) FROM public.source_observation_kinds v)
       = ARRAY['1:community_page', '2:video_list', '3:shorts_list', '4:live_snapshot', '5:channel_profile', '6:channel_photo', '7:schedule_snapshot', '8:channel_live_check', '9:video_live_check']),
('source_observation.completeness',
  (SELECT pg_catalog.array_agg(v.id::text || ':' || v.name ORDER BY v.id) FROM public.source_observation_completeness_values v)
       = ARRAY['1:COMPLETE', '2:PARTIAL', '3:UNKNOWN']),
('source_observation.continuity',
  (SELECT pg_catalog.array_agg(v.id::text || ':' || v.name ORDER BY v.id) FROM public.source_observation_continuity_values v)
       = ARRAY['1:CONTIGUOUS', '2:GAP_UNRESOLVED', '3:NOT_APPLICABLE']),
('source_observation.vocabulary_keys',
  (SELECT count(DISTINCT k.conrelid) FROM pg_catalog.pg_constraint k WHERE k.conrelid IN (
       pg_catalog.to_regclass('public.source_observation_providers'),
       pg_catalog.to_regclass('public.source_observation_kinds'),
       pg_catalog.to_regclass('public.source_observation_completeness_values'),
       pg_catalog.to_regclass('public.source_observation_continuity_values'))
       AND k.contype = 'u' AND k.convalidated AND pg_catalog.pg_get_constraintdef(k.oid) = 'UNIQUE (id, name)') = 4),
('source_observation.vocabulary_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_class c CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a WHERE c.oid IN (
       pg_catalog.to_regclass('public.source_observation_providers'),
       pg_catalog.to_regclass('public.source_observation_kinds'),
       pg_catalog.to_regclass('public.source_observation_completeness_values'),
       pg_catalog.to_regclass('public.source_observation_continuity_values'))
       AND a.grantee <> c.relowner
         AND (a.privilege_type <> 'SELECT' OR a.grantee NOT IN (
              SELECT r.oid FROM pg_catalog.pg_roles r WHERE r.rolname IN ('hololive_runtime', 'hololive_scraper'))))
  AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r CROSS JOIN pg_catalog.unnest(ARRAY[
       'public.source_observation_providers',
       'public.source_observation_kinds',
       'public.source_observation_completeness_values',
       'public.source_observation_continuity_values']) vocabulary(name)
       WHERE r.rolname IN ('hololive_runtime', 'hololive_scraper') AND NOT pg_catalog.has_table_privilege(r.oid, vocabulary.name, 'SELECT'))),
('source_observation.vocabulary_columns',
  (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = pg_catalog.to_regclass('public.source_observations')
       AND a.attname IN ('provider_id', 'observation_kind_id', 'completeness_id', 'continuity_id')
       AND NOT a.attisdropped AND a.attnotnull AND a.atttypid = pg_catalog.to_regtype('smallint')) = 4
  AND (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.conrelid = pg_catalog.to_regclass('public.source_observations')
       AND k.contype = 'f' AND k.convalidated AND pg_catalog.pg_get_constraintdef(k.oid) IN (
           'FOREIGN KEY (completeness_id) REFERENCES source_observation_completeness_values(id) ON DELETE RESTRICT',
           'FOREIGN KEY (continuity_id) REFERENCES source_observation_continuity_values(id) ON DELETE RESTRICT',
           'FOREIGN KEY (provider_id, observation_kind_id) REFERENCES observation_contract_generations(provider_id, observation_kind_id) ON DELETE RESTRICT')) = 3),
('source_observation.retired_columns',
  NOT EXISTS (SELECT FROM pg_catalog.pg_attribute a WHERE a.attrelid = pg_catalog.to_regclass('public.source_observations')
       AND a.attname IN ('provider', 'observation_kind', 'completeness', 'continuity', 'created_at') AND NOT a.attisdropped)
  AND pg_catalog.to_regprocedure('public.derive_source_observation_vocabulary()') IS NULL
  AND NOT EXISTS (SELECT FROM pg_catalog.pg_trigger t WHERE NOT t.tgisinternal
       AND t.tgrelid = pg_catalog.to_regclass('public.source_observations') AND t.tgname <> 'enforce_source_observation_collector_fence')),
('source_observation.contract_generations',
  (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = pg_catalog.to_regclass('public.observation_contract_generations')
       AND a.attname IN ('provider_id', 'observation_kind_id') AND a.attnotnull AND a.atttypid = pg_catalog.to_regtype('smallint')) = 2
  AND (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.conrelid = pg_catalog.to_regclass('public.observation_contract_generations')
       AND k.convalidated AND pg_catalog.pg_get_constraintdef(k.oid) IN (
           'FOREIGN KEY (provider_id, provider) REFERENCES source_observation_providers(id, name) ON DELETE RESTRICT',
           'FOREIGN KEY (observation_kind_id, observation_kind) REFERENCES source_observation_kinds(id, name) ON DELETE RESTRICT',
           'UNIQUE (provider_id, observation_kind_id)')) = 3),
('source_observation.received_index',
  EXISTS (SELECT FROM pg_catalog.pg_index i WHERE i.indexrelid = pg_catalog.to_regclass('public.idx_source_observations_kind_id_received_id')
       AND i.indrelid = pg_catalog.to_regclass('public.source_observations') AND i.indisvalid
       AND pg_catalog.pg_get_indexdef(i.indexrelid) = 'CREATE INDEX idx_source_observations_kind_id_received_id ON public.source_observations USING btree (observation_kind_id, received_at, id)')
  AND pg_catalog.to_regclass('public.idx_source_observations_kind_received_id') IS NULL
  AND pg_catalog.to_regclass('public.idx_source_application_entity_latest') IS NULL),
('source_observation.functions',
  (SELECT count(*) FROM pg_catalog.pg_proc p WHERE p.pronamespace = 'public'::pg_catalog.regnamespace
       AND p.proname IN ('enforce_source_observation_collector_fence', 'delete_youtube_content_absence_slot_retention_batch',
                         'delete_youtube_live_absence_slot_retention_batch', 'lock_source_observation',
                         'lock_source_observation_identity', 'delete_source_observation_retention_window')
       AND pg_catalog.strpos(p.prosrc, '_id') > 0
       AND p.prosrc !~ 'observation\.(provider|observation_kind|completeness|continuity)\M'
       AND p.prosrc !~ 'NEW\.provider\M') = 6),
('source_observation.retention_guard',
  EXISTS (SELECT FROM pg_catalog.pg_proc p
       WHERE p.oid = pg_catalog.to_regprocedure('public.source_observation_retention_protected_ids(bigint[])')
         AND p.provolatile = 's' AND NOT p.prosecdef AND p.proconfig = ARRAY['search_path=pg_catalog']
         AND pg_catalog.strpos(p.prosrc, 'WHERE head.observation_id = ANY(requested_ids)') > 0
         AND pg_catalog.strpos(p.prosrc, 'source_observation_applications') = 0)
  AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime'
       AND NOT pg_catalog.has_function_privilege(r.oid, 'public.source_observation_retention_protected_ids(bigint[])', 'EXECUTE'))),
('source_observation.repeat_heads',
  EXISTS (SELECT FROM pg_catalog.pg_class c
       WHERE c.oid = pg_catalog.to_regclass('public.source_observation_repeat_heads') AND c.relkind = 'r' AND c.relpersistence = 'p'
         AND (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) = 12
         AND (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.convalidated
              AND pg_catalog.pg_get_constraintdef(k.oid) IN (
                  'PRIMARY KEY (provider_id, observation_kind_id, subject_key, scope_sha256)',
                  'UNIQUE (observation_id)',
                  'FOREIGN KEY (observation_id) REFERENCES source_observations(id) ON DELETE CASCADE')) = 3
         AND NOT EXISTS (SELECT FROM pg_catalog.aclexplode(c.relacl) a
                         WHERE a.grantee <> c.relowner AND a.grantee IS DISTINCT FROM pg_catalog.to_regrole('hololive_runtime')::oid)
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime' AND NOT (
                         pg_catalog.has_table_privilege(r.oid, c.oid, 'SELECT') AND pg_catalog.has_table_privilege(r.oid, c.oid, 'INSERT')
                         AND pg_catalog.has_table_privilege(r.oid, c.oid, 'UPDATE')
                         AND NOT pg_catalog.has_table_privilege(r.oid, c.oid, 'DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN'))))),
('source_observation.repeats',
  EXISTS (SELECT FROM pg_catalog.pg_class c
       WHERE c.oid = pg_catalog.to_regclass('public.source_observation_repeats') AND c.relkind = 'r' AND c.relpersistence = 'p'
         AND (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) = 1
         AND (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.convalidated
              AND pg_catalog.pg_get_constraintdef(k.oid) IN (
                  'PRIMARY KEY (observation_id)',
                  'FOREIGN KEY (observation_id) REFERENCES source_observations(id) ON DELETE CASCADE')) = 2
         AND NOT EXISTS (SELECT FROM pg_catalog.aclexplode(c.relacl) a
                         WHERE a.grantee <> c.relowner AND a.grantee IS DISTINCT FROM pg_catalog.to_regrole('hololive_runtime')::oid)
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime' AND NOT (
                         pg_catalog.has_table_privilege(r.oid, c.oid, 'SELECT') AND pg_catalog.has_table_privilege(r.oid, c.oid, 'INSERT')
                         AND NOT pg_catalog.has_table_privilege(r.oid, c.oid, 'UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN'))))),
('source_observation.repeat_cursor',
  EXISTS (SELECT FROM pg_catalog.pg_class c
       WHERE c.oid = pg_catalog.to_regclass('public.source_observation_repeat_retention_state') AND c.relkind = 'r' AND c.relpersistence = 'p'
         AND (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped) = 2
         AND (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.convalidated
              AND pg_catalog.pg_get_constraintdef(k.oid) IN ('PRIMARY KEY (singleton)', 'CHECK (singleton)', 'CHECK ((cursor_id >= 0))')) = 3
         AND NOT EXISTS (SELECT FROM pg_catalog.aclexplode(c.relacl) a WHERE a.grantee <> c.relowner))),
('source_observation.repeat_retention',
  EXISTS (SELECT FROM pg_catalog.pg_proc p
       WHERE p.oid = pg_catalog.to_regprocedure('public.delete_source_observation_repeat_window(timestamp with time zone,integer)')
         AND p.prosecdef AND p.proconfig @> ARRAY['search_path=pg_catalog']
         AND NOT EXISTS (SELECT FROM pg_catalog.aclexplode(p.proacl) a
                         WHERE a.grantee <> p.proowner AND a.grantee IS DISTINCT FROM pg_catalog.to_regrole('hololive_runtime')::oid)
         AND NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime'
                         AND NOT pg_catalog.has_function_privilege(r.oid, p.oid, 'EXECUTE')))),
('schedule_poster.collab_withdrawn',
  EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid = pg_catalog.to_regclass('public.schedule_poster_posts')
       AND attname = 'collab_withdrawn' AND attnotnull AND NOT attisdropped AND atttypid = 'boolean'::pg_catalog.regtype)),
('youtube_schedule.description',
  EXISTS (SELECT FROM pg_catalog.pg_attribute WHERE attrelid = pg_catalog.to_regclass('public.youtube_schedule_items')
       AND attname = 'description' AND attnotnull AND NOT attisdropped AND atttypid = 'text'::pg_catalog.regtype)
  AND EXISTS (SELECT FROM pg_catalog.pg_constraint WHERE conrelid = pg_catalog.to_regclass('public.youtube_schedule_items')
       AND conname = 'chk_schedule_description' AND convalidated)),
('youtube_schedule.collab_video_index',
  EXISTS (SELECT FROM pg_catalog.pg_index WHERE indexrelid = pg_catalog.to_regclass('public.youtube_schedule_collab_video')
       AND indrelid = pg_catalog.to_regclass('public.youtube_schedule_items') AND indisvalid)),
('youtube_collab.decisions',
  EXISTS (SELECT FROM pg_catalog.pg_class c WHERE c.oid = pg_catalog.to_regclass('public.youtube_collab_decisions')
       AND c.relkind = 'r' AND c.relpersistence = 'p'
       AND (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = c.oid AND a.attnum > 0 AND NOT a.attisdropped
            AND a.attnotnull AND a.attname IN ('video_id','input_hash','model','outcome','participating','absent','uncertain','updated_at')) = 8
       AND (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.conrelid = c.oid AND k.convalidated
            AND (k.contype = 'p' OR k.conname = 'chk_collab_result')) = 2)),
('youtube_collab.views',
  (SELECT count(*) FROM pg_catalog.pg_class c WHERE c.relnamespace = 'public'::pg_catalog.regnamespace
       AND c.relkind = 'v' AND c.relname IN ('youtube_collab_inputs','youtube_confirmed_collabs')) = 2),
('youtube_collab.other_role_access',
  NOT EXISTS (
       SELECT FROM pg_catalog.pg_class c CROSS JOIN LATERAL pg_catalog.aclexplode(c.relacl) a
       WHERE c.relnamespace = 'public'::pg_catalog.regnamespace
         AND c.relname IN ('youtube_collab_decisions','youtube_collab_inputs','youtube_confirmed_collabs')
         AND a.grantee <> c.relowner AND NOT (
             (a.grantee IS NOT DISTINCT FROM pg_catalog.to_regrole('hololive_runtime')::oid AND
              (a.privilege_type = 'SELECT' OR (c.relname = 'youtube_collab_decisions' AND a.privilege_type IN ('INSERT','UPDATE'))))
             OR (a.grantee IS NOT DISTINCT FROM pg_catalog.to_regrole('hololive_alarm_worker')::oid
                 AND c.relname = 'youtube_confirmed_collabs' AND a.privilege_type = 'SELECT')))),
('youtube_collab.confirmed_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname IN ('hololive_runtime','hololive_alarm_worker')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.youtube_confirmed_collabs','SELECT'))),
('youtube_collab.runtime_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime' AND NOT (
       pg_catalog.has_table_privilege(r.oid,'public.youtube_collab_inputs','SELECT')
       AND pg_catalog.has_table_privilege(r.oid,'public.youtube_collab_decisions','SELECT')
       AND pg_catalog.has_table_privilege(r.oid,'public.youtube_collab_decisions','INSERT')
       AND pg_catalog.has_table_privilege(r.oid,'public.youtube_collab_decisions','UPDATE')))),
('x_timeline.tables',
  (SELECT count(*) FROM pg_catalog.pg_class c WHERE c.relnamespace = 'public'::pg_catalog.regnamespace
       AND c.relkind = 'r' AND c.relpersistence = 'p' AND c.relname IN ('x_timeline_targets','x_timeline_posts')) = 2
  AND (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = pg_catalog.to_regclass('public.x_timeline_targets')
       AND a.attnum > 0 AND NOT a.attisdropped AND a.attname IN ('x_user_id','wanted_from','wanted_until','due_at','collected_at',
           'covered_from','newest_entry_id','failures','last_error')) = 9
  AND (SELECT count(*) FROM pg_catalog.pg_attribute a WHERE a.attrelid = pg_catalog.to_regclass('public.x_timeline_posts')
       AND a.attnum > 0 AND NOT a.attisdropped AND a.attnotnull
       AND a.attname IN ('post_id','x_user_id','posted_at','schema_version','payload','collected_at')) = 6),
('x_timeline.constraints',
  (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.convalidated AND k.contype IN ('p','c')
        AND k.conrelid = pg_catalog.to_regclass('public.x_timeline_targets')) = 7
  AND (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.convalidated AND k.contype IN ('p','c')
        AND k.conrelid = pg_catalog.to_regclass('public.x_timeline_posts')) = 5
  AND (SELECT count(*) FROM pg_catalog.pg_constraint k WHERE k.convalidated
        AND k.conname IN ('chk_x_timeline_window','chk_x_timeline_coverage','chk_x_timeline_post_payload')) = 3
  AND EXISTS (SELECT FROM pg_catalog.pg_index WHERE indexrelid = pg_catalog.to_regclass('public.x_timeline_posts_recent')
       AND indrelid = pg_catalog.to_regclass('public.x_timeline_posts') AND indisvalid)),
('x_timeline.functions',
  (SELECT count(*) FROM pg_catalog.pg_proc p WHERE p.prosecdef AND p.proconfig @> ARRAY['search_path=pg_catalog'] AND p.oid IN (
       pg_catalog.to_regprocedure('public.x_timeline_claim(integer,integer)'),
       pg_catalog.to_regprocedure('public.x_timeline_publish(text,timestamp with time zone,timestamp with time zone,text,integer,jsonb)'),
       pg_catalog.to_regprocedure('public.x_timeline_fail(text,text,integer)'))) = 3),
('x_timeline.publish_retention',
  EXISTS (SELECT FROM pg_catalog.pg_proc p
       WHERE p.oid = pg_catalog.to_regprocedure('public.x_timeline_publish(text,timestamp with time zone,timestamp with time zone,text,integer,jsonb)')
         AND pg_catalog.strpos(p.prosrc, 'DELETE FROM public.x_timeline_posts p WHERE p.posted_at < now_at - interval ''30 days''') > 0)),
('x_timeline.public_access',
  NOT pg_catalog.has_function_privilege('public','public.x_timeline_claim(integer,integer)','EXECUTE')
  AND NOT pg_catalog.has_function_privilege('public','public.x_timeline_publish(text,timestamp with time zone,timestamp with time zone,text,integer,jsonb)','EXECUTE')
  AND NOT pg_catalog.has_function_privilege('public','public.x_timeline_fail(text,text,integer)','EXECUTE')
  AND NOT pg_catalog.has_table_privilege('public','public.x_timeline_targets','SELECT,INSERT,UPDATE,DELETE,TRUNCATE')
  AND NOT pg_catalog.has_table_privilege('public','public.x_timeline_posts','SELECT,INSERT,UPDATE,DELETE,TRUNCATE')),
('x_timeline.collector_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r
       WHERE r.rolname IN ('hololive_collector_a','hololive_collector_b','hololive_collector_c','hololive_collector_d') AND NOT (
       pg_catalog.has_function_privilege(r.oid,'public.x_timeline_claim(integer,integer)','EXECUTE')
       AND pg_catalog.has_function_privilege(r.oid,'public.x_timeline_publish(text,timestamp with time zone,timestamp with time zone,text,integer,jsonb)','EXECUTE')
       AND pg_catalog.has_function_privilege(r.oid,'public.x_timeline_fail(text,text,integer)','EXECUTE')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.x_timeline_targets','SELECT,INSERT,UPDATE,DELETE,TRUNCATE')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.x_timeline_posts','SELECT,INSERT,UPDATE,DELETE,TRUNCATE')))),
('x_timeline.runtime_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r WHERE r.rolname = 'hololive_runtime' AND NOT (
       pg_catalog.has_table_privilege(r.oid,'public.x_timeline_targets','SELECT')
       AND pg_catalog.has_table_privilege(r.oid,'public.x_timeline_targets','INSERT')
       AND pg_catalog.has_table_privilege(r.oid,'public.x_timeline_targets','UPDATE')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.x_timeline_targets','DELETE,TRUNCATE')
       AND pg_catalog.has_table_privilege(r.oid,'public.x_timeline_posts','SELECT')
       AND NOT pg_catalog.has_table_privilege(r.oid,'public.x_timeline_posts','INSERT,UPDATE,DELETE,TRUNCATE')
       AND NOT pg_catalog.has_function_privilege(r.oid,'public.x_timeline_claim(integer,integer)','EXECUTE')
       AND NOT pg_catalog.has_function_privilege(r.oid,'public.x_timeline_publish(text,timestamp with time zone,timestamp with time zone,text,integer,jsonb)','EXECUTE')
       AND NOT pg_catalog.has_function_privilege(r.oid,'public.x_timeline_fail(text,text,integer)','EXECUTE')))),
('x_timeline.other_role_access',
  NOT EXISTS (SELECT FROM pg_catalog.pg_roles r
       WHERE r.rolname IN ('hololive_scraper','hololive_alarm_worker') AND (
       pg_catalog.has_function_privilege(r.oid,'public.x_timeline_claim(integer,integer)','EXECUTE')
       OR pg_catalog.has_function_privilege(r.oid,'public.x_timeline_publish(text,timestamp with time zone,timestamp with time zone,text,integer,jsonb)','EXECUTE')
       OR pg_catalog.has_function_privilege(r.oid,'public.x_timeline_fail(text,text,integer)','EXECUTE')
       OR pg_catalog.has_table_privilege(r.oid,'public.x_timeline_targets','SELECT,INSERT,UPDATE,DELETE,TRUNCATE')
       OR pg_catalog.has_table_privilege(r.oid,'public.x_timeline_posts','SELECT,INSERT,UPDATE,DELETE,TRUNCATE'))))
) AS checks(name, ok);
