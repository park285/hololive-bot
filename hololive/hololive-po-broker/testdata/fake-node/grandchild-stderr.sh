#!/bin/sh
for out do :; done
setsid sh -c 'printf "%s\n" "$$" > "$1"; exec sleep 30' _ "$out" </dev/null >/dev/null &
printf 'from-worker\n' >&2
IFS= read -r _
