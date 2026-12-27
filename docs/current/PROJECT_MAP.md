# Project Map

Module and runtime inventory for the `hololive-bot` workspace.

이 문서가 현재 런타임별 책임을 정합니다. 완료한 작업의 인계·검증 자료와 과거 아키텍처는 Git 이력에서 확인합니다. 과거 기록이나 장애 보고서는 현재 운영 절차가 아닙니다.

## Module Inventory

The [workspace manifest](../../Cargo.toml) maps each Cargo package to its directory.
Service entry points, shared infrastructure and test harnesses stay in `hololive/`.
Feature libraries live in `crates/` without the `hololive-` prefix. For example,
`cargo test --locked -p hololive-collector-youtubejs` selects `crates/collector-youtube-js/`.

| Module | Language | Path | Role | Port |
|--------|----------|------|------|------|
| `hololive-alarm-worker` | Rust (edition 2024) | `hololive/hololive-alarm-worker/` | Alarm checker, dispatch queue consumer, and proactive egress worker | 30007 |
| `hololive-alarm-core` | Rust (edition 2024) | `crates/alarm-core/` | Worker policies, dispatch ledger, notification keys and markers, KV contracts, and the handoff reconciler shared by both delivery paths | - |
| `hololive-alarm-youtube` | Rust (edition 2024) | `crates/alarm-youtube/` | YouTube outbox fan-out, dispatch, Iris handoff settlement, and delivery ledger SQL | - |
| `hololive-api` | Rust (edition 2024) | `hololive/hololive-api/` | Unified runtime hosting bot/admin planes and the YouTube consume plane | 30001/30006 |
| `hololive-admin` | Rust (edition 2024) | `crates/admin/` | Admin plane library linked by `hololive-api`: `/api/holo/*` router, dispatch operations, PhotoSync, settings apply | - |
| `hololive-schedule-poster` | Rust (edition 2024) | `crates/schedule-poster/` | Schedule poster pipeline library linked by `hololive-admin`: X poster collection, Vertex AI row extraction and translation, row checks, schedule change detection | - |
| `hololive-api-shared` | Rust (edition 2024) | `crates/api-shared/` | Library shared by the admin and bot planes: ACL, alarm HTTP client, Gemini decisions client, outbound request guard, schedule poster store | - |
| `hololive-bot-commands` | Rust (edition 2024) | `crates/bot-commands/` | Bot command library linked by `hololive-api`: message parser, member matching, command handlers, text formatting, calendar and schedule image rendering, live queries, thumbnails | - |
| `hololive-bot-durability` | Rust (edition 2024) | `crates/bot-durability/` | Bot durable store linked by `hololive-api`: SQLite inbox, reply outbox, command ledger, webhook nonces, official image store, and the operator console behind `bot-durable-admin` | - |
| `hololive-youtube` | Rust (edition 2024) | `crates/youtube/` | YouTube consume plane library linked by `hololive-api`: observation consume, canonical write, reconcile, target projection, retention | - |
| `hololive-dbtest` | Rust (edition 2024) | `hololive/hololive-dbtest/` | PostgreSQL test harness (`HOLOLIVE_TEST_POSTGRES_URL` temporary databases) and production migration replay support | - |
| `hololive-collector` | Rust + collector-owned YouTube.js helper | `hololive/hololive-collector/` | AP-fleet collector: Holodex / Official / YouTube.js fetch, normalize, collection lease, checkpoint, and observation Publish. No canonical tables, no notification outbox, no egress | 30005/30015/30025/30015(kapu) |
| `hololive-shared` | Rust (edition 2024) | `hololive/hololive-shared/` | Shared contracts and services; `iris` enables Iris client settings for API and alarm configuration | - |
| `hololive-store` | Rust (edition 2024) | `crates/store/` | Members and X Spaces; `iris` for room and handoff queries, `sender` for delivery, `templates` for message rendering and snapshots | - |
| `iris-shared-*` crates | Rust | `Cargo.toml` `[workspace.dependencies]` | Shared Rust utilities (`envutil`, `workercontract`, `logging`, `kakaoformat`, ...) | - |
| `iris-console` | Rust gateway + Android Kotlin | `../iris-console/` (iris-stack submodule) | Unified Iris/ChatBotRs/Hololive app source with account scopes; this technology inventory does not assert deployment completion. Host control API `iris-admin` belongs to Iris | 8878 (loopback) |
| `deploy/quadlet/hololive-bot` | Podman Quadlet | `deploy/quadlet/hololive-bot/` | Central production units (rootful Podman + systemd on hololive-seoul), installed by `scripts/deploy/sync-opt-current.sh`; see `deploy/quadlet/README.md` | - |
| `deploy/podman/iris-seoul` | Podman Quadlet | `deploy/podman/iris-seoul/` | iris-seoul collector `b` + isolated issuer `po-b` (rootful Podman, runc); deployed by `scripts/deploy/po-central-cutover.sh b`; see its README | - |

