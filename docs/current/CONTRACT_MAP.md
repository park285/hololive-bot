# Contract Map

## Scope

현재 내부 HTTP JSON, 같은 프로세스 plane 사이 in-process 주입, PostgreSQL outbox, Valkey Pub/Sub, Iris external boundary와 public redirect 계약을 한눈에 추적합니다.
RPC/gRPC 전환은 이 문서 범위가 아닙니다.

## Contract Inventory

| Contract ID | Provider | Consumer | Transport | Path/Event/Queue | Contract package | Version | Tests | Detail |
|---|---|---|---|---|---|---|---|---|
| `x.spaces.session` | `hololive-api` admin plane | Iris Console, alarm-worker | HTTP JSON + PostgreSQL | `/api/holo/x-spaces/session`; `x_space_session` | `crates/store/src/xspaces.rs` | revision fenced candidate/active | session DB tests, generated web contracts | `services/x-spaces.md` |
| `alarm.http` | `alarm-worker` | `hololive-api` bot/admin clients | HTTP JSON | `/internal/alarm/*` | route constants·request/response wire types: `crates/model/src/contracts/alarm.rs`·`crates/model/src/contracts/alarm/subscription.rs`; client: `crates/api-shared/src/alarmhttp.rs`; server handler·registrar: `crates/alarm-sources/src/subscription/routes.rs` | unversioned | shared client tests; worker handler·registrar tests and actual handler/client roundtrip tests | `contracts/alarm.md` |
| `alarm.dispatch` | `alarm-worker` | `alarm-worker`; `hololive-api` admin plane (DLQ·quarantine 조회와 감사 기록을 남기는 requeue·settle 쓰기, `crates/admin/src/dispatchops`) | PostgreSQL dispatch outbox + in-process wakeup | `alarm_dispatch_events` (room-agnostic payload), `alarm_dispatch_deliveries` (per-room state incl. `retry`/`dlq`/`quarantined`) | delivery status values `Status` in `crates/alarm-core/src/ledger/model.rs` (admin side: `crates/admin/src/dispatchops/model.rs`); envelope version, payload type `Event`, canonical validation and envelope fixtures in `crates/alarm-core/src/payload.rs` (fixtures `payload/fixtures/*.json`), outbox in `crates/alarm-core/src/ledger/publish.rs` | `VERSION: u8 = 1` in `crates/alarm-core/src/payload.rs`, always written by the publisher; status values follow `alarm_dispatch_deliveries_status_check` | envelope fixture tests, publisher/dispatchoutbox tests, admin dispatchops tests | `contracts/alarm.md` |
| `youtube.outbox.egress` | `hololive-api` | `alarm-worker` | PostgreSQL outbox table + payload-free Valkey wakeup | `youtube_notification_outbox` rows; alarm-worker owns claim, render, per-room delivery, and final send state; wakeup list `youtube:delivery:wakeup` (`QUEUE_AND_PUBSUB_CONTRACTS.md`) | payload JSON: `crates/model/src/contracts/youtube.rs` (`Video`, `Short`, `Community`); worker 원장 SQL·감사 로그 값: `crates/alarm-youtube/src/youtube/{queries,store,engine/audit.rs}` | table schema; payload field names, order and omitempty fixed to stored rows | payload JSON shape tests, outbox dispatcher tests | `contracts/alarm.md` |
| `alarm.state.read` | `alarm-worker` (data owner) | `hololive-api` | PostgreSQL table read | `alarms` direct reads: YouTube plane `notification_channel_ids.sql` (projection tx, `members` JOIN, graduated excluded, `LIMIT`). Bot/admin planes use `alarm.http`; API config and both builders require `ALARM_INTERNAL_URL` | `crates/youtube/src/runtime` (`queries/notification_channel_ids.sql`) | SQL asset, unversioned | YouTube runtime `roster.rs` (`Statement::asset(include_str!(...))` embeds the SQL assets, so a missing asset fails the build of the crate); the alarms write repository stays in alarm-worker `crates/alarm-sources/src/subscription.rs` (`Store`; no other crate depends on `hololive-alarm-worker`) | `contracts/alarm.md` |
| `shortlink.youtube` | `hololive-api` | browsers, KakaoTalk scraper, `alarm-worker` grouped message renderer | External HTTPS redirect | `GET`, `HEAD` `/l/:videoID` | `hololive/hololive-api/src/bot/runtime/shortlink.rs` | route constants, unversioned | route, origin, scraper rejection, render tests | `contracts/shortlink.md` |
| `kakao.official.images` | `hololive-api` bot plane | 카카오톡 공식 봇 이미지 스크래퍼, 공식 봇 방 클라이언트 | External HTTPS static image | `GET`, `HEAD` `/i/:sha256.:ext` on `KAKAO_BOT_IMAGE_BASE_URL`; SQLite `kakao-official-images.db` | `hololive/hololive-api/src/bot/runtime/imagehost.rs`, `hololive/hololive-api/src/bot/official/images.rs` | content-addressed, unversioned | route, retention, reply composition tests | `contracts/kakao-official-images.md` |
| `kakao.official.streampages` | `hololive-api` bot plane | 공식 봇 `라이브`·`예정`·`일정` 카드와 alarm-worker 묶음 알림 카드의 `더보기` 버튼을 누른 사용자 | External HTTPS HTML | `GET`, `HEAD` `/live`, `/upcoming[?ch=…]`, `/schedule?ch=…[&days=…]`, `/streams?v=…` on `KAKAO_BOT_IMAGE_BASE_URL` (이미지 공개가 켜졌을 때만) | `hololive/hololive-api/src/bot/runtime/streampage.rs`, `crates/bot-commands/src/formatter/streams.rs` (`live_list`, `upcoming_page_path`, `schedule_page_path`), `hololive/hololive-shared/src/streampage.rs` (`/streams` 경로·`v` 검증, alarm-worker `dispatch/render/card.rs`가 생성) | route constants, unversioned | page, escaping, query validation, failure, more-button tests | `services/hololive-api.md` (카카오톡 공식 봇 ingress), `services/alarm-worker.md` (카카오톡 공식 봇 방) |
| `settings.update` | `hololive-api` admin-plane settings API | `iris-console` (admin caller), `alarm-worker` (`PUT /internal/alarm/settings` apply, `settings.json` startup restore) | HTTP JSON + shared settings file; no Pub/Sub | `POST /api/holo/settings`, `settings.json` | `settings.json`·응답 `settings`: `hololive/hololive-shared/src/alarmtiming.rs` (`Settings`, `read_settings`); HTTP 요청·응답 envelope: `crates/admin/src/api/settings.rs` (`Update`, `View`); `settings.json` 저장·응답 `runtime` 키: `crates/admin/src/settings.rs` (`Service`) · `crates/admin/src/settings/applier.rs` (`Applied`, `Runtime`) | unversioned | `update_applies_once_writes_once_and_keeps_the_go_shapes` in `crates/admin/src/api/tests/settings.rs` | `contracts/settings.md` |
| `admin.api` | `hololive-api` admin plane | `iris-console` gateway·Android | HTTP JSON | `/api/holo/*` | `crates/admin/src`; schema `contracts/admin-api.openapi.json` | unversioned; console pins a hololive-bot revision | schema checks in `crates/admin/src/api/tests/contract.rs`, `contract_changes.rs` and `contract_rows.rs` (`cargo test -p hololive-admin --lib -- api::tests::contract`) call the real router and validate requests and responses against the schema file | `contracts/admin-api.md` |
| `iris.webhook` | Iris / Redroid | `hololive-api`, `alarm-worker` | External HTTP/H3 boundary | inbound `POST /webhook/iris` (`hololive-api` bot plane `hololive/hololive-api/src/bot/runtime/webhook.rs`); outbound Iris `POST /reply`·`GET /reply-status/<request ID>`(bot plane·worker), `GET /rooms`(방 목록), `GET /ready`(bot 기동 대기 `Ping`), 경로 상수는 iris-client-rs `iris-client/src/client.rs`(`PATH_REPLY`·`PATH_REPLY_STATUS`·`PATH_ROOMS`·`PATH_READY`) | external boundary, no in-repo contract package | external | webhook route: `hololive/hololive-api/src/bot/runtime/tests.rs` (`webhook_route_admits_dedupes_enforces_limit_and_reports_metrics`, `webhook_body_read_timeout_is_request_timeout`); transport: `crates/store/src/iris/sender/tests.rs` | `contracts/iris-boundary.md` |

