#!/bin/sh
for gate do :; done
IFS= read -r release < "$gate"
printf '%s\n' '{"type":"loaded"}'
IFS= read -r stop
