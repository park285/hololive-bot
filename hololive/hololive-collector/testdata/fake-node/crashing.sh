#!/bin/sh
printf '%s\n' '{"type":"loaded"}'
IFS= read -r request
exit 3
