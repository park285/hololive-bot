#!/usr/bin/env bash

require_checkout_head() {
    [[ "$1" != HEAD ]] || return 0
    local expected current
    expected="$(git rev-parse --verify "$1^{commit}")" || return 1
    current="$(git rev-parse --verify HEAD)" || return 1
    if [[ "${expected}" != "${current}" ]]; then
        echo "gate target $1 does not match the current checkout" >&2
        return 1
    fi
}

checkout_changed_paths() {
    git diff --no-renames --name-only -z "$1" -- &&
        git diff --no-renames --name-only -z --cached HEAD -- &&
        git diff --no-renames --name-only -z -- &&
        git ls-files --others --exclude-standard -z
}

load_changed_files() {
    mapfile -d '' -t changed_files < <(checkout_changed_paths "$1")
    wait "$!"
}

is_metadata_path() {
    case "$1" in
        hololive/*/queries/*|hololive/*/testqueries/*|hololive/*/testdata/*) return 1 ;;
        *.md|VERSION|hololive/hololive-api/VERSION|hololive/hololive-alarm-worker/VERSION) return 0 ;;
        *) return 1 ;;
    esac
}

scripttest_packages_for() {
    case "$1" in
        scripts/deploy/lib/compose-env.sh|scripts/deploy/lib/compose-services.sh|scripts/deploy/lib/collector-slots.sh|\
        scripts/deploy/lib/collector-slots.tsv|scripts/deploy/lib/require-quic-udp-buffer.sh|scripts/deploy/lib/public-bind-mounts.sh|\
        deploy/nginx/*|scripts/deploy/lib/youtubejs-node-version.sh|scripts/deploy/lib/source-revision.sh|hololive/hololive-api/scripts/bot.sh)
            echo deployenv ;;
    esac
    case "$1" in
        build-all.sh|scripts/deploy/lib/source-revision.sh|hololive/hololive-collector/Dockerfile*) echo buildscripts ;;
    esac
    case "$1" in
        scripts/logs/*) echo logscripts ;;
    esac
    case "$1" in
        scripts/runtime/set-iris-base-url.sh) echo runtimescripts ;;
    esac
    case "$1" in
        scripts/deploy/quadlet-prestart.sh|\
        scripts/deploy/lib/admin-bind.sh|scripts/deploy/lib/public-bind-mounts.sh|scripts/deploy/lib/compose-env.sh|\
        scripts/deploy/lib/postgres-capacity.sh|scripts/deploy/lib/collector-slots.sh|scripts/deploy/lib/collector-slots.tsv|\
        scripts/ci/postgres-capacity-policy.tsv|scripts/systemd/admin-dashboard-ingress.nft|scripts/deploy/testdata/ingress-firewall.json|\
        deploy/topology/hosts.conf|deploy/quadlet/hololive-bot/*)
            echo prestart ;;
    esac
    case "$1" in
        scripts/deploy/ap-completion-check.sh|scripts/deploy/ap-host-native-deploy.sh|scripts/deploy/ap-host-native-rollback.sh|\
        scripts/deploy/ap-hosts/*|scripts/deploy/lib/*|scripts/deploy/verify-exec-tree-ownership.sh|\
        scripts/logs/ap-host-native-status.sh|scripts/ci/postgres-capacity-policy.tsv|deploy/topology/hosts.conf)
            echo apnative ;;
    esac
    case "$1" in
        scripts/deploy/po-central-cutover.sh|scripts/deploy/po-central-files.txt|scripts/deploy/lib/*|deploy/quadlet/hololive-bot/*|\
        deploy/podman/iris-seoul/*|hololive/hololive-api/scripts/migrations/*|hololive/hololive-api/VERSION|\
        hololive/hololive-api/src/migration_runner/queries/lineage_head.sql|scripts/deploy/quadlet-prestart.sh|\
        scripts/ci/postgres-capacity-policy.tsv)
            echo pocentral ;;
    esac
    case "$1" in
        scripts/deploy/verify-exec-tree-ownership.sh|scripts/deploy/sync-opt-current.sh|scripts/deploy/quadlet-prestart.sh|\
        scripts/deploy/quadlet-redeploy-service.sh|scripts/deploy/quadlet-rollback-service.sh|scripts/deploy/lib/*|\
        scripts/ci/postgres-capacity-policy.tsv|scripts/systemd/*|deploy/*|hololive/hololive-api/scripts/init-db/*|\
        hololive/hololive-api/src/db_migrate/queries/bootstrap_writer_admission.sql)
            echo syncopt ;;
    esac
    case "$1" in
        scripts/deploy/quadlet-redeploy-service.sh|scripts/deploy/quadlet-rollback-service.sh|scripts/deploy/lib/*|\
        scripts/ci/postgres-capacity-policy.tsv|deploy/quadlet/*)
            echo quadlet ;;
    esac
    case "$1" in
        scripts/build/build-hololive-collector.sh|scripts/build/check-hololive-collector-artifact.sh|\
        scripts/build/build-rust-artifact.sh|scripts/build/check-rust-artifact.sh|\
        scripts/ci/python-runtime.sh|scripts/ci/python-runner.sh|.python-version|rust-toolchain.toml)
            echo collectorartifact ;;
    esac
    case "$1" in
        hololive/hololive-collector/Dockerfile|hololive/hololive-collector/Dockerfile.dockerignore|\
        scripts/build/cross-toolchain.sh|scripts/build/runtime-root.sh|\
        hololive/hololive-collector/Dockerfile.po-sandbox|hololive/hololive-collector/Dockerfile.po-sandbox.dockerignore|\
        hololive/hololive-alarm-worker/Dockerfile|hololive/hololive-alarm-worker/Dockerfile.dockerignore|\
        hololive/hololive-collector/po-sandbox/package.json|hololive/hololive-collector/po-sandbox/package-lock.json|\
        hololive/hololive-collector/po-sandbox/src/*|hololive/hololive-collector/youtubejs/package.json|\
        hololive/hololive-collector/youtubejs/package-lock.json|hololive/hololive-collector/youtubejs/src/*|\
        hololive/hololive-collector/eventgrade/server.mjs|hololive/hololive-alarm-worker/xspaces/package.json|\
        hololive/hololive-alarm-worker/xspaces/package-lock.json|hololive/hololive-alarm-worker/xspaces/src/*)
            echo imagepermissions ;;
    esac
}

configure_scripttest_packages() {
    local file package
    local -A scripttest=()
    SCRIPTTEST_PACKAGES=(--tests)
    case "${LOCAL_CI_SCRIPTTEST_SCOPE}" in
        all) return 0 ;;
        changed) ;;
        *)
            echo "unsupported LOCAL_CI_SCRIPTTEST_SCOPE=${LOCAL_CI_SCRIPTTEST_SCOPE}; expected all or changed" >&2
            return 1
            ;;
    esac

    for file in "${changed_files[@]}"; do
        if is_metadata_path "${file}"; then
            continue
        fi
        case "${file}" in
            hololive/hololive-scripttest/src/*|hololive/hololive-scripttest/Cargo.toml|Cargo.toml|Cargo.lock|rust-toolchain.toml|\
            scripts/ci/local-ci*.sh|scripts/ci/run-script-tests.sh|scripts/ci/pre-push-gate.sh)
                return 0
                ;;
            hololive/hololive-scripttest/tests/*)
                package="${file#hololive/hololive-scripttest/tests/}"
                package="${package%%/*}"
                scripttest[${package%.rs}]=1
                continue
                ;;
        esac
        while read -r package; do
            scripttest[${package}]=1
        done < <(scripttest_packages_for "${file}")
    done

    SCRIPTTEST_PACKAGES=()
    for package in "${!scripttest[@]}"; do
        SCRIPTTEST_PACKAGES+=(--test "${package}")
    done
}