The Console module row describes the current Rust gateway + Android Kotlin source.
It does not replace deployed-generation evidence: runtime acceptance of the
gateway and the Android app is recorded by iris-console, not here. Runtime/deployment records, staged acceptance gates, and
rollback requirements remain authoritative and unchanged.

The private migration socket is a prepared 11.0.0
source contract, not evidence of live activation. Actual 10.2.0 pairing-baseline
acceptance must precede the final settings cutover; the deployment baseline retains
the recorded deployed layout until new rollout evidence replaces it.

## Runtime Operations Inventory

| Runtime | Module | Binary | Execution target | Port | Health / Ready | Service doc | Runbook |
|---|---|---|---|---:|---|---|---|
| `hololive-api` | `hololive-api` | `hololive-api` | Central Quadlet `hololive-api.service` | 30001/30006 | `https://127.0.0.1:30001/health` | `services/hololive-api.md` | `runbooks/hololive-api.md` |
| `alarm-worker` | `hololive-alarm-worker` | `alarm-worker` | Central Quadlet `hololive-alarm-worker.service` | 30007 | `https://127.0.0.1:30007/health` | `services/alarm-worker.md` | `runbooks/alarm-worker.md` |
| `collector` | `hololive-collector` | `collector` | Central Quadlet `hololive-collector-c.service` (`c`), iris-seoul Quadlet `hololive-collector-b.service` (`b`), Osaka native systemd `a`, kapu Quadlet `hololive-collector-d.service` (`d`) | 30005/30015/30025/30015(kapu) | `https://127.0.0.1:30025/ready` (central `c`; 원격 AP는 각 호스트 로컬 H3 `/ready`) | `services/collector.md` | `runbooks/collector.md` |

AP execution mode is owned by `scripts/deploy/ap-hosts/*.conf`: `osaka=native` (the only AP host; iris-seoul `b` moved
to Podman Quadlet on 2026-11-06 and is deployed with `po-central-cutover.sh b`). kapu `d` is a manually installed Quadlet (`deploy/podman/kapu/`), not an ap-hosts target. The native collector runs as
`hololive-collector@collector-a.service` and has no Compose or Quadlet
definition. The management web runs separately on iris-seoul as
`iris-console.service`; [its runbook](runbooks/admin-dashboard.md) documents the Hololive connection boundary.

Since 2026-10-07, the central API/worker/collector `c` and primary PostgreSQL run
on the separate Seoul central VM. It inherited the existing central address;
Seoul collector `b` and Iris Console remain on their original host. See the
deployment baseline for the terminated Osaka VM (its boot volume was deleted on
2026-11-13) and single-primary fence.

## Infra Services

