#!/bin/sh
for record do :; done
printf '%s\n' "$$" > "$record"
printf '%s\n' '{"type":"loaded"}'
sleep 30
