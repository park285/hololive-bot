# Shared runtime contracts

이 디렉터리에는 실행 정의가 더 이상 없습니다. 중앙(hololive-seoul)은 [deploy/quadlet](../quadlet/README.md),
Seoul AP collector b는 2026-11-06부터 iris-seoul rootful Podman Quadlet([deploy/podman/iris-seoul](../podman/iris-seoul/README.md)),
Osaka collector a는 host-native systemd, kapu collector d는 수동 설치하는 rootful Podman Quadlet([deploy/podman/kapu](../podman/kapu/README.md))입니다.
Docker Compose AP 정의와 `compose.sh`·`ap-deploy.sh`는 그 전환으로 지웠습니다.

> 아래 절은 AP와 중앙에 함께 걸린 계약(worker profile, DB·TLS 정책, env 소유)을 다룹니다. unit 정의·설치·
> 재시작 명령은 위 README들과 `docs/current/runbooks/`가 소유합니다.

## Worker profile release pairing

Worker profiles are non-secret artifacts. The Quadlet units (central and iris-seoul) mount only
`/etc/stack-secrets/hololive-bot/worker-profiles` read-only as a directory; certificate
and credential mounts remain individually scoped. Atomic mirror replacement is therefore
visible to the worker-profile drift checker.

Every candidate runs its `--check-worker-profile` before migration or writer replacement.
Quadlet cutovers use `worker-profile-pair.py check SERVICE PAIR_DIR`, which runs the pair image
with only the release directory and `STACK_WORKER_PROFILE_FILE` (the only input that CLI reads)
and no network. They retain the checked exact bytes, image identity,
revision/architecture and checksums under the deployment's release/backup directory.
The running container labels identify this retained pair.
The `/etc/containers/systemd/hololive-bot/<unit>.container.d/50-worker-profile.conf`
drop-in keeps the selected pair across reboot/recreate (`Image=sha256:<id>`). These root-owned regular files are preserved by deploy-tree
sync and `sync-opt-current.sh`; they are not writable runtime backups or source-transfer
inputs. Do not delete these artifacts or retained image
tags during the rollback window.

Rollback checks the previous image against its retained profile, not the current mirror.
The retained profile is mounted at `/run/hololive-bot/worker-profile-release/profile.json`,
while the canonical profile directory stays mounted at `/run/hololive-bot/worker-profiles`.
`STACK_WORKER_PROFILE_FILE` selects the effective release artifact;
`STACK_WORKER_PROFILE_SOURCE_FILE` selects the canonical, observation-only drift source.
Rollback never copies profile bytes into `/etc/stack-secrets`. A desired/effective mismatch
is diagnostic and does not prevent a valid previous pair from starting.

Central API/alarm manual rollback regenerates the previous pair's drop-in with
`worker-profile-pair.py rollback SERVICE PREVIOUS_PAIR_DIR` (hololive-api also pins the previous
`APP_VERSION`), publishes it with `activate`, then runs `systemctl daemon-reload` and restarts only
the approved unit. Collector rollback continues through
`po-central-cutover.sh <c|b> rollback <backup>` with its slot's approval variable. The Quadlet
cutover refuses a stopped collector because Quadlet removes the container of a stopped unit,
so the previous profile can only be proven from a running process.

A central restoration activation failure is reported before any unit restart. Retain that
backup and inspect the installed drop-in before explicit recovery; a failed restoration is not
a successful rollback.

The Quadlet cutover loads archives under `:candidate` tags and moves `:prod`, the drop-in and
the issuer receipt only at cutover, so a failed candidate check leaves them unchanged.
Failed inventory lookup is not treated as absence. A failed lookup/removal is reported
while preserving the original deployment exit status; no automatic retry, runtime restart,
container/volume deletion, receipt invention or rollback-archive deletion occurs in this path.

Pair publication uses invocation-owned temporary files in each destination directory,
staging all outputs before individual renames and publishing the pair pointer last.
Abandoned fixed `.next` files are not deleted or reused. These renames do not form an atomic
multi-file transaction or serialize overlapping deployments.

### First adoption, before profile sync or maintenance stop

