#!/bin/sh
for record do :; done
printf '%s\n' "$$" > "$record"
setsid sh -c 'printf "%s\n" "$$" > "$1.holder"; exec sleep 30' _ "$record" </dev/null >/dev/null &
printf '%s\n' '{"type":"loaded"}'
sleep 30
