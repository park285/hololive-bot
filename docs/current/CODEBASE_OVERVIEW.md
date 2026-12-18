# Codebase Overview

이 문서는 `hololive-bot` 코드베이스를 처음 보는 개발자가 전체 구조와 주요 실행 경로를 빠르게 파악하기 위한 온보딩 문서입니다. 운영 인벤토리의 정본은 `PROJECT_MAP.md`, 책임 경계의 정본은 `SERVICE_OWNERSHIP.md`, 배포 기준의 정본은 `DEPLOYMENT_BASELINE.md`입니다.

## 한 줄 요약

`hololive-bot`은 제품 코드가 Rust인 모노레포입니다(`collector`·`hololive-api`·`alarm-worker`가 모두 Rust 크레이트입니다). Kakao/Iris 봇 ingress, 알람 처리, collector AP fleet, 관리자 API, 공유 라이브러리를 `hololive-api` 통합 런타임(bot/admin/YouTube plane), `alarm-worker`, `collector`가 소유합니다. 중앙은 rootful Podman Quadlet, Seoul collector `b`와 kapu collector `d`도 rootful Podman Quadlet, Osaka collector `a`는 native systemd로 운영합니다. 관리자 웹은 iris-seoul의 `iris-console.service`가 제공합니다.

## 큰 구조

```text
.
├── hololive/
│   ├── hololive-api/               # Unified bot/admin/YouTube consume runtime
│   ├── hololive-alarm-worker/      # Alarm checker, dispatch queue, proactive egress
│   ├── hololive-collector/  # AP-fleet collector module
│   ├── hololive-shared/            # shared domain, config, providers, contracts, services
│   └── hololive-dbtest/            # PostgreSQL test harness and migration replay
├── docs/current/                   # current architecture, service, contract, runbook docs
├── scripts/                        # architecture, deploy, log, runtime, CI helpers
├── deploy/quadlet/                 # central Podman Quadlet units
│   ├── hololive-bot/               # installed to /etc/containers/systemd/hololive-bot/
│   ├── optional/x-spaces/          # drop-ins installed only when HOLOLIVE_X_SPACES_ENABLED=1
│   ├── optional/schedule-poster/   # drop-in installed only when HOLOLIVE_SCHEDULE_POSTER_ENABLED=1
│   ├── optional/schedule-poster-review/  # drop-in installed only when HOLOLIVE_SCHEDULE_POSTER_REVIEW_ENABLED=1
│   └── optional/broadcast-type-decision/ # drop-in installed only when HOLOLIVE_BROADCAST_TYPE_DECISION_ENABLED=1
├── deploy/podman/iris-seoul/       # iris-seoul collector b + issuer b Quadlet units
└── deploy/compose/                 # shared runtime contracts (README only)
```

루트 `Cargo.toml` 워크스페이스는 `hololive/` 아래 36개 Rust 크레이트(`hololive-process`, `hololive-shared`, `hololive-model`, `hololive-db`, `hololive-store`, `hololive-holodex`, `hololive-valkey`, `hololive-http`, `hololive-dbtest`, `hololive-api`, `hololive-api-shared`, `hololive-admin`, `hololive-schedule-poster`, `hololive-bot-commands`, `hololive-bot-durability`, `hololive-youtube`, `hololive-youtube-canonical`, `hololive-youtube-reconcile`, `hololive-youtube-observation`, `hololive-youtube-projection`, `hololive-collector`, `hololive-collector-core`, `hololive-collector-youtubejs`, `hololive-collector-providers`, `hololive-collector-lease`, `hololive-po-broker`, `hololive-alarm-worker`, `hololive-alarm-core`, `hololive-alarm-dispatch`, `hololive-alarm-checker`, `hololive-alarm-sources`, `hololive-alarm-youtube`, `hololive-render`, `hololive-render-schedule`, `hololive-render-calendar`, 스크립트 시험 전용 `hololive-scripttest`)를 묶습니다. `collector`는 Rust 바이너리이며, `hololive-api`는 Rust 바이너리·빌드 스크립트·Dockerfile 전환이 브랜치에 준비되어 있고, `alarm-worker`도 Rust 바이너리·빌드 스크립트·Dockerfile 전환이 브랜치에 준비되어 있습니다. 웹 구현·자격 증명·SSR·네이티브 배포는 `../iris-console`이 소유합니다.

## Runtime Services

