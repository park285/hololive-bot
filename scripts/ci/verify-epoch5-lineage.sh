#!/usr/bin/env bash
set -euo pipefail
umask 077
root=$(cd -- "$(dirname -- "$0")/../.." && pwd -P)
work=$(mktemp -d)
sock="$work/run"
cid=''
cleanup() {
  if [[ -n "$cid" ]]; then podman rm -f "$cid" >/dev/null; fi
  if [[ -d "$sock" ]]; then podman unshare rm -rf -- "$sock"; fi
  rm -rf -- "$work"
}
trap cleanup EXIT
image=docker.io/library/postgres:19.0-alpine@sha256:6b82e2d3451fb17269ec8993e3aaad8e02f8d729c8c207a0a3cb83a3e938b6b8
fixtures="$root/scripts/ci/testdata/epoch5"
lineage_fixture="$root/hololive/hololive-dbtest/testdata/epoch5-lineage.sql.gz"
fixture_started='2026-12-09 00:34:20.224708+00'
mkdir "$sock"
chmod 0777 "$sock"
cid=$(podman run -d --pull=never --network=none --tmpfs /var/lib/postgresql:rw,size=2g --memory=3g --cpus=2 \
  -v "$sock:/var/run/postgresql:z" -e POSTGRES_HOST_AUTH_METHOD=trust -e 'POSTGRES_INITDB_ARGS=--locale-provider=builtin --builtin-locale=C.UTF-8' "$image" -c listen_addresses='' -c shared_preload_libraries=pg_stat_statements -c max_wal_size=256MB)
for ((n=0; n<100; n++)); do
  if podman exec "$cid" sh -c 'test "$(cat /proc/1/comm)" = postgres && pg_isready -q -U postgres'; then break; fi
  sleep 0.2
done
mkdir "$work/future"
git -C "$root" ls-files -z --cached --others --exclude-standard |
  (cd "$root" && tar --null --ignore-failed-read -T - -cf -) | tar -xf - -C "$work/future"
future="$work/future/hololive/hololive-api/scripts/migrations"
target="${EPOCH5_LINEAGE_TARGET_DIR:-$root/target/epoch5-lineage}"
build_future() {
  local bin=$1 executable
  shift
  executable=$(
    cd "$work/future" &&
      CARGO_TARGET_DIR="$target" cargo build --locked --quiet --profile dev -p hololive-api --bin db-migrate "$@" \
        --message-format=json-render-diagnostics |
        jq -ner '[inputs | select(.reason == "compiler-artifact" and .target.kind == ["bin"] and .target.name == "db-migrate") | .executable // empty] | select(length == 1) | .[]'
  )
  cp -- "$executable" "$work/$bin"
}
build_future head
baseline=001_schema_epoch5_baseline.sql
find "$future" "$future/contracts" -maxdepth 1 -name '*.sql' ! -name "$baseline" -delete
printf '001 %s\n' "$baseline" >"$future/manifest.txt"
build_future epoch5
step1=002_epoch5_test_memo.sql
step2=003_epoch5_test_revision.sql
cp "$fixtures/$step1" "$future/$step1"
cp "$fixtures/contracts/$step1" "$future/contracts/$step1"
printf '002 %s\n' "$step1" >>"$future/manifest.txt"
build_future plus1
cp "$fixtures/$step2" "$future/$step2"
cp "$fixtures/contracts/$step2" "$future/contracts/$step2"
printf '003 %s\n' "$step2" >>"$future/manifest.txt"
build_future plus2
build_future plus2-deploy --features deployment-only
step3=004_epoch5_test_preservation.sql
cp "$fixtures/$step3" "$future/$step3"
cp "$future/contracts/$step2" "$future/contracts/$step3"
printf '004 %s\n' "$step3" >>"$future/manifest.txt"
build_future altered
printf '001 %s\n002 %s\n003 %s\n' 001_schema_epoch5_baseline.sql "$step1" "$step2" >"$future/manifest.txt"
. "$root/scripts/deploy/lib/migration-receipts.sh"
collector_proof() {
  local db=$1 position=$2
  migration_collector_proof "$work/future" "$position" | podman exec -i "$cid" psql -U hololive_migrator -d "$db" -XqAtv ON_ERROR_STOP=1 -f -
}
sql() { podman exec -i "$cid" psql -U postgres -XAtqv ON_ERROR_STOP=1 -d "$@"; }
run() {
  local db=$1 bin=$2
  shift 2
  env -i PATH="$PATH" PGHOST="$sock" PGUSER=hololive_migrator PGPASSWORD=fixture PGSSLMODE=disable \
    PGDATABASE="$db" PGOPTIONS="${fixture_options:-}" "$work/$bin" "$@"
}
sql postgres <"$fixtures/postgres.sql"
sql base <"$fixtures/base.sql"
podman exec -i "$cid" psql -U postgres_admin -Xqv ON_ERROR_STOP=1 -d base <"$root/hololive/hololive-api/src/db_migrate/queries/bootstrap_writer_admission.sql"
gzip -dc -- "$lineage_fixture" | podman exec -i "$cid" psql -U postgres -Xqv ON_ERROR_STOP=1 -d postgres >/dev/null
clone() { sql postgres -c "CREATE DATABASE $1 TEMPLATE $2 OWNER hololive_migrator"; }
started=$fixture_started
clone fresh base
run fresh epoch5 --initialize
expected=$(sha256sum "$root/hololive/hololive-api/scripts/migrations/$baseline"); expected=${expected%% *}
[[ $(sql fresh -c "SELECT filename || ' ' || checksum_sha256 FROM schema_migrations FULL JOIN schema_migration_checksums USING(filename)") == "$baseline $expected" ]]
for db in hololive epoch4 fresh; do
  case "$db" in
    hololive) count=54 ;;
    epoch4) count=23 ;;
    fresh) count=1 ;;
  esac
  [[ $(sql "$db" -c 'SELECT count(*) FROM schema_migrations JOIN schema_migration_checksums USING(filename)') == "$count" ]]
  run "$db" epoch5 --check
  run "$db" epoch5 | grep -F "applied=0 skipped=$count total=$count"
