#!/bin/sh
chunk='0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef'
line="${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}${chunk}"
i=0
while [ "$i" -lt 128 ]; do
printf '%s\n' "$line" >&2
i=$((i + 1))
done
printf 'TAIL_MARKER_128K_END\n' >&2
printf '%s\n' '{"type":"loaded"}'
sleep 30
