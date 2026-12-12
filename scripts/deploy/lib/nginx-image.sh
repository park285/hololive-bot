#!/usr/bin/env bash

verify_nginx_image_version() {
    local image="$1" expected="$2" actual
    shift 2
    actual="$(podman run "$@" --rm --pull=never --network=none --read-only --entrypoint nginx "$image" -v 2>&1)" || {
        printf '[ERROR] could not verify nginx image %s\n' "$image" >&2
        return 1
    }
    [[ "$actual" == "nginx version: nginx/${expected}" ]] || {
        printf '[ERROR] nginx image version mismatch: expected %s, got %s\n' "$expected" "$actual" >&2
        return 1
    }
}
