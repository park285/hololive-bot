WITH epoch3(filename, checksum) AS (VALUES
    ('001_schema_epoch3_baseline.sql','788a04b9eba0b65f247258f3319ed0a672ada38cbbaf8ac0ac99554281e8e286'),
    ('002_drop_x_space_login_attempts.sql','8c92cd133a076a901733322fa82fa46bc47dbf16019af50348516e30aaaf224a'),
    ('003_source_retention_protected_set.sql','ed941bd0d81d74f3a6eaabd52b1c8607da7f0e032dc411fdf9f3cec9ce81b810'),
    ('004_source_application_natural_key.sql','53c8206fffd0e4742538b79d34a76b2d8f0452415b84c32ac3099db23216307e'),
    ('005_youtube_collection_candidate_next_due.sql','db2b40fc17db9a1779545de7d147e06c9548e5849716b1c3fc49c6e0b4baf037'),
    ('006_drop_bot_reply_outbox_message_index.sql','d4b690eeefd9203ed0c47b24dc186092a34783569bb592dc0d741207f0b31cae'),
    ('007_narrow_send_route_and_alarm_types_checks.sql','51f7dccf3b09f69b29a6f5cd6a26d1f67b4262a4c1f0be36815ff8372aae9e5a'),
    ('008_youtubejs_live_contract_generation.sql','30acd1d456ee401d71eba0a93517404034a7635b6d80e8e3ea990142b74854fa'),
    ('009_drop_llm_feature_storage.sql','83df2a06cb12cd4bb46807284eba5bf9fdf1fe1cd069b79a2db8700b21d83eec'),
    ('010_member_schedule_posters.sql','eb913e470437164f4905c1794f02642a78f38102712b1da9a6791bbbcd79a39e'),
    ('011_help_schedule_poster.sql','a8249113fa95e3e22d59ba186eb25aec7ed7920eb64d950dbe18badbdce08f3a'),
    ('012_schedule_poster_keep_translation.sql','b374445ecde1d2e78566ba05a5b71ab11ee2440b3a171231f8761d3b86f30747'),
    ('013_schedule_poster_source.sql','37afd5787f566749be2262ebf34d358cffd2f0a9f8492b92b10699e4163edc77'),
    ('014_schedule_poster_thumbnail.sql','d9047b2eb8c80caf8f53e552308cb3590f55303cec8e568d321c3595a61085f9'),
    ('015_schedule_poster_translation_inputs.sql','05292f941572e236be4f82ce1d95adff20a2fa947ee9561adf830db993600885'),
    ('016_schedule_poster_message_strings.sql','de794461fb964aaacdba61627d78d48f356b374bbede4a9d1fd3a8094d243155'),
    ('017_schedule_poster_review_request.sql','c1863b05f38263c68c29e0f48b6fc4425dde201c61eed6e320af607acf36a3a7'),
    ('018_schedule_poster_review_request_reason.sql','6ce8d45114f623d84daf25150eb1c8e71be5116a2ac5b941327c48b9afe86b11'),
    ('019_schedule_poster_rows.sql','fb217ad81204a967a4fb0f75e5d09ee1af68bef2893d765f184faabce14bef86'),
    ('020_schedule_poster_changes.sql','1916fea51e371f4e21032239bd7a7b32bdb2007d47004dcb1ab26b52af837692'),
    ('021_youtube_broadcast_type_decisions.sql','50fbc55f4eb1aad9f1e833a77bdf04ff81bb2a4d3266034bbd64fe94ca8136b1'),
    ('022_drop_birthday_stream_template.sql','7ccd0d3d53a4a545e2eb6b39304a0412b6cecb11a8d5b7ede02abae495f2f740'),
    ('023_schedule_poster_not_found_text.sql','b636c62e118003d501355e4e3f9d77fb3668814fc2ca5c203041545a28302166'),
    ('024_schedule_poster_image.sql','99ed41f85520f5d6a8bd347d14e646b03e394c5edf58d32134eb4b17adb11a02'),
    ('025_bot_command_error_message_strings.sql','dfe0993c034e696015773448d04feb66845408ba0f9dcde1f419ca1e3f826159'),
    ('026_schedule_poster_polish_memo.sql','c504232b68088d11c8c3a476e2361e8a689aacc1b35ac030cd788bcc1cea817e'),
    ('027_schedule_poster_post_channels.sql','0655fb76dcc065b17e8c2fc65ec9080ef98b9d428ed4cb162d9ad8b66d92854e'),
    ('028_collector_database_identity_fence.sql','97d9a25b04a27ccafee3b5a3fc5a35ae984ae4eab6311363d31b9ec469896d01'),
    ('029_alarm_worker_database_role.sql','9883c4840f456d5acd393337f492dca415f6f57b75b8b3e00daab69935b016c6'),
    ('030_collector_identity_owner_token.sql','6166d04495fd2554c91d72b972ed645d7d693c580c18bcbba245976b127a7113'),
    ('031_retire_holodex_channel_profile.sql','e86e5e2dd144aeeea3b2be5f64aff2cb7963efd79ac0771cc337d01a66d073c4'),
    ('032_schedule_poster_template.sql','5d0f4199d01427c4bd4ed19a48e39e7e9f6c28f1b8b95bd8ac668154cd380632')
), epoch4(filename, checksum) AS (VALUES
    ('001_schema_epoch4_baseline.sql','78a73440d7d8bfa24f663e64797f1198e4b44af0e9da336ea348e9b9aac14ed1'),
    ('002_epoch4_event_grade.sql','1ead45a5a3d76709a5a0c4f8c098dc9e0771630f0d9ef11fcfade3907933569b'),
    ('003_epoch4_collector_session_instance.sql','67f2191c7e04819d277c1c4c1658b309cde4657cf74f66287b40716ae4646335'),
    ('004_epoch4_retire_row_triggers.sql','b0de748b370ab05e08e66d67c1f101c79c3ac6b04eaaa3a09ab785acda3a3b2a'),
    ('005_epoch4_retire_shadow_state.sql','944845862b4f491aeb01d7148e999197c799d536e5a99a5faeccff3f1c6bdee3'),
    ('006_epoch4_bot_webhook_nonces.sql','809b4884ff68b8870fe0e1b71f3dad7f329c938bff4388a127cc6e3d4edcd346'),
    ('007_epoch4_kakao_room_delivery_pauses.sql','6f4b92b236273703b262dfb0b1f155f4ff4040fc445e5f22029c952b01d314a2'),
    ('008_epoch4_retention_protected_set.sql','93e8c465bee8d67fc0733c4a2ed29657c8a88855912789a7601e8dc0ef6b5a4f'),
    ('009_epoch4_schedule_poster_notices.sql','c475d9f4e0113cdc35352b8f0164343bb92aebf663c1dda35f489c62aaff4842'),
    ('010_epoch4_source_observation_index_shrink.sql','10e3540c70a87ebab6764c8c8a3b89253177c071e1f08fd22472405e0519a65d'),
    ('011_epoch4_source_observation_schedule_relocation.sql','1eed11a60e83a74ede048078fc72a959c58027316a5f1a18be8bb886b0e32f7f'),
    ('012_epoch4_source_observation_vocabulary_ids.sql','c41b520f23b98cdfb45231abaa3342d1e9655f6dc91ce89e7ac5393bfbeec791'),
    ('013_epoch4_source_observation_vocabulary_text_retire.sql','4cb974fcb4e486b143cf663a9be4860021e120d6c6fa8fef1b7d4a1f749f453f'),
    ('014_epoch4_bot_plane_postgres_retire.sql','1ef978023df601de768afac4031abc7b5f5f59262297644cd0a4f2f3c13973a2'),
    ('015_epoch4_schedule_poster_manual_source.sql','7ba51a1d39a7bf8e426a5cff824befd652e9ed1fc3d4fc1613899ec7d8dfdc0d'),
    ('016_epoch4_schedule_poster_manual_text_source.sql','f5a4fe5a570a39eeb86a60432131122ef8e986c57da9ae16d91a55c11648d4f7'),
    ('017_epoch4_source_observation_repeat_compaction.sql','585c260fbe152b158d3c6ffda7af9ef4a24e182bae15960c1a58870c5b6567a4'),
    ('018_epoch4_notification_template_minijinja.sql','135c167626eecd4a8947ecb34d537df86feb2e22d291cdd2d77c2b8d8d0ea06e'),
    ('019_epoch4_handoff_settlement_proof.sql','f05fdfbab225a1f0b1b0ce850567677889faff9cdf2968dfed9017d58f769e12'),
    ('020_epoch4_drop_notification_template_go_backup.sql','a3b26f465b10e56045c12a625c78756738a2ab30c12bc6e6575eee0f8ba9854e'),
    ('021_epoch4_alarm_kakao_card_route.sql','5789bdfa799586c5eee78a945a28c87ce23a9e4b4bd09f68d553adf817298ad4'),
    ('022_epoch4_schedule_poster_collected_source.sql','2d82edd1095319ee35d04a64f56ca1148a5efc24a7856ffd1857789134229f87'),
    ('023_epoch4_event_grade_observation_retention.sql','5ac0b86cac62d95fc25005d817a66aa32c1a34e5ee5c28ddd4f0b59f823546d0')
), active AS (
    SELECT split_part(line,'  ',2) AS filename, split_part(line,'  ',1) AS checksum, ordinal
    FROM unnest(string_to_array($1::text, E'\n')) WITH ORDINALITY AS f(line,ordinal)
), receipts AS (
    SELECT m.filename, c.checksum_sha256::text AS checksum,
           m.filename IS NOT NULL AND m.applied_at IS NOT NULL AND c.filename IS NOT NULL AND c.recorded_at IS NOT NULL AS paired
    FROM public.schema_migrations m FULL JOIN public.schema_migration_checksums c USING (filename)
), state AS (
    SELECT count(*) AS total, count(DISTINCT r.filename) AS names, bool_and(r.paired) AS complete,
           count(e3.filename) AS origin3, count(e4.filename) AS history4,
           count(*) FILTER (WHERE e4.filename = '001_schema_epoch4_baseline.sql') AS origin4,
           count(*) FILTER (WHERE a.ordinal = 1) AS origin5,
           count(*) FILTER (WHERE a.ordinal > 1) AS suffix, coalesce(max(a.ordinal),1) AS last
    FROM receipts r LEFT JOIN epoch3 e3 USING (filename, checksum)
    LEFT JOIN epoch4 e4 USING (filename, checksum)
    LEFT JOIN active a ON a.filename = r.filename AND a.checksum = r.checksum
), lineage AS (
    SELECT CASE
        WHEN complete IS NOT TRUE OR names <> total OR last <> suffix + 1 THEN 0
        WHEN origin3 = (SELECT count(*) FROM epoch3) AND origin4 = 0 AND history4 = (SELECT count(*) - 1 FROM epoch4)
             AND total = origin3 + history4 + suffix THEN 3
        WHEN history4 = (SELECT count(*) FROM epoch4) AND total = history4 + suffix THEN 4
        WHEN origin5 = 1 AND total = 1 + suffix THEN 5
        ELSE 0 END AS epoch, suffix, total
    FROM state
)
SELECT epoch, suffix::integer AS applied, (SELECT count(*) FROM active) - 1 - suffix AS pending, total
FROM lineage
WHERE (SELECT count(*) FROM pg_catalog.pg_class WHERE oid IN ('public.schema_migrations'::regclass, 'public.schema_migration_checksums'::regclass) AND relkind = 'r') = 2
  AND NOT EXISTS (SELECT FROM pg_catalog.pg_index WHERE NOT (indisvalid AND indisready AND indislive));