done
same_result() {
  local fresh=$1 db schema_db
  sql postgres -c "CREATE DATABASE ${fresh}_restored TEMPLATE template0 OWNER hololive_migrator"
  podman exec "$cid" pg_dump -U postgres -Fc "$fresh" | podman exec -i "$cid" pg_restore -U postgres --exit-on-error -d "${fresh}_restored"
  for db in "$@"; do
    schema_db=$db
    if [[ "$db" == "$fresh" ]]; then schema_db=${fresh}_restored; fi
    podman exec "$cid" pg_dump -U postgres --restrict-key=fixture --schema-only --exclude-table=public.schema_migrations \
      --exclude-table=public.schema_migration_checksums "$schema_db" | sed '/^[[:space:]]*--/d' >"$work/$db.schema"
    sql "$db" -v "started=$started" <"$root/hololive/hololive-dbtest/testdata/baseline_effects.psql" >"$work/$db.effects"
  done
  for db in "${@:2}"; do
    diff -u "$work/$fresh.schema" "$work/$db.schema"
    diff -u "$work/$fresh.effects" "$work/$db.effects"
  done
}
same_result fresh hololive epoch4
clone head_fresh base
run head_fresh head --initialize
for db in hololive epoch4; do
  clone "head_$db" "$db"
  sql postgres -v "source=$db" -v "target=head_$db" <"$fixtures/copy-settings.psql"
  run "head_$db" head