The current production runtime set is three runtimes (`collector`, `hololive-api` and `alarm-worker`, all Rust crates in this workspace):

| Runtime | Path | Main responsibility | Typical port |
|---|---|---|---:|
| `hololive-api` | `hololive/hololive-api/` | Bot/admin planes plus YouTube consume/canonical persist | 30001/30006 |
| `alarm-worker` | `hololive/hololive-alarm-worker/` | Alarm checks, queue consumption, proactive notification egress | 30007 |
| `collector` | `hololive/hololive-collector/` | AP fleet fetch/normalize/lease/Publish (`a`/`b`/`c`/`d`) | 30005/30015/30025/30015(kapu) |

## Shared Libraries

`hololive/hololive-shared/` is the central shared module. It contains:

- domain models in `hololive/hololive-store/src/member.rs` and `hololive/hololive-holodex/src/live.rs`;
- config section types, loaders and pure validators in `hololive/hololive-shared/src/settings.rs` and `hololive/hololive-shared/src/runtimepolicy.rs` (runtime aggregates belong to each crate's `src/config`);
- typed infra constructors in `hololive/hololive-db/src/database.rs`, `hololive/hololive-holodex/src/lib.rs`, `hololive/hololive-store/src/iris.rs`;
- shared service implementations in `hololive/hololive-store/src` (for example `kakaoroom.rs`, `template.rs`) and YouTube value types in `hololive/hololive-model/src/youtube/`;
- runtime contracts under `hololive/hololive-model/src/contracts`;
- PostgreSQL/Valkey clients in `hololive/hololive-db/src/postgres.rs` and `hololive/hololive-valkey/src/lib.rs`; the Holodex API client in `hololive/hololive-holodex/src/`, template sample data in `hololive/hololive-store/src/template/fixtures/`, worker observability in `hololive/hololive-alarm-checker/src/metrics.rs`.

실행 구현의 조립은 각 module이 소유합니다. Rust `hololive-api`는 설정 적재의 `src/config`, process 자원과 3-Plane 조립의 `src/app`(및 `src/cmd`, `src/bin/hololive-api.rs`), `src/bot`에, bot 명령과 이미지 렌더링은 `hololive/hololive-bot-commands`, bot durable 저장소는 `hololive/hololive-bot-durability`, admin plane은 `hololive/hololive-admin`, 일정 포스터 수집·행 추출·변경 감지는 `hololive/hololive-schedule-poster`, YouTube plane은 `hololive/hololive-youtube`(runtime)와 `hololive/hololive-youtube-canonical`·`hololive/hololive-youtube-reconcile`·`hololive/hololive-youtube-observation`·`hololive/hololive-youtube-projection`, admin·bot plane이 함께 쓰는 코드는 `hololive/hololive-api-shared` 크레이트에 구현되어 있습니다.
Observation publish는 Rust `hololive-collector-lease/src/publish`, consume와 private reducer는 `hololive-api` YouTube plane이 소유합니다. Worker의 구독 서비스·private cache,
dedup·queue·dispatch outbox, alarm dispatch runner·formatter는 worker의 `hololive/hololive-alarm-checker/src/dedup.rs`, `hololive/hololive-alarm-core/src/ledger.rs`, `hololive/hololive-alarm-dispatch/src`가 소유합니다.
공용 strict 환경 파싱은 `iris-shared-envutil` crate, 순수 정책은 shared `hololive/hololive-shared/src/runtimepolicy.rs`, 설정 구획 타입·loader·순수 검증은
`hololive/hololive-shared/src/settings.rs`, 시간과 target-minute 계산은 `hololive/hololive-shared/src/rfc3339.rs`·`hololive/hololive-shared/src/alarmtiming.rs`, DB 구성은
`hololive/hololive-db/src/database.rs`가 담당합니다. API `BotPlaneConfig`/`AdminPlaneConfig`/`APIWorkerProfile`과 worker
`RuntimeConfig`/`AlarmWorkerProfile`은 각 크레이트의 `src/config`가 조립합니다.

Registry crates `iris-shared-*` (`Cargo.toml` `[workspace.dependencies]`) hold lower-level utilities shared outside the Hololive-specific crates.

## Core Data Flow

### Kakao Command Flow

```text
Kakao / Iris
  -> hololive-api (bot plane)
  -> command router / service clients
  -> PostgreSQL / Valkey / alarm APIs as needed
  -> Kakao / Iris response
```

The `hololive-api` bot plane owns webhook ingress and user-facing command routing. It must not take over alarm scheduling loops, proactive dispatch consumption, or shift admin responsibilities outside its plane.

### YouTube Collection Flow

```text
collector AP fleet
  -> Holodex / Official / YouTube.js fetch/normalize
  -> PostgreSQL source_observations Publish
hololive-api YouTube plane
  -> observation consume + canonical persist + notification intent
  -> alarm-worker
  -> room resolution, rendering, retry, delivery rows
  -> Iris / Kakao egress
```

YouTube notifications require the collector fleet and the `hololive-api` YouTube plane consumer. `alarm-worker` owns final delivery. Duplicate suppression depends on observation identity, PostgreSQL collection fences, and the dispatch worker's delivery claims.

### Config / Queue / Coordination Flow

```text
runtime services
  -> owning API/worker/collector config loader + shared strict/policy leaves
  -> PostgreSQL and Valkey
  -> member epoch Pub/Sub / alarm wakeup / runtime cache
```

`collector` scheduling uses PostgreSQL leases. It does not join this Valkey Pub/Sub or cache path.

내부 HTTP/H3 client에는 시작 시 적재한 옵션을 명시적으로 전달합니다. API bot·admin의 alarm client는
worker HTTP provider를 사용합니다. `alarmAdvanceMinutes` 공개 입력 범위는 `1..1440`이며, 저장 실패 때
이전 Get·disk 값과 worker 미호출을 유지합니다. 적용 뒤 응답 유실은 결과 불명으로 보고하며 자동 재시도나 파일 rollback을 하지 않습니다.

Queue and Pub/Sub behavior should be checked against `QUEUE_AND_PUBSUB_CONTRACTS.md` and `CONTRACT_MAP.md` before changing producers or consumers.

## Deployment Model

현재 production의 실행 경로는 다음과 같습니다. 모든 컴파일·테스트·이미지 빌드는 kapu에서 수행하고, 런타임 호스트에는 검증한 image/native bundle을 전송합니다.

| 대상 | 실행 방식·설정 | 배포·검증 절차 |
|---|---|---|
| 중앙 API·worker·collector `c`·infra | Podman Quadlet `deploy/quadlet/hololive-bot/` ([설치·운영](../../deploy/quadlet/README.md)) | [release runbook](runbooks/release.md); collector `c`와 issuer는 [paired cutover](runbooks/collector.md#isolated-po-token-lifecycle) |
| Seoul collector `b` | iris-seoul Quadlet `deploy/podman/iris-seoul/`, issuer `hololive-youtube-po-b` | `scripts/deploy/po-central-cutover.sh b`; [collector runbook](runbooks/collector.md) |
| Osaka collector `a` | native `hololive-collector@collector-a.service`와 `hololive-youtube-po.service` | `scripts/deploy/ap-host-native-deploy.sh`의 `osaka` 대상; [collector runbook](runbooks/collector.md) |
| kapu collector `d` | rootful Podman Quadlet `hololive-collector-d.service`와 격리 issuer `hololive-youtube-po-d.service` | 수동 설치(`deploy/podman/kapu/README.md`). osaka2는 2026-11-04 공개 진입점으로 바뀌어 collector를 두지 않습니다. |
| 통합 관리자 웹 | iris-seoul의 `iris-console.service` | Iris Console 운영 절차; 이 저장소의 [연결 경계](runbooks/admin-dashboard.md) |

`scripts/deploy/ap-hosts/*.conf`의 `AP_RUNTIME_MODE`는 Osaka에 `native`를 지정하며 다른 값은 받지 않습니다. iris-seoul `b`와 kapu `d`는 ap-hosts 대상이 아닙니다. 상태 확인은 `scripts/logs/`, host별 완료 판정은 `scripts/deploy/ap-completion-check.sh`와 collector runbook을 따릅니다.

Live deploy, restart, rollback, secret writes, and production config mutation require explicit operator approval.

## Collector Fleet Notes

`collector` is the four-member AP fleet: Osaka `a` (host-native, 30005), Seoul `b` (iris-seoul Podman Quadlet, 30015), central unsuffixed `collector` (`c`, Quadlet, 30025), kapu `d` (rootful Podman Quadlet, 30015 loopback·metrics `10.89.15.14:30096`). There is no extra central singleton beyond fleet member `c`. All four members share PostgreSQL collection leases through distinct `hololive_collector_a`/`b`/`c`/`d` logins over `verify-full` TLS. The important invariants are:

- collector owns fetch/normalize/lease/checkpoint/`source_observations` Publish only;
- `hololive-api` YouTube plane owns claim/finalize, canonical persist, notification intent, live-end finalizer, and retention;
- `members.photo` stays on hololive-api admin PhotoSync; YouTube channel photos are the `channel_photo` reducer;
- final notification delivery is owned by `alarm-worker`.

현재 수집기 운영 절차는 `docs/current/services/collector.md`와 `docs/current/runbooks/collector.md`를 따릅니다. 날짜가 붙은 계획과 Git 이력은 운영 기준이 아닙니다.

## Where To Start For Common Tasks

| Task | Start here |
|---|---|
| Find runtime ownership | `docs/current/SERVICE_OWNERSHIP.md` |
| Find module/service inventory | `docs/current/PROJECT_MAP.md` |
| Change deploy shape | `docs/current/DEPLOYMENT_BASELINE.md`, `deploy/quadlet/`, `deploy/compose/`, `scripts/deploy/ap-hosts/`, `scripts/deploy/lib/hololive-collector.service` |
| Release, rollback, or deploy | `docs/current/runbooks/release.md`, `docs/current/runbooks/rollback.md` |
| Change a runtime API contract | `docs/current/CONTRACT_MAP.md`, `docs/current/contracts/`, `hololive/hololive-model/src/contracts/` |
| Change runtime construction or cleanup | `hololive/hololive-api/src/{config,app,cmd}.rs` |
| Change YouTube collection | `hololive/hololive-collector/`, `docs/current/services/collector.md`, `docs/current/runbooks/collector.md` |
| Change Community collection | `hololive/hololive-collector/`, `docs/current/services/collector.md`, `docs/current/runbooks/collector.md` |
| Change final notification delivery | `docs/current/contracts/alarm.md`, `docs/current/QUEUE_AND_PUBSUB_CONTRACTS.md`, `docs/current/runbooks/alarm-worker.md`, `docs/current/runbooks/dlq-replay.md`, `hololive/hololive-alarm-worker/` |
| Change command handling | `hololive/hololive-bot-commands/src/handlers/`, `hololive/hololive-api/src/bot/orchestration/` |
| Change Hololive admin API / web | API: `hololive/hololive-admin/src/`; web: `../iris-console/`; operations: `docs/current/runbooks/admin-dashboard.md` |
| Run architecture checks | `scripts/architecture/` |
| Run deploy/status checks | `scripts/deploy/`, `scripts/logs/` |

## Verification Commands

Use the smallest command that matches the change. For Rust workspace changes, run the Rust gate and the release artifact verification of each affected service (`<svc>` is `hololive-api`, `hololive-alarm-worker` or `hololive-collector`):

```bash
RUST_TEST_THREADS=4 bash scripts/ci/rust-gate.sh
sh scripts/build/build-<svc>.sh --output-dir <dir> --version dev --revision "$(git rev-parse HEAD)" --target x86_64-unknown-linux-gnu --target-cpu x86-64
sh scripts/build/check-<svc>-artifact.sh <dir> --version dev --revision "$(git rev-parse HEAD)" --target x86_64-unknown-linux-gnu --target-cpu x86-64
```

For broad runtime changes, the non-deploying baseline is:

```bash
./build-all.sh --no-bump --build-only
cargo build --locked --workspace
RUST_TEST_THREADS=4 bash scripts/ci/rust-gate.sh
```

`./build-all.sh --no-bump --build-only` only builds Podman images; it never deploys. Central rollout follows the release runbook with explicit operator approval.

For documentation-only changes, review the diff and verify referenced source/command paths. For implementation changes affecting runtime ownership, use the existing product boundary checks:

```bash
./scripts/architecture/ci-boundary-gate.sh
```

## Practical Rules

- Start from the nearest `AGENTS.md`; subtree rules override broad repository rules.
- Keep service ownership boundaries intact.
- Do not add a Cargo dependency on another service's crate to bypass a contract.
- Keep generated files, runbooks and Quadlet units (central and iris-seoul) aligned when changing runtime shape.
- Use `tracing` for Rust logging and avoid logging secrets.
- Prefer small, reversible changes with targeted tests before broad build/test runs.