An unpaired old runtime cannot be reconstructed from a mutated mirror. The first capture
requires a running old process: the credential-consuming healthcheck reads the loaded
`profile.hash` from bounded `/diagnostics/workers` v1 JSON, the captured bytes must match it, and the old binary must
accept those bytes. A missing identity, changed process, mismatch, or stopped unpaired
runtime fails without changing the writer. No credential value is printed or saved.
The explicit service selects `API_SECRET_KEY` for API/alarm diagnostics and
`METRICS_API_KEY` for collector diagnostics. There is no credential fallback.

For a separately approved preparation, run from the deployment root (central
`/opt/hololive-bot/compose/current`, iris-seoul `/opt/hololive-bot/collector-b/current`, where the tool is copied from the
reviewed revision because that root holds no source tree):

```bash
sudo python3 scripts/deploy/lib/worker-profile-pair.py prepare \
  collector-c "$PWD/artifacts/worker-profile/releases/prepared-c-$(date -u +%Y%m%dT%H%M%SZ)" \
  hololive-collector-c "$PWD"
```

Use `collector-b` / `hololive-collector-b` on iris-seoul, or `hololive-api` /
`hololive-api` and `hololive-alarm-worker` / `hololive-alarm-worker`. Preparation preserves
the original container identity in the receipt, retains its image, and does not restart it.
The ordinary deployment can also perform this first capture while the original bytes are
still available. Before a maintenance-stopped deployment, preparation must already exist.

Native a uses `ap-host-native-deploy.sh <host> --prepare-profile` from kapu with the
host's existing deploy approval variable. This does not build or stop a service. It proves
the running executable and loaded hash, validates the old binary, then freezes
`worker-profile.json` and `SHA256SUMS` inside that release and updates only the host-owned
`collector-host.env` to its release path plus canonical source path. Normal native
deployment freezes each candidate the same way; manual and automatic rollback validate
the previous release's checksums and binary/profile pair before starting it.
`worker-profile-pair.py` and the `ap-host-native-*` scripts handle only a. kapu d uses the
`SHA256SUMS`-verified release profile and `runtime-before-<date>` image tag rollback in
[deploy/podman/kapu](../podman/kapu/README.md).

**11.0.0 prerequisite:** deploy and actually accept the old-profile-compatible
10.2.1 binary with `STACK_WORKER_PROFILE_SOURCE_FILE` before incompatible settings
changes. Preparation receipts alone do not prove that baseline was accepted.

Local verification ownership: run the existing native and Quadlet cutover behavior tests, and real candidate/previous-binary smoke
checks for invalid settings, missing/corrupt pairs, profile-only changes, atomic mirror
replacement, and failed cutover restoration. No live operation is implied by these edits.


## Infra images

`holo-postgres`, `valkey-cache` and `admin-dashboard-ingress` run the official upstream images
`docker.io/library/postgres:19.0-alpine`, `docker.io/valkey/valkey:9.2.2-alpine3.25` and
`docker.io/library/nginx:1.31.11-alpine-slim` (`Pull=never`) without a local recipe.
`./build-all.sh --no-bump --build-only` pulls each from the multi-arch index digest pinned in
`UPSTREAM_BY_SERVICE` for the target platform and prints the pulled image ID. It does not retag the shared
upstream name, so an arm64 build on kapu leaves the host-platform tag that other repositories' tests run in place.
The pinned Nginx index resolves to Nginx 1.31.11 on both amd64 and arm64, verified with `nginx -v`. The build and Quadlet pre-start check reject a version mismatch.
Host `compose.env` pins that ID, and the image moves with `podman save --format docker-archive sha256:<id>`.
These upstream images are not in the final image scan manifest; security fixes arrive by moving the
pinned digest to a newer upstream release. ChatBotRs loads the same Valkey image for its host architecture.
The Valkey health check runs `valkey-cli` directly, so it works on both the previous owned image and
the official one: install the new unit files before changing `VALKEY_IMAGE`.

Valkey 9.2.1은 9.2.0의 TLS 인증서 로딩 회귀와 IO thread·forkless save 충돌을 고친 버전입니다.
9.2부터 `ZRANGEBYSCORE`·`ZCOUNT` 계열은 `(`만 있거나 빈 점수 경계를 거부합니다. 버전 업데이트는 기존
인증·소켓·메모리 정책을 유지하며 Cluster나 Sentinel 전환을 포함하지 않습니다.
Hololive `valkey-cache`는 AOF로 재생성 뒤에도 키를 복원합니다. ChatBotRs Valkey는 `appendonly no`·`save ""`라 재생성하면
메모리 상태가 지워지므로 소비자별 데이터 보존 계약을 확인한 뒤 승인된 전환 절차를 적용합니다.

