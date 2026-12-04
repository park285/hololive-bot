#!/bin/sh
printf '%s\n' '{"type":"loaded"}'
IFS= read -r request
printf '%s\n' '{"type":"prepared","prepared":true}'
IFS= read -r request
printf '%s\n' '{"type":"snapshot","snapshot":"snapshot-value"}'
IFS= read -r request
printf '%s\n' '{"type":"ready","ready":true}'
IFS= read -r request
printf '%s\n' '{"type":"minted","video_id":"video","po_token":"token;injected"}'
sleep 30
