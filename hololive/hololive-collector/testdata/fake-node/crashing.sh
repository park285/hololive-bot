#!/bin/sh
printf '%s\n' '{"type":"loaded"}'
IFS= read -r _
exit 3