done
for db in head_fresh head_hololive head_epoch4; do run "$db" head --check; done
same_result head_fresh head_hololive head_epoch4
capture() {
  local db=$1
  podman exec "$cid" pg_dump -U postgres --restrict-key=fixture --column-inserts "$db"
  sql "$db" -c 'SELECT xmin,ctid,* FROM schema_migrations ORDER BY filename' -c 'SELECT xmin,ctid,* FROM schema_migration_checksums ORDER BY filename'
}
unchanged() {
  local db=$1 expected_status=$2 status=0
  shift 2
  capture "$db" >"$work/before"
  run "$db" "${candidate_bin:-epoch5}" "$@" || status=$?
  if [[ "$expected_status" == accept ]]; then [[ "$status" == 0 ]]; else [[ "$status" != 0 ]]; fi
  capture "$db" >"$work/after"
  diff -u "$work/before" "$work/after"
}
sql hololive -c "UPDATE member_schedule_card_templates SET template='classic'" -c "UPDATE notification_templates SET body='운영 본문' WHERE template_key='CMD_HELP'"
fixture_options='-c default_transaction_read_only=on' unchanged hololive accept
unchanged fresh accept --initialize
unchanged epoch4 accept --initialize
fixture_options='-c default_transaction_read_only=on' unchanged hololive accept --schema-only
sql postgres -c 'ALTER DATABASE hololive RENAME TO delivered' -c 'ALTER DATABASE fresh RENAME TO hololive'
fixture_options='-c default_transaction_read_only=on' unchanged hololive accept --schema-only
sql postgres -c 'ALTER DATABASE hololive RENAME TO fresh' -c 'ALTER DATABASE delivered RENAME TO hololive'
for root_db in hololive epoch4 fresh; do
  db="suffix_$root_db"
  clone "$db" "$root_db"
  [[ $(collector_proof "$db" applied) == 'on|t' ]]
  [[ $(collector_proof "$db" target) == 'on|f' ]]
  candidate_bin=plus2-deploy unchanged "$db" reject --initialize >"$work/refused-initialize" 2>&1
  grep -Fq "migration pending: $step1" "$work/refused-initialize"

  tamper="tamper_$root_db"
  clone "$tamper" "$db"
  for mutation in timestamp checksum same_call shape late_timestamp late_same_call; do
    sql "$tamper" -c "UPDATE schedule_poster_translation_memo SET body='$mutation'"
    candidate_bin=altered unchanged "$tamper" reject >"$work/refused-tamper" 2>&1
    grep -Fq 'modified a ledger definition or an earlier receipt' "$work/refused-tamper"
    [[ $(sql "$tamper" -c "SELECT to_regclass('public.fixture_memo') IS NULL") == t ]]
  done
  sql "$tamper" -c "UPDATE schedule_poster_translation_memo SET body='late_parent'"
  candidate_bin=plus2 unchanged "$tamper" reject >"$work/refused-fk" 2>&1
  grep -Fq "settle deferred effects of $step1" "$work/refused-fk"
  grep -Fq 'SQLSTATE 23503' "$work/refused-fk"
  [[ $(sql "$tamper" -c "SELECT to_regclass('public.fixture_child') IS NULL") == t ]]
  bad_target="bad_target_$root_db"
  clone "$bad_target" "$db"
  sql "$bad_target" -c 'ALTER DEFAULT PRIVILEGES FOR ROLE hololive_migrator IN SCHEMA public REVOKE UPDATE ON TABLES FROM hololive_runtime'
  candidate_bin=plus1 unchanged "$bad_target" reject
  [[ $(sql "$bad_target" -c "SELECT to_regclass('public.fixture_memo') IS NULL") == t ]]
  sql "$db" -c "UPDATE schedule_poster_translation_memo SET body='reject'"
  candidate_bin=plus2 unchanged "$db" reject --check
  candidate_bin=plus2 unchanged "$db" reject
  [[ $(sql "$db" -c "SELECT to_regclass('public.fixture_memo') IS NULL") == t ]]
  receipts_before=$(sql "$db" -c 'SELECT m.xmin,m.ctid,m.*,c.xmin,c.ctid,c.* FROM schema_migrations m JOIN schema_migration_checksums c USING(filename) ORDER BY m.filename')
  run "$db" plus1
  [[ $(collector_proof "$db" applied) == 'on|t' ]]
  [[ $(collector_proof "$db" target) == 'on|f' ]]

  [[ $(sql "$db" -c "SELECT body FROM fixture_memo") == reject ]]
  candidate_bin=plus2 unchanged "$db" reject --check
  candidate_bin=plus2 unchanged "$db" reject
  [[ $(sql "$db" -c "SELECT count(*) FROM schema_migrations WHERE filename='$step2'") == 0 ]]
  sql "$db" -c "UPDATE fixture_memo SET body='approved'"
  run "$db" plus2
  [[ $(sql "$db" -c "SELECT m.xmin,m.ctid,m.*,c.xmin,c.ctid,c.* FROM schema_migrations m JOIN schema_migration_checksums c USING(filename) WHERE m.filename NOT IN ('$step1','$step2') ORDER BY m.filename") == "$receipts_before" ]]
  [[ $(collector_proof "$db" target) == 'on|t' ]]
  fixture_options='-c default_transaction_read_only=on' candidate_bin=plus2-deploy unchanged "$db" accept --initialize
  [[ $(sql "$db" -c 'SELECT revision FROM fixture_memo') == 1 ]]
  for name in "$step1" "$step2"; do
    digest=$(sha256sum "$future/$name"); digest=${digest%% *}
    [[ $(sql "$db" -c "SELECT checksum_sha256 FROM schema_migrations JOIN schema_migration_checksums USING(filename) WHERE filename='$name'") == "$digest" ]]
  done
  shadow="shadow_$root_db"
  clone "$shadow" "$db"
  sql "$shadow" -c 'CREATE SCHEMA decoy; CREATE TABLE decoy.fixture_memo(LIKE public.fixture_memo INCLUDING ALL); ALTER TABLE public.fixture_memo DROP COLUMN revision'
  fixture_options='-c search_path=decoy,public' candidate_bin=plus2 unchanged "$shadow" reject --check
  permissions="permissions_$root_db"
  clone "$permissions" "$db"
  sql "$permissions" -c 'REVOKE UPDATE ON public.fixture_memo FROM hololive_runtime'
  candidate_bin=plus2 unchanged "$permissions" reject --check
  fixture_options='-c default_transaction_read_only=on' candidate_bin=plus2 unchanged "$db" accept --check
  candidate_bin=plus2 unchanged "$db" accept
  candidate_bin=epoch5 unchanged "$db" reject
  if [[ "$root_db" != fresh ]]; then
    [[ $(sql "$db" -c "SELECT count(*) FROM schema_migrations WHERE filename='$baseline'") == 0 ]]
  fi
  sql "$db" -c "DELETE FROM schema_migrations WHERE filename='$step1'; DELETE FROM schema_migration_checksums WHERE filename='$step1'"
  candidate_bin=plus2 unchanged "$db" reject