## Worker settings cutover (11.0.0)

The preceding **10.2.1 acceptance is mandatory**: its API/alarm binaries retain
the old settings and modes while adding immutable effective/source separation.
Accept its actual CLI, authenticated loaded hash, atomic desired-file drift and
paired rollback before changing the profile master or activating new DB policy.
This source tree does not claim that live acceptance has happened.

11.0.0 uses only the final strict API/alarm settings schema and modes. Removed
settings (`bot_reply_outbox.dispatch_budget_ms`,
`source_observation.transaction_timeout_ms`,
`youtube_delivery.claim_freshness_window_ms`, and
`youtube_delivery.delivery_send_timeout_ms`) must not be supplied to the new
binary; there is no legacy decoder shim. Collector profile settings retain their
`per_job`/`bounded`/`fixed` shape. Keep old exact bytes only in the previous
release pair, not as extra keys or aliases in the new profile.

### Build and CLI prerequisites

- 모든 crate는 루트 `Cargo.lock`이 고정한 레지스트리 판본(`iris-client-rs`, `iris-shared-*` 포함)을 씁니다.
  운영 빌드는 `--locked`로 그 판본만 사용하며 로컬 형제 소스로 대체하지 않습니다.
  Iris SDK는 H3 `GET /auth/epoch`를 지원하는 Iris와 같은 배포 창에서 교체하며
  롤백할 때도 인증이 호환되는 조합을 씁니다. webhook v3와 inbox 저장 형식은 바꾸지 않습니다.
- On kapu, run the owning release/pre-push gates and the `--locked`
  production builds (`build-all.sh`). Use root/API/alarm version `11.0.0`, a clean full
  40-character source revision, and the architecture/Node/issuer manifests.
  Runtime hosts never build.
- Preserve the full current migration manifest (epoch-3,
  [`CONVENTIONS.md`](../../hololive/hololive-api/scripts/migrations/CONVENTIONS.md)), including
  stream-duration, time-finalization and membership behavior. This worker/DB
  operations cutover adds no data migration. Never run an older manifest or roll
  back already-applied migrations to make an old image start.
- Run each actual candidate binary's `--check-worker-profile` on the final
  candidate bytes, including invalid enabled and disabled profile cases. The
  effective file is the only settings input; the separate desired path is
  observation-only. Disabled source observation retains its queue sampler but
  performs no claim/projection preparation writes.

### Adoption, activation and rollback

1. While each old process still runs and its exact loaded bytes are available,
   prepare its pair with the reviewed helper:
   `python3 scripts/deploy/lib/worker-profile-pair.py prepare SERVICE ABSOLUTE_PAIR_DIR CONTAINER ROOT`.
   Supported Quadlet services are `hololive-api`, `hololive-alarm-worker`,
   `collector` (c), and `collector-b`. First adoption authenticates
   the bounded `/diagnostics/workers` v1 `profile.hash`, compares exact bytes, rechecks process identity and
   runs the old image CLI with no network. Missing/mutated bytes or an unpaired
   stopped process fail closed; do not reconstruct a profile from defaults.
2. For native a, use the approved
   `scripts/deploy/ap-host-native-deploy.sh HOST --prepare-profile` before any
   mirror update or maintenance stop. It freezes the old binary/profile checksums
   and changes only the host-owned effective/source paths, without restarting.
3. After 10.2.1 acceptance and retention of each previous pair, sync the approved
   final desired profiles and transfer verified 11.0.0 candidate artifacts.
   Pipe the installed unit to `worker-profile-pair.py candidate SERVICE
   ABSOLUTE_PAIR_DIR sha256:<id> < /etc/containers/systemd/hololive-bot/<unit>.container`
   and run `worker-profile-pair.py check SERVICE ABSOLUTE_PAIR_DIR`, then
   `worker-profile-pair.py verify-source SERVICE ABSOLUTE_PAIR_DIR`.
   A CLI check proves no DB/schema compatibility; never implicitly migrate.
