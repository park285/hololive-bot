# Deployment Baseline

## Scope

현재 production은 중앙 호스트와 kapu collector `d`의 rootful Podman Quadlet, iris-seoul collector `b`의 rootful Podman Quadlet(2026-11-06 Docker Compose에서 전환), Osaka collector `a`의 host-native systemd로 운영합니다.
중앙은 `deploy/quadlet/hololive-bot/`의 unit을 사용합니다(설치·운영: `deploy/quadlet/README.md`).
관리자 웹은 iris-seoul의 `iris-console.service`가 제공합니다.
이 문서는 runtime/infra 구성의 요약 기준이며, 서비스별 적용·검증·복구 절차는 `docs/current/runbooks/`를 따릅니다.

중앙 unit의 `HealthOnFailure=stop`과 `Restart=always`가 자동 복구를 맡습니다.

## Non-Goals

- Docker Compose 절차 중복
- service env 전체 목록 복제

## Host Topology

| 역할 | 호스트 | 내용 |
|---|---|---|
| 서울 중앙 런타임 (primary) | `<tailnet-central>` (`aarch64`) | 서울의 별도 A1 2 OCPU·12GB·50GB VM. rootful Podman Quadlet의 `hololive-api`, `hololive-alarm-worker`, `holo-postgres`, `valkey-cache`, shortlink ingress(`admin-dashboard-ingress`), collector fleet member `hololive-collector-c.service` (`c` on 30025)와 격리 issuer `hololive-youtube-po-c.service`. 권위 PostgreSQL이 여기 있습니다. |
| 서울 AP·관리 웹 | `<tailnet-seoul-ap>` (`aarch64`) | Podman Quadlet의 `hololive-collector-b.service`와 격리 issuer `hololive-youtube-po-b.service`, Iris Android 게스트(Waydroid 16), host service `iris-console.service`의 통합 관리자 웹. PostgreSQL standby나 자동 failover 대상으로 사용하지 않습니다. |
| Osaka AP `a` | `<tailnet-osaka-a>` (`x86_64`) | host-native `hololive-collector@collector-a.service`와 격리 issuer `hololive-youtube-po.service`. |
| kapu AP `d` | `<tailnet-kapu>` (`x86_64`) | rootful Podman Quadlet `hololive-collector-d.service`와 격리 issuer `hololive-youtube-po-d.service`. osaka2는 2026-11-04부터 공개 진입점만 맡습니다. |
| 빌드/제어 | `<build-control-host>` (`x86_64`) | 모든 컴파일·이미지 빌드·테스트. 런타임 호스트는 검증된 배포 파일과 이미지만 받습니다. |

Seoul `b`는 `deploy/podman/iris-seoul/`의 Quadlet unit을 사용하고 `po-central-cutover.sh b`로 배포합니다.
Osaka `a`는 native systemd unit 하나로만 기동하며 실행 방식은 `scripts/deploy/ap-hosts/osaka.conf`의 `AP_RUNTIME_MODE=native`가 소유합니다.
kapu `d`는 `deploy/podman/kapu/`의 Quadlet을 수동 설치합니다.

중앙 주소는 `100.100.1.8`이며 AP·Iris webhook·관리 gateway·DB exporter·shortlink가 이 주소를 씁니다.
이전 중앙 VM과 부트 볼륨은 삭제했으므로 2026-10 이관 이전 시점의 DB·이미지·배포 파일로 돌아갈 사본은 없습니다.

