#!/bin/sh
printf '%s\n' '{"type":"loaded"}'
IFS= read -r _
printf '%s\n' '{"type":"prepared","prepared":true}'
IFS= read -r _
printf '%s\n' '{"type":"snapshot","snapshot":"x","extra":true}'
sleep 30
