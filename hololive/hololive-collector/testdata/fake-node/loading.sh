#!/bin/sh
for gate do :; done
IFS= read -r _ < "$gate"
printf '%s\n' '{"type":"loaded"}'
IFS= read -r _
