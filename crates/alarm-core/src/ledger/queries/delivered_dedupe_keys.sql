SELECT dedupe_key
FROM alarm_dispatch_deliveries
WHERE dedupe_key = ANY($1::TEXT[])