4. Activate using `worker-profile-pair.py activate SERVICE ABSOLUTE_PAIR_DIR ROOT`.
   Run `systemctl daemon-reload` and restart only the approved units through the release
   runbook's Quadlet path. Existing collector wrappers
   retain issuer-first ordering and provenance checks. Native apply also writes
   host infrastructure, so it is not a read-only CLI preflight.
5. Verify running image/binary revision and authenticated loaded profile hash.
   `verify-live SERVICE PAIR_DIR CONTAINER` checks the Podman container; `verify-native SERVICE
   RELEASE_DIR UNIT` also checks `/proc/PID/exe`, PID/start identity, checksums
   and effective/source paths. Native deploy/completion invoke this check.
   Prove atomic desired-file replacement is detected within the 60-second
   check interval while effective bytes/hash remain unchanged, for collector
   as well as API/alarm. Use the authorized acceptance procedure; source drift
   reports bounded `profile_file_changed`, never hot reload. Keep baseline and
   final acceptance records separate; source integration is not live acceptance.

The desired directory is mounted read-only so atomic replacement remains visible;
individual file mounts would pin the old inode. Effective profiles live in the
immutable release mount and `STACK_WORKER_PROFILE_SOURCE_FILE` names only the
desired service slot. Profiles must contain no passwords, env exports or tokens.
Active overlays/receipts under `artifacts/worker-profile` and the central `50-worker-profile.conf`
drop-ins survive deploy-tree sync and boot. Preserve the release directories, retained image tags and deployment
inputs until acceptance; per-file atomic publication is not a whole-deploy lock.

A prepared pair alone is **not** an API/alarm rollback bundle. Preserve the previous pair
directory (`previous/{profile.json,pair.json,SHA256SUMS}`), its retained image tag and the unit
revision it ran under. `worker-profile-pair.py verify SERVICE PREVIOUS_PAIR_DIR` and `check`
prove the pair; only an approved `rollback`/`activate` plus unit restart restores it. Collector c/b,
native a and kapu d retain their existing rollback entrypoints.
Rollback never writes the desired mirror or synthesizes removed keys; verify
the restored loaded hash, not health alone. A known schema-incompatible old
writer must stay stopped even when its profile CLI succeeds.

## 중앙 Valkey

API·alarm-worker는 `100.100.1.8:16379`에 TLS와 기존 개별 자격으로 직접 접속합니다. 먼저 이 주소가 실제 최신 쓰기 primary인지 검증합니다. replica면 중단합니다. 승격이나 `SENTINEL FAILOVER`로 맞추지 않습니다.

중앙 `valkey-cache`는 AOF 단계(`aof`)로 운영합니다. `appendonly yes`·`appendfsync everysec`·`aof-load-truncated yes`이고 자동 RDB는 없습니다. `/data`는 named volume `hololive-bot_valkey-cache-aof`(`o=uid=999,gid=1000`, `idmap`)라 재시작 뒤에도 렌더 앨범 같은 캐시 키가 남습니다. unit의 `ExecStartPre`가 `/opt/iris-stack/valkey-ha/stage.py check hololive`로 선택한 단계, 설정·ACL 해시와 이 볼륨의 driver·소유자 옵션을 확인하므로, podman이 볼륨을 root 소유로 암묵 생성하는 일 없이 기동 전에 멈춥니다. 단계 기록이 없는 새 호스트에서는 `/etc/stack-secrets/valkey/hololive/aof.{conf,acl}`을 정본에서 배치한 뒤 `stage.py aof hololive`로 한 번만 선택합니다. 이 선택이 볼륨이 없으면 위 옵션으로 만듭니다. 옛 영속 볼륨은 마운트하거나 삭제하지 않습니다.