| Quadlet unit / container | Role | Notes |
|---|---|---|
| `holo-postgres` | PostgreSQL data store | Bridge-networked PostgreSQL (`hololive-net`); publishes `${POSTGRES_PORT_BIND_IP}:5433` to container `5432`; `ssl=on`; `iris-stack internal CA` server cert mounted read-only from `/etc/stack-secrets/hololive-bot/postgres-tls/` at `/run/hololive-bot/postgres-tls/` |
| `hololive-db-migrate` | Migration bootstrap/apply job | One-shot unit with `Network=none` and an isolated admin Unix socket volume; no TCP admin/migrator route. Production activation is recorded separately in the deployment baseline |
| `valkey-cache` | AOF-backed cache and wakeups | Direct TLS `${VALKEY_BIND_IP}:16379`; the bot plane's local SQLite durable store (`BOT_DURABLE_STORE_PATH`) owns webhook nonces and dispatch state |
| `hololive-youtube-po-c` / `hololive-youtube-po-b` | Isolated PO issuer for central / Seoul collectors | Private Unix sockets; native Osaka uses `hololive-youtube-po.service`; kapu `d` uses `hololive-youtube-po-d.service` |
| `admin-dashboard-ingress` | Central shortlink ingress (the web runs on iris-seoul) | Not part of the 3 app runtime set |

## Cross-Runtime Contracts

- Contract map: `CONTRACT_MAP.md`
- Service ownership: `SERVICE_OWNERSHIP.md`
- Runtime runbook index: `runbooks/README.md`
- Deployment baseline: `DEPLOYMENT_BASELINE.md`
- YouTube notification split: `collector` AP fleet owns external fetch/normalize/collection lease/checkpoint/`source_observation` Publish; `hololive-api` YouTube plane owns observation consume, canonical persist, notification intent, live-end finalizer, and retention/replay; `alarm-worker` owns room resolution, rendering, retry, delivery rows, and Iris/Kakao egress.
- 일정 포스터 알림: hololive-api admin plane이 행 추출·게시물 대응과 같은 트랜잭션에서 `schedule_poster_notices`를 기록하고, bot plane이 카드를 한 번 그려 bot reply outbox로 LIVE 구독 방에 보낸다. 방 목록만 worker의 `/internal/alarm/channel/:id/live-rooms`가 준다. worker dispatch ledger는 텍스트 전용이라 카드를 실을 수 없어 이 경로만 API가 직접 보낸다. 상세 계약은 `services/schedule-poster-changes.md`의 "일정 알림"을 따른다.
- X Spaces: alarm-worker의 선택적 Node helper가 무료 웹 내부 API 관측을 수행하고 기존 dispatch ledger로 LIVE 구독 방에 시작 링크를 보낸다. Iris Console은 후보 세션 제출·상태 화면을, hololive-api는 암호화된 후보 저장을, worker는 검증·승격을 소유한다. 상세 계약은 `services/x-spaces.md`를 따른다.
- X Spaces 연결 복구는 관리 앱의 수동 쿠키 제출과 worker 후보 검증을 사용한다. 연결 상태는 현재 세션과 후보 검증 결과만 제공한다.

## Implementation Ownership

아래 경로는 같은 module identity와 세 runtime 안에서의 코드 소유 경계입니다. binary·port·migration·설치 경로는 위 인벤토리를 따릅니다.

