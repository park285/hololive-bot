SELECT template_key, format_variant, channel_id, body
FROM notification_templates
ORDER BY template_key, format_variant, channel_id NULLS FIRST