`<build-control-host>`는 두 가지를 추가로 소유합니다. 첫째, observability
스택(Prometheus, Loki, Alertmanager, exporter)이 중앙 데이터 평면 이전 때
의도적으로 남았습니다.
둘째, 원격 primary의 일일 암호화 논리 백업과 주간 격리 복원을 소유합니다.
과거 로컬 `holo-postgres` container·volume과 시간별 dump/restore는 복구하지 않습니다.
2026-10-07 전체 DB 복원·Drive 전송 검증 이후 사용자 요청으로 자동·수동 백업과 정기 복원
검증을 중단했습니다. 관련 timer는 disabled/inactive이며, 이번 중앙 이전에서도 재개하지
않았습니다. 기존 백업과 개별 ledger-state dump는 보존하되 전체 DB 복구본과 구분합니다.
전용 백업 SSH 경로의 새 primary 반영·재검증은 백업 재개 승인 때 수행합니다.
독립 복구키 보관·검증은 사용자 요청으로 제외했으므로 build-control host 전체 유실 시의
키 가용성은 보장하지 않습니다.
`valkey-cache`와 다른 서비스 사본은 정리 대상이 아닙니다.
`<build-control-host>`는 `x86_64`라 현재 `aarch64` primary의 물리 standby 역할을 맡지 않습니다.
이 호스트의 `hololive-compose.service`는 `disabled`로 두어 재부팅이 두 번째 alarm
dispatcher를 띄우지 못하게 합니다. 활성화는 명시적 롤백 결정을 요구합니다.
중앙 unit 설치(`sync-opt-current.sh`)와 API·worker 교체(`quadlet-redeploy-service.sh`)도 hostname이 `kapu`이면
거부합니다. 승인된 롤백에서만 해당 명령에 `HOLOLIVE_KAPU_ALARM_WORKER_ROLLBACK_APPROVED=1`을 일시 지정합니다.

권위 primary는 중앙 `holo-postgres` 하나이며 동기화된 대기 서버와 자동 승격은 없습니다.
다시 들일 때는 [`runbooks/postgres-replication.md`](runbooks/postgres-replication.md)의 재활성화 전제를 따릅니다.
부분 객체 dump를 전체 백업으로 대체하거나, 오래된 사본을 현재 primary로 오인하지 않습니다.

API, alarm worker와 중앙 collector `c`는 같은 Podman network(`hololive-net`)의 `holo-postgres:5432`에
직접 연결하고, 원격 collector `a/b/d`는 Seoul 중앙 Tailscale IP `100.100.1.8:5433`에 직접
연결합니다. 여섯 consumer 모두 TLS `verify-full`을 유지하며 DB용 Tailscale Service 중계를
사용하지 않습니다.

호스트마다 달라지는 배포 값은 unit 기본값이 아니라 각 호스트의
`/etc/stack-secrets/hololive-bot/compose.env`가 소유합니다: `HOLOLIVE_*_PORT_BIND_IP`,
`HOLOLIVE_METRICS_PORT_BIND_IP`(메트릭 리스너를 tailnet에 노출해 중앙 Prometheus가
스크레이프할 수 있게 하는 값).

## Runtime Services

| Runtime | 실행 대상 | Port | Env groups | 자산 | 기동 의존성 |
|---|---|---:|---|---|---|
| `hololive-api` | 중앙 Quadlet `hololive-api.service` | 30001/30006 | app file log, Iris, cache, PostgreSQL | `data`, `logs`, `runtime-config`, certs | PostgreSQL, Valkey, `hololive-alarm-worker`(`Wants=`). migration은 배포 helper가 활성화 전에 실행합니다. |
| `alarm-worker` | 중앙 Quadlet `hololive-alarm-worker.service` | 30007 | app file log, Iris, cache, PostgreSQL | `data`, `logs`, `runtime-config`, certs | PostgreSQL, Valkey |
| `collector` | 중앙 Quadlet `hololive-collector-c.service` (`c`), iris-seoul Quadlet `hololive-collector-b.service` (`b`), Osaka native `hololive-collector@collector-a.service` (`a`), kapu Quadlet `hololive-collector-d.service` (`d`) | `a` 30005, `b` 30015, `c` 30025, `d` 30015(kapu loopback) | app file log, PostgreSQL (`hololive_collector_a`/`b`/`c`/`d`) | 각 호스트의 logs/data, certs, worker profile, collector binary·Node helper, 격리 issuer socket | 중앙 DB 의존성과 별개로 모든 slot의 issuer를 먼저 기동·검증한 뒤 collector를 전환합니다. |