done
fixture_rows() {
  sql "$1" -c "SELECT r::text FROM public.fixture_memo r ORDER BY id" \
    -c 'SELECT k FROM public.fixture_parent ORDER BY k' -c 'SELECT k FROM public.fixture_child ORDER BY k' \
    -c 'SELECT k FROM public.fixture_immediate_child ORDER BY k' -c 'SELECT k FROM public.fixture_later_child ORDER BY k'
}
for lineage in hololive epoch4 fresh; do
  combined="grouped_$lineage"
  split="separate_$lineage"
  clone "$combined" "$lineage"
  clone "$split" "$lineage"
  run "$combined" plus2
  run "$split" plus1
  run "$split" plus2
  fixture_rows "$combined" >"$work/grouped-rows"
  fixture_rows "$split" >"$work/separate-rows"
  diff -u "$work/grouped-rows" "$work/separate-rows"
done
clone ambiguous_timing fresh
sql ambiguous_timing <"$fixtures/ambiguous-timing.sql"
candidate_bin=plus1 unchanged ambiguous_timing reject >"$work/refused-ambiguity" 2>&1
grep -Fq 'conflicting initial timing for constraints named public.shared_timing' "$work/refused-ambiguity"
clone future_empty base
run future_empty plus2 --initialize
[[ $(sql future_empty -c 'SELECT revision FROM fixture_memo') == 1 ]]
candidate_bin=plus2 unchanged future_empty accept --check
for origin in hololive epoch4; do
  for defect in orphan missing_checksum corrupt gap unknown mixed dirty bad_worker incomplete; do
    state="${origin}_$defect"
    clone "$state" "$origin"
    case "$defect" in
      orphan) sql "$state" -c "INSERT INTO schema_migration_checksums VALUES ('stray.sql',repeat('1',64))" ;;
      missing_checksum) sql "$state" -c "DELETE FROM schema_migration_checksums WHERE filename LIKE '006_%'" ;;
      corrupt) sql "$state" -c "UPDATE schema_migration_checksums SET checksum_sha256=repeat('0',64) WHERE filename LIKE '022_%'" ;;
      gap) sql "$state" -c "DELETE FROM schema_migrations WHERE filename LIKE '006_%'; DELETE FROM schema_migration_checksums WHERE filename LIKE '006_%'" ;;
      unknown) sql "$state" -c "INSERT INTO schema_migrations VALUES ('other.sql'); INSERT INTO schema_migration_checksums VALUES ('other.sql',repeat('0',64))" ;;
      mixed) sql "$state" -c "INSERT INTO schema_migrations VALUES ('$baseline'); INSERT INTO schema_migration_checksums VALUES ('$baseline','$expected')" ;;
      bad_worker) sql "$state" -c 'REVOKE USAGE ON SEQUENCE public.alarm_dispatch_events_id_seq FROM hololive_alarm_worker' ;;
      dirty) sql "$state" -c 'ALTER TABLE public.youtube_notification_send_request DROP CONSTRAINT chk_youtube_send_request_handoff_settled' ;;
      incomplete) sql "$state" -c "DELETE FROM schema_migrations WHERE filename='023_epoch4_event_grade_observation_retention.sql'; DELETE FROM schema_migration_checksums WHERE filename='023_epoch4_event_grade_observation_retention.sql'" ;;
    esac
    unchanged "$state" reject &>"$work/refused-defect"
    [[ $(collector_proof "$state" applied) == 'on|f' ]]
    case "$defect" in
      bad_worker) grep -Fq "$baseline is not satisfied: roles.alarm_worker" "$work/refused-defect" ;;
      dirty) grep -Fq "$baseline is not satisfied: youtube_delivery.settlement_proof" "$work/refused-defect" ;;
    esac
  done
