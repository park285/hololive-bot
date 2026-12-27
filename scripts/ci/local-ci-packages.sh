#!/usr/bin/env bash

require_checkout_head() {
    [[ "$1" != HEAD ]] || return 0
    local expected current
    expected="$(git rev-parse --verify --end-of-options "$1^{commit}")" || return 1
    current="$(git rev-parse --verify HEAD)" || return 1
    if [[ "${expected}" != "${current}" ]]; then
        echo "gate target $1 does not match the current checkout" >&2
        return 1
    fi
}

checkout_changed_paths() {
    git diff --no-ext-diff --no-renames --name-only -z "$1" -- &&
        git diff --no-ext-diff --no-renames --name-only -z --cached HEAD -- &&
        git diff --no-ext-diff --no-renames --name-only -z -- &&
        git ls-files --others --exclude-standard -z
}

is_metadata_path() {
    case "$1" in
        hololive/*/queries/*|hololive/*/testqueries/*|hololive/*/testdata/*|crates/*/queries/*|crates/*/testqueries/*|crates/*/testdata/*) return 1 ;;
        *.md|VERSION|hololive/hololive-api/VERSION|hololive/hololive-alarm-worker/VERSION) return 0 ;;
        *) return 1 ;;
    esac
}

is_rust_test_source() {
    case "$1" in
        tests/*.rs|benches/*.rs|src/tests.rs|src/*/tests.rs|src/tests/*.rs|src/*/tests/*.rs) return 0 ;;
        *) return 1 ;;
    esac
}

scripttest_packages_for() {
    SCRIPTTEST_MATCHES=()
    case "$1" in
        scripts/deploy/lib/compose-env.sh|scripts/deploy/lib/compose-services.sh|scripts/deploy/lib/collector-slots.sh|\
        scripts/deploy/lib/collector-slots.tsv|scripts/deploy/lib/require-quic-udp-buffer.sh|scripts/deploy/lib/public-bind-mounts.sh|\
        hololive/hololive-api/Dockerfile|hololive/hololive-alarm-worker/Dockerfile|hololive/hololive-collector/Dockerfile|\
        deploy/quadlet/hololive-bot/*.container|deploy/podman/iris-seoul/*.container|deploy/podman/kapu/*.container|\
        deploy/nginx/*|scripts/deploy/lib/youtubejs-node-version.sh|scripts/deploy/lib/source-revision.sh)
            SCRIPTTEST_MATCHES+=(deployenv) ;;
    esac
    case "$1" in
        VERSION|hololive/hololive-api/VERSION|hololive/hololive-alarm-worker/VERSION|\
        build-all.sh|scripts/publish-release.sh|scripts/deploy/lib/source-revision.sh|scripts/deploy/lib/nginx-image.sh)
            SCRIPTTEST_MATCHES+=(buildscripts) ;;
    esac
    case "$1" in
        scripts/logs/*|scripts/deploy/lib/compose-services.sh|scripts/deploy/lib/collector-slots.sh|scripts/deploy/lib/collector-slots.tsv)
            SCRIPTTEST_MATCHES+=(logscripts) ;;
    esac
    case "$1" in
        scripts/runtime/*|crates/alarm-core/src/ledger/queries/claim_due.sql|crates/alarm-core/src/ledger/queries/delivery_ready_predicate.sql|\
        crates/alarm-core/src/ledger/queries/alarm_dispatch_retention_delete_*.sql|crates/alarm-core/src/ledger/queries/delete_orphan_events.sql|\
        crates/alarm-youtube/src/youtube/queries/fanout_claim.sql)
            SCRIPTTEST_MATCHES+=(runtimescripts) ;;
    esac
    case "$1" in
        scripts/deploy/collector-pause.sh|scripts/deploy/ap-completion-check.sh|scripts/deploy/lib/ap-host.sh|\
        scripts/deploy/lib/collector-slots.sh|scripts/deploy/lib/collector-slots.tsv|scripts/deploy/ap-hosts/*)
            SCRIPTTEST_MATCHES+=(collectorpause) ;;
    esac
    case "$1" in
        scripts/deploy/quadlet-prestart.sh|\
        scripts/deploy/lib/admin-bind.sh|scripts/deploy/lib/public-bind-mounts.sh|scripts/deploy/lib/compose-env.sh|\
        scripts/deploy/lib/postgres-endpoint.sh|scripts/deploy/lib/quadlet-environment.py|\
        scripts/deploy/lib/postgres-capacity.sh|scripts/deploy/lib/collector-slots.sh|scripts/deploy/lib/collector-slots.tsv|\
        scripts/ci/postgres-capacity-policy.tsv|scripts/systemd/admin-dashboard-ingress.nft|scripts/deploy/testdata/ingress-firewall.json|\
        deploy/topology/hosts.conf|deploy/quadlet/hololive-bot/*|hololive/hololive-api/VERSION)
            SCRIPTTEST_MATCHES+=(prestart) ;;
    esac
    case "$1" in
        scripts/deploy/ap-completion-check.sh|scripts/deploy/ap-host-native-deploy.sh|scripts/deploy/ap-host-native-rollback.sh|\
        scripts/deploy/ap-hosts/*|scripts/deploy/lib/*|scripts/deploy/verify-exec-tree-ownership.sh|\
        scripts/logs/ap-host-native-status.sh|scripts/ci/postgres-capacity-policy.tsv|deploy/topology/hosts.conf)
            SCRIPTTEST_MATCHES+=(apnative) ;;
    esac
    case "$1" in
        scripts/deploy/po-central-cutover.sh|scripts/deploy/po-central-files.txt|scripts/deploy/lib/*|deploy/quadlet/hololive-bot/*|\
        deploy/podman/iris-seoul/*|hololive/hololive-api/scripts/migrations/*|hololive/hololive-api/VERSION|\
        hololive/hololive-api/src/migration_runner/queries/lineage_head.sql|scripts/deploy/quadlet-prestart.sh|\
        scripts/ci/postgres-capacity-policy.tsv)
            SCRIPTTEST_MATCHES+=(pocentral) ;;
    esac
    case "$1" in
        scripts/deploy/verify-exec-tree-ownership.sh|scripts/deploy/sync-opt-current.sh|scripts/deploy/quadlet-prestart.sh|\
        scripts/deploy/quadlet-redeploy-service.sh|scripts/deploy/quadlet-rollback-service.sh|scripts/deploy/lib/*|\
        scripts/ci/postgres-capacity-policy.tsv|scripts/systemd/*|deploy/*|hololive/hololive-api/scripts/init-db/*|\
        hololive/hololive-api/VERSION|hololive/hololive-api/src/migration_runner/queries/lineage_head.sql|\
        hololive/hololive-api/src/db_migrate/queries/bootstrap_writer_admission.sql)
            SCRIPTTEST_MATCHES+=(syncopt) ;;
    esac
    case "$1" in
        scripts/deploy/quadlet-redeploy-service.sh|scripts/deploy/quadlet-rollback-service.sh|scripts/deploy/lib/*|\
        scripts/ci/postgres-capacity-policy.tsv|deploy/quadlet/*|hololive/hololive-api/scripts/migrations/*|\
        hololive/hololive-api/src/migration_runner/queries/lineage_head.sql)
            SCRIPTTEST_MATCHES+=(quadlet) ;;
    esac
    case "$1" in
        scripts/build/build-hololive-collector.sh|scripts/build/check-hololive-collector-artifact.sh|\
        scripts/build/rust-artifacts.json|scripts/build/build-rust-artifact.sh|scripts/build/check-rust-artifact.sh|scripts/build/check-rust-artifact.py|\
        scripts/ci/python-runtime.sh|scripts/ci/python-runner.sh|.python-version|rust-toolchain.toml)
            SCRIPTTEST_MATCHES+=(collectorartifact) ;;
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
            SCRIPTTEST_MATCHES+=(imagepermissions) ;;
    esac
}

select_scripttest_packages() {
    local file package rest
    local -A scripttest=()
    for file in "$@"; do
        if [[ ! -f "$file" || "$file" == scripts/ci/* || "$file" == .github/* ]]; then
            return 0
        fi
        if [[ "$file" == *.md ]] && is_metadata_path "$file"; then
            continue
        fi
        case "${file}" in
            hololive/hololive-scripttest/src/*|hololive/hololive-scripttest/Cargo.toml|Cargo.toml|Cargo.lock|rust-toolchain.toml)
                return 0
                ;;
            hololive/hololive-scripttest/tests/*)
                package="${file#hololive/hololive-scripttest/tests/}"
                package="${package%%/*}"
                package="${package%.rs}"
                [[ "$package" =~ ^[a-zA-Z0-9_][a-zA-Z0-9_-]*$ ]] || return 0
                if [[ ! -f "hololive/hololive-scripttest/tests/${package}/main.rs" && ! -f "hololive/hololive-scripttest/tests/${package}.rs" ]]; then
                    return 0
                fi
                scripttest[${package}]=1
                continue
                ;;
        esac
        scripttest_packages_for "${file}"
        if (( ${#SCRIPTTEST_MATCHES[@]} == 0 )); then
            case "$file" in
                crates/*/src/*.rs|hololive/*/src/*.rs|crates/*/tests/*.rs|hololive/*/tests/*.rs)
                    rest=${file#*/}
                    [[ -f "${file%%/*}/${rest%%/*}/Cargo.toml" ]] && continue ;;
            esac
            return 0
        fi
        for package in "${SCRIPTTEST_MATCHES[@]}"; do
            scripttest[$package]=1
        done
    done

    printf '%s\n' "${!scripttest[*]}"
}