관리자 멤버 쓰기는 기존 생성 201·변경 200과 `status`·`message`를 유지하며 저장·캐시 결과를 `persisted`·`cacheSynced`·`memberId`·`replayed`로 구분합니다.
동일 생성 입력만 기존 행의 동기화를 복구하고 불일치는 409입니다.
[API 서비스 계약](services/hololive-api.md#관리자-멤버-쓰기)의 Console projection 제한을 따릅니다.
`settings.update`의 요청 경계는 알 수 없는 필드를 400으로 거부하며 다른 API의 decoder 정책을 일괄 변경하지 않습니다.

## Holodex 외부 API 전송 예외

Holodex 외부 API 클라이언트(`crates/holodex/src/client.rs`)만 TLS HTTP/2 전용으로 연결합니다.
Rust 클라이언트는 ALPN에 `h2`만 내고 HTTP/2 prior knowledge로 연결하므로 `h2`를 고르지 않는 서버와는 연결하지 않습니다.
Holodex upstream의 HTTP/2 SETTINGS frame을 HTTP/1.x malformed response로 해석한 운영 장애가 재현돼 둔 예외이며, 내부 Iris 경로·ingress·server와 다른 외부 호출은 H3 또는 명시적 HTTP/1.1 계약을 유지합니다.
Holodex가 HTTP/1.1 또는 H3를 안정적으로 지원한다는 upstream 계약과 회귀 증거가 확보되거나, 예외 경로가 Holodex 외부 API 클라이언트 밖으로 확장될 때 재검토합니다.

## Source Observation Ownership

`alarm.http`의 관리 통계는 `GET /internal/alarm/count`와 shared `EntryCount` 응답을 사용한다.
worker가 방·채널 쌍을 집계하고 admin plane은 전체 알림 목록을 적재하지 않는다.
provider를 먼저 배포한 뒤 consumer를 배포한다.

관리 API의 [알람 페이지와 방별 상세](contracts/admin-api.md)는 워커의 [구독 조회](contracts/alarm.md#구독-목록의-페이지-조회)를 사용합니다.
`POST /internal/alarm/keys/page`는 방·채널 고유 키를 반환하고 `GET /internal/alarm/room/:id/view`는 진행자까지 구분합니다.
콘솔은 진행자 해지에 `DELETE /api/holo/alarms/host`만 사용합니다.
기존 목록과 채널 해지 경로는 유지합니다.

bot plane의 일정 알림은 `GET /internal/alarm/channel/:id/live-rooms`와 shared `LiveRooms`로 LIVE 구독 방을 받는다. 같은 순서로 worker를 먼저 배포한다.

Source observation의 공용 envelope·canonical JSON·hash·lease 계약은 `crates/model/src/contracts/sourceobservation`이 소유합니다.
Collector의 순수 수집 계약은 `crates/collector-core/src/collection`, lease SQL은 `crates/collector-lease/src`, publish/checkpoint는 `crates/collector-lease/src/publish`가 소유합니다.
API `crates/youtube-observation/src`은 consume/replay/retention을, `crates/youtube-canonical/src/canonicalwrite`는 transaction 전용 canonical 저장을 소유합니다.
실제 양 구현을 연결하는 교차 DB 시험은 `hololive-youtube-observation` 시험(`crates/youtube-observation/src/tests/`)이 `hololive_collector_lease::publish`를 호출해 수행하며, upcoming candidate의 canonical clock 시험은 worker `crates/alarm-core/src/ledger/tests/upcoming.rs`에 있습니다.
[Canonical JSON v1](contracts/source-observation-canonical-json-v1.md).

## Runtime DB acquisition capacity (D09)

`crates/db/src/database.rs`의 `runtime_options`는 `crates/db/src/postgres/pool.rs`가 쓰는 `AcquirePolicy`를 명시적으로 설정합니다.
`youtube_plane`, `alarm_worker`, `collector`는 reserve 1, `bot`과 `admin`은 reserve 0이며 모두 획득 예산은 5초입니다(`hololive/hololive-api/src/app/infra.rs`, `hololive/hololive-alarm-worker/src/runtime/infra.rs`, `hololive/hololive-collector/src/runtime/infra.rs`).
bot의 inbox·command·reply 원장은 SQLite(`crates/bot-durability/src/durability`)이므로 PostgreSQL control 경계가 없습니다.
reserve 1의 max는 2 이상이어야 하고 min 0은 유효합니다.
worker task 수를 연결 수와 합산하지 않습니다.
`maintenance_options`·`open_maintenance`, replay CLI(`hololive/hololive-api/src/replay_epoch.rs`)와 db-migrate는 `acquire: None` 정책을 유지합니다.

설정 loader와 `--check-worker-profile`(`hololive/hololive-shared/src/entrypoint.rs`의 `CHECK_WORKER_PROFILE_FLAG`)은 runtime과 같은 DB config/options를 `crates/db/src/postgres/pool.rs`의 `Pool::preflight`(`crates/db/src/database.rs`의 `preflight`)에 전달합니다.
로컬 CA 파일·풀 수명·Ping 옵션·유효 reserve/일반 용량을 연결 없이 검사하며, 그 뒤에만 logger·pool·listener·worker를 생성합니다.
profile만으로 수치를 검증하는 `load_api_worker_profile`(`hololive/hololive-api/src/config/worker_profile.rs`)·`crates/alarm-core/src/config/profile.rs`의 `load`·`hololive/hololive-collector/src/config/profile.rs`의 `load`와 달리 CLI에는 runtime 환경·로컬 CA가 필요합니다.
성공은 원격 TLS/SAN·인증·권한의 증거가 아닙니다.

일반 획득은 물리 연결을 요청하기 전 `max_conns - reserved_conns` 한도를 따릅니다.
`Pool::acquire`·`acquire_until`로 얻는 `Lease`(쿼리·트랜잭션·복사)와 `Pool::ping`이 같은 pool 경로를 거치며, rows/transaction의 연결 반환까지 permit을 유지합니다.
5초는 gate와 물리 pool/연결 준비 대기를 합친 예산이고 SQL 실행 timeout이 아닙니다.
더 이른 부모 deadline, SQLSTATE, commit 결과 불명 및 취소 독립 rollback 5초는 바꾸지 않습니다.

control 표시는 다음 짧은 DB 경계에서만 사용합니다.

- **source observation:** `crates/youtube-observation/src/repository.rs`의 `Repository::control_lease` 예산 안의 claim budget 갱신+canonical/finalize 한 transaction, retry/dead-letter 정산 및 같은 retry 경로의 종료 release. consume callback은 DB transaction 전용이며 provider 호출이 없습니다.
  기존 source DB 슬롯과 슬롯 대기를 포함한 timeout은 유지합니다.
  claim·queue snapshot·projection refresh·live-end sweep·retention·replay는 일반 획득입니다.
- **alarm worker:** `settlement_lease`(`crates/alarm-core/src/ledger/connection.rs`, `crates/alarm-youtube/src/youtube/store/connection.rs`)와 `settlement_lease_until`(`crates/alarm-youtube/src/youtube/store/connection.rs`)을 쓰는 정산입니다.
  alarm dispatch는 `begin_request`·`mark_sent`·`reissue_request`(`ledger/request.rs`)와 `route_failures`·`route_sending_failures`·`requeue_pre_send`·`release_leased`·`move_to_dlq`·`quarantine`(`ledger/transition.rs`), YouTube delivery는 `begin_sending`(`youtube/store/claim.rs`)·prepared/started failure(`youtube/store/failure.rs`)·`complete_sent`(`youtube/store/complete.rs`)·`advance_request_generation`(`youtube/store/send_request.rs`)입니다.
  YouTube delivery에서 `begin_sending`을 뺀 정산은 호출마다 5초 예산 하나를 쓰며, 재시도와 결과 재조회도 그 예산 안에서 control로 연결을 얻습니다.
  다만 `advance_request_generation`은 재시도와 결과 재조회 없이 한 번만 시도합니다.
  admission·fanout·request 준비·조회·maintenance·실제 provider 호출은 일반 경로입니다.
  일반 용량을 모두 점유한 상태에서 alarm dispatch의 `begin_request`·`mark_sent`·`route_failures`·`release_leased`는 `settlements_use_the_reserved_connection_while_ordinary_capacity_is_held`(`ledger/tests/transition.rs`), YouTube delivery의 `begin_sending`·`complete_sent`는 `begin_and_complete_use_the_reserved_connection_while_ordinary_capacity_is_held`(`youtube/store/tests.rs`)가 끝까지 실행되는지 검증합니다.
  `complete_sent`의 재조회와 재시도는 `an_interrupted_completion_is_read_back_and_retried_on_the_reserved_connection`(`youtube/store/tests/settlement.rs`)이 같은 상태에서 검증합니다.
  나머지 정산은 같은 두 함수로 연결을 얻습니다.
- **collector:** lease renewal 한 번, 기존 supervision 경계의 fenced release/defer, empty completion, 기존 publish 예산 안의 observation/checkpoint+lease terminal transaction.
  후보 조회·lease 획득·input 조회·provider 대기·수집에는 표시하지 않습니다.
  admitted execution deadline은 publish까지 계속 적용하고 기존 독립 cleanup 예산과 provider gate join 규칙은 유지합니다.

runtime의 raw 직접 연결(`crates/db/src/postgres/direct.rs`의 `connect`) 사용은 없습니다.
migration 전용 연결과 nil-policy 테스트 pool은 runtime 보호 범위가 아닙니다.
transaction callback은 받은 tx를 재사용하며, commit 결과 재조회는 Commit이 물리 연결을 반환한 뒤 수행합니다.
정책 pool에 bypass API를 추가하면 별도 소유권 검토가 필요하며 generic 지원으로 간주하지 않습니다.

`hololive_db_pool_*`(`crates/http/src/exposition.rs`의 `POOL_PREFIX`, 값은 `crates/db/src/postgres/pool.rs`의 `Pool::visit_metrics`)의 wait는 native pool 대기만 측정하고 바깥 gate 대기를 포함하지 않습니다.
worker deadline에는 gate 대기가 포함됩니다.
기존 API process 공유 Valkey/member cache와 backing bot pool의 종료 소유권은 바꾸지 않습니다.
이 reserve는 DB/network 장애나 제어 작업끼리의 경합을 없애지 않으며, 운영 활성화 증거는 별도입니다.


## Contract Change Rule

- Contract package, route constant, request/response shape, queue key, event type, error code가 바뀌면 이 문서와 개별 contract 문서를 함께 갱신합니다.
- Queue/PubSub 변경은 `QUEUE_AND_PUBSUB_CONTRACTS.md`도 갱신합니다.
- Error response 변경은 `ERROR_CONTRACT.md`도 갱신합니다.
- Provider/consumer가 불명확하면 `검토 필요`로 표시하고 확정처럼 쓰지 않습니다.

## Validation

in-process 계약은 Rust 컴파일과 소비 plane의 시험이 검증합니다.
수동 재실행 CLI는 `hololive/hololive-api/src/replay_epoch/tests.rs`의 `help_and_validation_and_config_error_exit_codes`가 검증합니다.