- **기존 호스트의 단계 전환:** `stage.py`는 기록이 있으면 선택을 거부합니다. `valkey-cache`를 멈추고 `/var/lib/iris-valkey-standalone/hololive.env`를 같은 디렉터리의 다른 이름으로 옮긴 뒤 새 단계를 선택하고 시작합니다. 그룹마다 허용 단계는 `stage.py`의 `STAGES` 하나이므로, `ephemeral`로 되돌리려면 그 값과 경보 규칙(`ValkeyUnexpectedAOFEnabled`·`ValkeyAOFDisabled`)을 먼저 함께 바꿉니다.
- **AOF를 읽지 못해 기동하지 못할 때:** 끝이 잘린 AOF는 `aof-load-truncated yes`로 버리고 기동하지만, 중간 손상·manifest 손상·더 새 Valkey가 쓴 AOF는 기동을 거부하고 unit이 5초마다 재시작합니다. 이 동안 alarm 중복 방지 claim이 실패해 알림이 멈춥니다. 수집 주기 5분과 15분 지속 조건 때문에 `ValkeyNodeObservationIncomplete`는 약 15~20분 뒤에 알리므로, 그 전에 의심되면 `journalctl -u valkey-cache`에서 `Bad file format reading the append only file`를 찾습니다. 이 값은 다시 만들 수 있는 캐시이므로 복구는 데이터를 버리는 것입니다. `valkey-cache`를 멈추고 `podman volume rm hololive-bot_valkey-cache-aof`, `podman volume create --opt o=uid=999,gid=1000 hololive-bot_valkey-cache-aof` 뒤 시작합니다. 원인 조사가 필요하면 지우기 전에 `_data/appendonlydir`을 보관합니다. 이미지 다운그레이드가 원인이면 이미지를 되돌리는 쪽을 먼저 택합니다.

## Runtime Env Inputs

Central Quadlet units read `/etc/stack-secrets/hololive-bot/compose.env` through
`[Service] EnvironmentFile=`; `quadlet-prestart` rejects syntax that Compose and systemd
would read differently and moves passwords/API keys into root-only `--env-file`s.
The iris-seoul collector b unit has no interpolation file; its fixed values live in the unit and its
secrets only in `collector.env`. The legacy monolithic `env` file is not a production env file.

Application-only env is scoped per service. Quadlet units use the fixed files below:

```text
/etc/stack-secrets/hololive-bot/bot.env
/etc/stack-secrets/hololive-bot/alarm-worker.env
/etc/stack-secrets/hololive-bot/collector.env
```

### Central endpoint ownership

Collector b on iris-seoul names the central primary in its unit (`POSTGRES_HOST=100.100.1.8`, `POSTGRES_PORT=5433`)
and reads the dedicated scraper password from `collector.env` (`POSTGRES_PASSWORD`). It has no cache mounts
or DB/cache dependencies. The non-secret primary address owner is `deploy/topology/hosts.conf`
(`central=100.100.1.8`). Native generation reads that owner and `scripts/ci/postgres-capacity-policy.tsv`,
not a second address/pool literal.

Collectors use only `collector.env`, so Iris egress tokens stay out of collector containers.
The central unsuffixed `collector` (`c`) also uses scoped
`collector.env`; it still must not receive Iris egress tokens, and `compose.env`
is only a `[Service]` interpolation file, never a container env file.

`collector.env` must provide a non-empty `METRICS_API_KEY` for every
deployed slot. Host-native `a` binds metrics to its tailnet address and kapu `d` binds
them to its unpublished container network address (`10.89.15.x`), so omitting
`METRICS_API_KEY` is a startup configuration error rather than a keyless metrics mode.

Admin loopback bindings remain unchanged.
`HOLOLIVE_ADMIN_API_PORT_BIND_IP` must match `tailscale ip --assert` on the deployment
host before any build/start/restart. The approved current IPv4 binding remains
`100.100.1.8:30006/udp`. Admin sources are loopback and the Iris Console host (iris-seoul) `100.100.1.5/32`;
broad private CIDRs and wildcard source overrides fail preflight.

AP collectors no longer use Valkey (see the collector cache-topology contract).
The obsolete tailnet 6379 publish is removed; central private Unix socket, internal
network/password authentication and loopback remain. PostgreSQL AP access retains
TLS with `verify-full`/SCRAM. Role-specific HBA rules remain restrictive even when
container NAT presents AP traffic as a bridge gateway; source-IP rules alone are not isolation.
The tracked ingress nftables policy filters both host input and Podman (netavark) DNAT
forward paths for admin UDP 30006 and PostgreSQL TCP 5433. Mutation preflight requires
the reviewed installed file, active firewall unit, and loaded DB source/forward rules.
An empty source set, stale unit, or unavailable firewall inspection stops cutover.
Applying the firewall or unit/Compose changes requires the
separately authorized service deployment workflow; source validation activates none of them.

## Prepared database policy (not activated)