done
[[ $(sql epoch2_head -c 'SELECT count(*) FROM schema_migrations JOIN schema_migration_checksums USING(filename)') == 233 ]]
unchanged epoch2_head reject
unchanged epoch2_epoch3 accept
unchanged epoch3_032 reject --check
unchanged epoch3_032 reject --initialize
for role in hololive_runtime hololive_scraper; do
  db="unusable_$role"
  clone "$db" base
  sql "$db" -c "REVOKE USAGE ON SCHEMA public FROM $role"
  if run "$db" epoch5 --initialize; then echo "initialized without $role namespace access" >&2; exit 1; fi
  [[ $(sql "$db" -c "SELECT to_regclass('public.members') IS NULL AND to_regclass('public.schema_migrations') IS NULL AND to_regclass('public.schema_migration_checksums') IS NULL") == t ]]
  for lineage in hololive epoch4 fresh; do
    db="revoked_${role}_$lineage"
    clone "$db" "$lineage"
    sql "$db" -c "REVOKE USAGE ON SCHEMA public FROM $role"
    unchanged "$db" reject --check
    [[ $(collector_proof "$db" applied) == 'on|f' ]]
  done
done
clone fdw_only base
sql fdw_only -c 'CREATE FOREIGN DATA WRAPPER standalone NO HANDLER NO VALIDATOR'
if run fdw_only epoch5 --initialize; then echo 'accepted an untracked FDW' >&2; exit 1; fi
[[ $(sql fdw_only -c "SELECT EXISTS (SELECT FROM pg_foreign_data_wrapper WHERE fdwname='standalone') AND to_regclass('public.schema_migrations') IS NULL AND to_regclass('public.schema_migration_checksums') IS NULL AND to_regclass('public.members') IS NULL") == t ]]
clone unprovisioned base
sql unprovisioned -c 'ALTER DEFAULT PRIVILEGES FOR ROLE hololive_migrator IN SCHEMA public REVOKE SELECT ON TABLES FROM hololive_runtime'
if run unprovisioned epoch5 --initialize; then echo 'accepted incomplete application default ACL' >&2; exit 1; fi
[[ $(sql unprovisioned -c "SELECT to_regclass('public.members') IS NULL AND to_regclass('public.schema_migrations') IS NULL") == t ]]
for cutoff in 5 30 31; do
  db="prefix_$cutoff"
  [[ $(sql "$db" -c 'SELECT count(*) FROM schema_migrations JOIN schema_migration_checksums USING(filename)') == "$cutoff" ]]
  unchanged "$db" reject
  unchanged "$db" reject --schema-only
done
[[ $(sql interrupted_card -c 'SELECT count(*) FROM schema_migrations JOIN schema_migration_checksums USING(filename)') == 30 ]]
[[ $(sql interrupted_card -c "SELECT count(*) FROM pg_trigger WHERE tgname IN ('terminalize_retired_holodex_channel_profile','reject_retired_holodex_channel_profile')") == 2 ]]
unchanged interrupted_card reject
unchanged interrupted_card reject --schema-only
[[ $(sql prefix_5_completed -c "SELECT bool_and(body='부분 적용 운영 본문') FROM notification_templates WHERE template_key='CMD_HELP'") == t ]]
unchanged prefix_5_completed reject
printf '%s\n' 'Fresh schema, seed, ACL, sequence and database settings match; completed, corrupt and partial ledgers checked.'