| Owner | Current source paths | Responsibility |
|---|---|---|
| API composition | Rust `hololive/hololive-api/src/config` | API plane 설정·profile 적재와 검증 |
| API admin HTTP | Rust `crates/admin/src` | admin 조립·수명과 router·admin 전용 Stream handler. 제품 API handler는 `crates/admin/src/api` |
| API plane 조립 | Rust `hololive/hololive-api/src/app`, `src/cmd` | process 자원(`bot`·`admin`·`youtube_plane` pool, Valkey client 1개, bot·admin plane이 빌려 쓰는 단일 ACL Service·멤버 `Directory`·Holodex·공식 일정 서비스)의 생성·borrower join·최종 close, plane 사이 in-process 주입(admin→bot Iris 방 목록). |
| API bot runtime | Rust `hololive/hololive-api/src/bot` | Bot inbox/outbox/handoff 루프, Iris 웹훅 ingress, 명령 라우팅, short-link 및 `:30091/metrics` |
| 공식 봇 전송 | Rust `crates/store/src/kakaosender.rs`, `hololive/hololive-shared/src/kakaobot.rs` | SDK 연결·말풍선 구성·발송은 `hololive-store`의 `sender` 기능으로 선택합니다. 방 ID와 저장 영수증은 기능 선택과 관계없이 사용합니다. 공식 게이트웨이는 API 봇에서만 실행합니다. |
| API bot 명령 | Rust `crates/bot-commands/src` | 메시지 해석, 멤버 조회, 명령 handler와 답장 문구 |
| 메시지 템플릿 | Rust `crates/store/src/template`, `hololive/hololive-api/src/cmd/templates.rs` | [SQLite 게시 이력과 워커 스냅샷](runbooks/message-templates.md), 채널별 두 서식과 단문 검증 |
| API bot 저장소 | Rust `crates/bot-durability/src` | Bot durable SQLite inbox·reply outbox·명령 원장·웹훅 nonce·공식 이미지 저장과 `bot-durable-admin` 운영 명령 |
| API 이미지 렌더링 | Rust `crates/bot-commands/src/render`, `hololive/hololive-render`(공용 그리기·사진), `crates/render-calendar`, `crates/render-schedule` | [달력과 일정표](services/image-rendering.md)의 요청 병합·우선순위·결과 캐시와 CPU 렌더링 |
| API 일정 포스터 | Rust `crates/schedule-poster/src`, `crates/api-shared/src/scheduleposter` | 포스터 수집·행 추출·변경 감지는 전자, admin·bot plane이 함께 쓰는 `schedule_poster*` 테이블 SQL과 일정표 행·변경 적용은 후자 |
| API YouTube | Rust `crates/youtube-observation/src`, `crates/youtube-canonical/src/{canonicalwrite,community}`, `crates/youtube-reconcile/src`, `crates/youtube/src/{projection,runtime}` | observation consume, transaction 전용 canonical persist, 수집 대상 갱신·보존, replay 및 private reducer |
| Worker | `crates/alarm-core/src/{config,handoff,keys,kv,ledger,marker,payload}`, `crates/alarm-sources/src/{subscription,eventgrade}`, `crates/alarm-checker/src`, `crates/alarm-dispatch/src`, `crates/alarm-youtube/src/youtube`, `hololive/hololive-alarm-worker/src/runtime/valkey.rs`, `crates/store/src/iris/sender.rs` | worker `RuntimeConfig`·`AlarmWorkerProfile`, 구독 서비스, `/internal/alarm/*` HTTP handler·route registrar·요청 필수 값 검사(wire 타입은 shared `crates/model/src/contracts/alarm.rs`), 이벤트 등급 관측 소비·판정, dispatch 저장/발행·runner, Iris 발송 결과 분류, 실제 formatter |
| Collector | Rust `hololive/hololive-collector/src/{config,runtime}`, `crates/collector-core/src/collection`, `crates/collector-lease/src`(lease·`publish`), `crates/collector-youtube-js/src`(helper RPC·`youtubejscollector`). `hololive-youtube-observation` 교차 시험은 dev-dependency `hololive-collector-core`·`hololive-collector-lease`를 사용 | collector 설정·profile·tracing slot 정책, 순수 수집 계약, lease/checkpoint/observation publish, 스케줄러, helper RPC·로컬 pacing·pagination |
| Shared foundation | `hololive/hololive-shared/src/{runtimepolicy,settings,entrypoint,rfc3339,alarmtiming,tls}.rs`, `crates/db/src/database.rs`, `crates/holodex/src/lib.rs`, `crates/store/src/iris.rs`, `iris-shared-envutil` crate | strict 환경 파싱, 여러 runtime이 읽는 설정 구획 타입·loader·순수 검증, 세 runtime main의 `--check-worker-profile` 출력·파일 logger 조립, 순수 정책·시간 계산, 운영체제 신뢰 저장소로 서버를 검증하는 TLS client 설정, typed infra 생성자. runtime 설정 집계와 단일 runtime 전용 구획(hololive-api의 `PHOTO_SYNC_ENABLED`·`KAKAO_ROOMS`·`KAKAO_ACL_*` room ACL seed·내부 H3 client 옵션)은 각 크레이트의 `src/config`가, 한 plane만 쓰는 상수(`/api/holo` rate limit, bot 기동 시 Iris 대기, 방송 제목 길이)는 그 plane 패키지가 소유 |

