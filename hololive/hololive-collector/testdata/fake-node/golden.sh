#!/bin/sh
printf '%s\n' '{"type":"loaded"}'
IFS= read -r request
printf '%s\n' '{"type":"prepared","prepared":true}'
IFS= read -r request
printf '%s\n' '{"type":"snapshot","snapshot":"a\"b\\c\u0001\u001f<>&\u2028é/"}'
IFS= read -r request
printf '%s\n' '{"type":"ready","ready":true}'
IFS= read -r request
printf '%s\n' '{"type":"minted","video_id":"video-1","po_token":"tok_en-123=="}'
IFS= read -r stop