`hololive-api`는 `hololive-net`만 사용하며 컨테이너 런타임 socket에 접근하지 않습니다.
Collector와 issuer의 동일 source SHA 및 paired deploy/rollback 계약은 [collector runbook](runbooks/collector.md#isolated-po-token-lifecycle)을 따릅니다.

## Infra Services

| Service | Purpose | Current notes |
|---|---|---|
| `holo-postgres` | Primary PostgreSQL | Bridge-networked; unit `PublishPort=${POSTGRES_PORT_BIND_IP}:5433:5432` publishes `<tailnet-central>:5433`; TLS `ssl=on`; server certificate mounted read-only from `/etc/stack-secrets/hololive-bot/postgres-tls/` |
| `holo-postgres-standby` | 퇴역 | Production과 저장소에서 제거했습니다(정의는 커밋 `bb000290e`에 남아 있음). 재도입하려면 새 정의·base backup과 명시적 승인이 필요합니다. |
| `postgres-failover.service` | 퇴역 | Production unit과 timer, 저장소의 코드·unit template을 제거했습니다(커밋 `bb000290e`에 남아 있음). iris-seoul에 남아 있던 route 계정·sudoers·sshd Match·helper·설정은 2026-11-13에 제거했습니다. |
| `hololive-db-migrate` | Migration job | `[Install]`이 없어 부팅 때 실행하지 않고 배포 helper가 app 활성화 전에 실행합니다; uses the Unix socket `/var/run/postgresql` with `PGSSLMODE=disable` |
| `valkey-cache` | Cache, outbox wakeup 신호, Pub/Sub | TLS TCP `16379` only; per-service ACL accounts |
| `admin-dashboard-ingress` | 중앙 shortlink ingress | `admin-dashboard-ingress.container`가 정의합니다. 30192의 source-restricted shortlink와 loopback 30193의 health를 제공하며 관리자 웹을 호스팅하지 않습니다. |
| `hololive-youtube-po-c` / `hololive-youtube-po-b` / `hololive-youtube-po-d` | 격리 PO issuer | 중앙 Quadlet `c`, iris-seoul Quadlet `b`, kapu Quadlet `d` collector에 private Unix socket을 제공합니다. 앱 비밀·DB·helper socket을 공유하지 않습니다. native `a`의 issuer는 osaka1의 `hololive-youtube-po.service`입니다. |

## External Boundaries

| Boundary | Used by | Contract doc |
|---|---|---|
| Iris (Waydroid 16) KakaoTalk automation | `hololive-api`, `alarm-worker` | `contracts/iris-boundary.md` |
| PostgreSQL | Most runtime services | schema/migration files under `hololive/hololive-api/scripts/migrations` |
| Valkey | cache, rate limit, alarm dispatch and YouTube delivery outbox wakeup, member epoch Pub/Sub, job locks (no settings/ACL Pub/Sub) | `contracts/valkey_ephemeral_contract.md`, `QUEUE_AND_PUBSUB_CONTRACTS.md` |

## PostgreSQL 19.0

2026-12-20 공식 image 재빌드본으로 교체한 뒤 관찰한 현재 상태입니다.

- 서울 `holo-postgres`는 PostgreSQL 19.0(`aarch64-unknown-linux-musl`)이고, host `compose.env`의 `POSTGRES_IMAGE`가
  공식 `postgres:19.0-alpine`(2026-12-16 재빌드) image ID `sha256:c726edfe76fa67b7a1dc3f8c1c75d80e6e9c6b2fe8e3cad7ce947072a5fea57c`을 고정합니다.
  revision label은 없습니다(공식 image).
- postmaster 기동은 2026-12-20 16:34:34 UTC이며 container는 healthy, `NRestarts=0`입니다.
  데이터 volume은 `hololive-bot_holo-pg-data19`이고, 18 volume `hololive-bot_holo-pg-data`는 남아 있지 않습니다.
- `shared_preload_libraries`는 `pg_stat_statements,auto_explain`이고, 설치된 확장은 `amcheck` 1.5, `pg_buffercache` 1.7,
  `pg_stat_statements` 1.13, `pgstattuple` 1.5, `plpgsql` 1.0입니다.

18→19 전환(dump/restore, `scripts/deploy/pg-major-upgrade.sh`)은 hololive-bot #854, 공식 image 고정은 #872입니다.
이전 18.6·18.7 적용 기록은 Git 이력에 있습니다.

## PostgreSQL Observability

`amcheck`와 `pg_buffercache`는 `hololive_observability` 스키마에, `pg_stat_statements`와 `pgstattuple`은 `public`에 있습니다.
통계는 `pg_read_all_stats` 역할이 읽으며, exporter에는 `public` USAGE가 없습니다.

## PostgreSQL Resource Baseline

| 설정 | 현재 값 | 영속 설정 소유 경로 |
|---|---|---|
| 컨테이너 메모리 한도 | 4GiB | `deploy/quadlet/hololive-bot/holo-postgres.container`의 `Memory=4g` |
| `shared_buffers` | 1GB | `holo-postgres.container` 시작 인자; 컨테이너 한도의 25%를 배정하고 프로세스·파일 캐시 여유 유지 |
| `wal_buffers` | 64MB | `holo-postgres.container` 시작 인자; 피크의 WAL 버퍼 포화에 대비 |
| `effective_cache_size` | 3GB | `holo-postgres.container` 시작 인자; 공유 버퍼와 파일 캐시를 고려한 planner 추정치이며 별도 메모리 할당 아님 |
| `random_page_cost` / `jit` | 1.1 / off | `holo-postgres.container` 시작 인자; NVMe SSD 기반 OCI Block Volume과 짧은 OLTP 쿼리 기준. 2026-11-13 02:36 UTC `holo-postgres` 재시작부터 운영에 적용됐고 이전 값은 4 / on(기본값)입니다. unit 설치 뒤 첫 재시작부터 적용되므로 설치와 재시작을 같은 창에서 합니다 |
| `work_mem` / `maintenance_work_mem` | 4MB / 128MB | `holo-postgres.container` 시작 인자; 동시 쿼리·autovacuum의 메모리 배수를 고려 |
| `max_wal_size` | 2GB | `holo-postgres.container` 시작 인자 |
| `checkpoint_timeout` / `checkpoint_completion_target` | 30min / 0.9 | `holo-postgres.container` 시작 인자 / PostgreSQL 기본값; 체크포인트 직후 첫 페이지 수정의 full-page image를 줄이며 crash recovery 재생량이 그만큼 늘어남. 설치 뒤 첫 재시작부터 적용 |
| `wal_compression` | `lz4` | `holo-postgres.container` 시작 인자 |

메모리 한도에는 프로세스·공유 버퍼뿐 아니라 파일 캐시도 계상됩니다. `max_connections=61`(postgres_exporter의 collector 연결 1개를 예산에 더한 2026-10-25 값),
`fsync=on`, `synchronous_commit=on`, `full_page_writes=on`과 OCI 50GB·10 VPU/GB를 유지합니다.
`max_wal_size`는 WAL 공간의 절대 상한이 아니며, 상향하면 보관 공간과 crash recovery 시간이
늘어날 수 있습니다.

파일 기본값과 Quadlet 시작 인자가 다른 항목은 이후 reload에서 다시 재시작 필요 표시가
나타날 수 있으므로 실제 값과 `source=command line`을 함께 확인합니다.

## PostgreSQL TLS Baseline

Production PostgreSQL access is certificate-verified end to end. `holo-postgres`
loads a server certificate issued by the `iris-stack internal CA` covering
`holo-postgres`, `host.docker.internal`, `localhost`, the central host name and
its tailnet FQDN, the central tailnet/private/public IPs, and `127.0.0.1`/`::1`.
The certificate is a long-lived static file (the Seoul leaves are valid through 2031-10), not an
auto-renewed short-TTL lease: the `stack-secrets` master owns it at
`hosts/<host>/hololive-bot/postgres-tls/`, iris-stack `tools/ops/vault-publish.py`
pins it in Azure Key Vault, the consumer's `iris-vault-gate@<unit>.service` writes
it on every start to the tmpfs `/etc/stack-secrets/hololive-bot/postgres-tls/`, and Compose mounts
that directory read-only at `/run/hololive-bot/postgres-tls/`. Reissuance and
reload are approval-gated `stack-secrets-operations` work; no agent renews it in
place.

The container client set uses `verify-full` with
`/run/hololive-bot/certs/postgres-ca.pem`: `hololive-api`, `alarm-worker`,
central `collector-c`, Seoul `collector-b`, and kapu `collector-d`.
Native Osaka AP `collector-a`도 `verify-full`을 사용하며,
CA 경로는 host env generator가 지정하는 `/etc/stack-secrets/hololive-bot/certs/postgres-ca.pem`입니다.
`hololive-db-migrate`는 네트워크 없이 Unix 소켓(`/var/run/postgresql`)과 `PGSSLMODE=disable`로 접속합니다.

## Validation

```bash
./scripts/architecture/ci-boundary-gate.sh
```

## Related Files

- `deploy/quadlet/hololive-bot/`
- `deploy/podman/iris-seoul/`
- `scripts/deploy/ap-hosts/osaka.conf`
- `docs/current/PROJECT_MAP.md`
- `docs/current/runbooks/postgres-replication.md`