Alarm HTTP provider는 worker이며 API bot·admin plane은 `ALARM_INTERNAL_URL`의 client입니다. 내부 HTTP/H3 client는 시작 시 적재한 `BotPlaneConfig::internal_h3`·`AdminPlaneConfig::internal_h3` 옵션을 명시적으로 받고, transport와 timeout은 각 plane이 소유합니다. Iris URL 파일의 동적 reload는 별도 기존 경로를 유지합니다.

API planes borrow one process-owned Valkey client. Their PostgreSQL pools remain
separate and stay open until every borrower joins; a failed join does not authorize
closing a resource still in use. The process also owns one member `Directory`, a
5-minute roster cache loaded through the `bot` pool and shared by the bot and admin
planes; admin member mutations and photo sync invalidate it. Valkey timeout
configuration belongs to `ValkeyConfig`, not a parallel MQ configuration type.

## Maintenance

- Non-secret host addresses are owned by `deploy/topology/hosts.conf`. Explicit AP host conf, central Quadlet unit
  (`deploy/quadlet/*/*.container`), collector b·d Podman Quadlet unit (`deploy/podman/*/*.container`), Nginx, nftables,
  and PostgreSQL HBA consumers are checked by `scripts/architecture/check-topology-parity.py`;
  update the owner and every affected consumer in one change.
- Collector slot values (service key, deploy kind, host, root, port, host env, collector and issuer units, network,
  images) are owned by `scripts/deploy/lib/collector-slots.tsv`, next to the scripts that read it, so every tool
  revision carries its own table. Shell consumers read it through `scripts/deploy/lib/collector-slots.sh`, remote stdin
  scripts receive the row as a `slot_*` preamble, the Python pair, stop-guard and kapu cutover tools parse the same
  file, and central publication installs both files into libexec beside `quadlet-prestart`. Unit files, installed unit
  templates and Dockerfiles stay declared artifacts; change a row together with its unit file.
- Keep Rust crate entries aligned with the root `Cargo.toml` workspace `members`.
- Keep runtime binary and central unit entries aligned with `deploy/quadlet/hololive-bot/`.
- Keep service docs and runbook links valid for all 3 runtime rows.
- Keep contract docs aligned with `crates/model/src/contracts/*`.
- Run `./scripts/architecture/ci-boundary-gate.sh` for architecture-wide changes.
- Architecture: 3 app runtimes (collector AP fleet in Rust; `hololive-api`, `alarm-worker` 모두 Rust). `hololive-api` hosts the bot/admin/YouTube planes in one process; bot and admin listen on ports 30001/30006.
- Central startup uses the Quadlet units in `deploy/quadlet/hololive-bot/` and starts `hololive-api`, `hololive-alarm-worker`, fleet member `c` (`hololive-collector-c`, 30025), its isolated issuer and central infra; unhealthy containers are stopped gracefully by `HealthOnFailure=stop` (StopSignal and StopTimeout) and restarted by systemd (collector and issuer excepted). Runtime hosts use verified images with no builds, following the release runbook; `hololive-api` and `hololive-alarm-worker` are replaced only through `scripts/deploy/quadlet-redeploy-service.sh`.
- iris-seoul `b` uses `deploy/podman/iris-seoul/` units with no central service interpolation or dependencies. Osaka `a` runs only as a native systemd unit and kapu `d` as a Quadlet; neither has a Compose overlay. [Deployment Baseline](DEPLOYMENT_BASELINE.md) distinguishes the prepared layout from actual host acceptance.
- Retired runtime names: `hololive-alarm`, `hololive-scraper`, `rust-dispatcher`, `hololive-admin`, `hololive-rs`, `youtube-producer`.
