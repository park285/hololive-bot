SELECT id, payload FROM alarm_dispatch_events WHERE id = ANY($1)