이 절의 연결 수치는 2026-10-25에 `max_connections=61`·exporter 2로 바꾸기 전의 준비안 기록입니다. 현재 서버 한도와 연결 예산은
[hololive-api runbook](../../docs/current/runbooks/hololive-api.md#postgresql-connections-pg19)과 `scripts/ci/postgres-capacity-policy.tsv`를 따릅니다.

PostgreSQL remains `max_connections=60`, with three superuser slots. The old application/
migrator allocation 55 plus exporter 1 and nightly 2 was 58 against 57 ordinary slots.
The local uniform collector maximum 7 (minimum 2 unchanged) gives runtime 22 + scraper 28
+ migrator 1 + exporter 1 + nightly 2 = 54, leaving **three ordinary control slots**.
Both capacity readers account for external consumers and aggregate all pools by role;
native max is emitted from the same policy. Role limits are runtime 25 (including bounded
maintenance control work), each slot-bound collector 7, migrator 1, exporter 2 and nightly 2.
One migration job at a time is supported. Multiple runtime maintenance commands must share
the three-slot control allowance, not claim independent three-slot budgets.

**Collector activation prerequisite:** all four observed worker counts are below 7 and
provider limits do not exceed workers, and minimum 0 remains valid. These do not prove
contention safety: renewals, readiness/discovery and publish/finalize overlap. Representative
pool wait/renewal/finalization stress under WAN latency and canceled operations must pass
before activating 7. Sampled production DB maximum 46 is not a capacity guarantee.
No increase of `max_connections` is prepared. Only the rollout owner applies
`postgres/role-limits.sql` through the approved admin socket after **all four**
collectors are accepted with max 7; capture old limits for rollback. Deployment
wrappers do not activate role limits. Fresh initialization sets app role limits;
existing PGDATA does not rerun init-db.
Existing env overrides of collector maximum 8 must be migrated under separate approval;
the policy rejects them rather than pretending the new default overrides deployed inputs.
An old-layout/image rollback must retain a reviewed capacity-safe pool input (including
native host.env), or stop for a new capacity decision; restoring the old 58-slot allocation
is not made safe by restoring a valid binary/profile pair.

The central migration job and its admin bootstrap use `/var/run/postgresql` with explicit
`PGSSLMODE=disable` and `Network=none`. Only DB/migrator mount the private tmpfs volume;
ordinary runtime containers never do. Operator/health/nightly `podman exec` sockets remain
available. The `hololive-db-migrate` transport validation (socket `PGHOST` requires `PGSSLMODE=disable`, network `PGHOST` requires `verify-full`) and socket mount must ship **before/with** HBA denying
admin/migrator SQL and replication TCP. Network clients retain verify-full; do not loosen
network TLS to repair a socket rollout. The central collector migration-ledger proof also
uses this socket after proving the collector targets the local primary. Slot/process
`PGAPPNAME` values are set by deployment; providers append pool identity for multi-pool API.
Collector identities are fixed to `hololive_collector_a` through `hololive_collector_d`,
matching each runtime instance and HBA source. They inherit migration grants from the
non-login `hololive_scraper` group. A differently named existing login requires separately
approved credential migration; there is no membership alias or automatic role rename.
There is no active replication TCP allow rule, including the retired `.5` standby route.
Standby reactivation requires a separately approved standby definition and explicit TLS
transport/address rule; the standby unit removed from the repository (still present at commit
`bb000290e`) is not authorization to enable replication access.

Server command flags prepare TCP keepalive 60/10/6, lock waits, all temp files, slow statements
at 1s, and bind-parameter lengths 0 for normal/error logging. SQL literals/comments can still
be sensitive; verify synthetic password/payload non-disclosure, retention and access controls.
No global runtime lock timeout is introduced. Existing WAL settings are explicitly encoded:
checkpoint 1800s, max WAL 2GB, compression lz4, also in the inactive standby reference.
Persisted `postgresql.auto.conf` cleanup is a **separately approved operation**: capture old
values/sources and rollback flags, remove only the three approved entries (never RESET ALL),
then verify `source='command line'` and `pending_restart` after an approved `holo-postgres.service` restart.

**Valkey activation BLOCKED:** eviction policy and maxmemory are unchanged. There is no real
Valkey scrape/alert rule and the supplied memory queries were empty. The existing application
client is not an exporter. Introducing an exporter would require an unapproved new runtime
dependency; a client-owned INFO collector and matching platform scrape/alerts are not present.
Before noeviction or a memory increase: install a real authenticated scrape and alerts for
scrape failure, used/max memory, evictions, rejected writes/OOM and headroom; collect workload
coverage, budget non-evictable overhead, and explicitly accept write failures at the cap.
Different logical DB numbers do not isolate instance-wide eviction. Nothing here claims readiness.


Deploy this repo-side contract after `compose.env` (central) plus the per-service env files are
published to Azure Key Vault and pinned for the target host (iris-stack `tools/ops/vault-publish.py`).

`scripts/deploy/lib/postgres-capacity.sh`는 공통 gate입니다. host env의 PostgreSQL pool override key만 읽고 stack 전체 connection
budget을 다시 계산합니다. 비슈퍼유저 슬롯은 `max_connections=61`에서 superuser 예약
3(`@superuser-reserved`)을 뺀 값입니다. Target allocation이 이 슬롯 대비 control reserve를 최소 3개 남기지 않으면 진행하지 않습니다. 이 배포-host preflight는 Bash와 전송된 policy만 사용합니다. CI용 uv/Python runtime은 필요 없습니다.
중앙은 host `compose.env`를 대상으로 이 gate를 실행합니다. `sync-opt-current.sh`는 unit 설치 전에, `quadlet-redeploy-service.sh`는
API·worker 교체 preflight에서 실행하며 실패하면 아무것도 바꾸지 않습니다. 중앙 unit의 기본 pool 값은
`scripts/ci/check-postgres-capacity.sh`가 `deploy/quadlet/hololive-bot`을 원본으로 확인하고 같은 lib로 policy 기본값의
연결 예산을 계산합니다. host env 값은 위 배포 preflight만 확인합니다. 이 검사는 다른 env 값이나 secret을 출력하지 않습니다.

## PostgreSQL TLS

`holo-postgres` serves TLS with `ssl=on`. The `stack-secrets` master owns the server
certificate and key; the host copy lives at `/etc/stack-secrets/hololive-bot/postgres-tls/`
and mounts read-only at `/run/hololive-bot/postgres-tls/`, outside the client-mounted
`certs/` directory. Reissuance sends `SIGHUP` to `holo-postgres` so PostgreSQL reloads
the server material without a container recreate.

Network PostgreSQL clients use `verify-full`: central API, alarm-worker and collector `c`,
and remote collectors `a/b/d`, with the approved CA bundle. Central API has multiple
plane-specific pools, not five separate central runtime processes. The isolated central
`hololive-db-migrate`/admin bootstrap deliberately uses a Unix socket with `sslmode=disable`;
that is not an insecure TCP downgrade. Exporter retains its dedicated TLS route.
Fresh-PGDATA psql initialization is a separate controlled bootstrap boundary: its session
suppresses normal/slow/error statement logging while setting role passwords; the ordinary
`hololive-db-migrate` bootstrap sends client-generated SCRAM verifiers (`hololive-shared` `scram_verifier`). Synthetic failure/log checks are required.

Local acceptance (not run by this preparation): `bash scripts/ci/check-postgres-capacity.sh` and
`bash scripts/deploy/test-postgres-access-policy.sh`. The latter requires the digest-pinned official PG19.0
image already present locally (`POSTGRES_POLICY_TEST_IMAGE` may select another), rootless Podman and OpenSSL;
it uses a disposable internal network, tmpfs database/socket and synthetic certificates only,
publishes no ports, and proves HBA rejection, runtime/exporter TLS, migration/nightly socket
access and aggregate role limits. It never reads runtime env files or pulls/builds images.

## Requirements

- 중앙·iris-seoul: rootful Podman 5.x와 Quadlet. unit 원본은 `QUADLET_UNIT_DIRS=<dir> /usr/libexec/podman/quadlet -dryrun`을 통과해야 한다.
- 이미지 빌드는 kapu의 `podman build --format docker`(`./build-all.sh`)다. arm64 대상은 등록된 qemu-aarch64 binfmt가 필요하다.
  Dockerfile의 cache mount와 per-Dockerfile `.dockerignore`를 그대로 쓴다.
- production Rust build는 `--locked`로 `Cargo.lock`이 고정한 레지스트리 판본만 사용한다.
  로컬 sibling checkout은 image source가 아니다.
- 호스트 호환성 확인: 위 `quadlet -dryrun`이 에러 없이 끝나는지로 검증한다.
