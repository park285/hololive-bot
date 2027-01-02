# Service Ownership

## Scope

현재 3개 app runtime(`hololive-api`, `alarm-worker`, `collector`)의 책임 경계와 금지 소유 범위를 정리합니다. `hololive-api`는 bot/admin/YouTube plane을 한 프로세스에서 호스팅합니다.

## Ownership Matrix

| Runtime | Owns | Provides | Consumes | Must not own | Detail |
|---|---|---|---|---|---|
| `hololive-api` | Bot plane: Kakao/Iris webhook ingress, command routing, user-facing replies. Admin plane: dashboard-facing admin HTTP control plane + `members.photo` Holodex PhotoSync product path. YouTube plane: observation claim/finalize, canonical persist, notification intent, live-end finalizer, retention/replay | Kakao webhook/H3 ingress, Admin API, YouTube consume | PostgreSQL (`hololive_runtime`), Valkey, Iris, worker alarm HTTP API through bot/admin clients | alarm checking worker, alarm scheduling loops, proactive dispatch queue consumption, proactive notification egress (except schedule poster card notices sent through the bot reply outbox), collector scrape/lease | `services/hololive-api.md` |
| `alarm-worker` | Alarm HTTP provider, alarm checker, alarm scheduler, 이벤트 등급 관측 소비·판정, dispatch queue publishing/consumption, proactive notification egress | Alarm HTTP provider, alarm queue publisher/consumer, YouTube outbox dispatcher | PostgreSQL (`hololive_alarm_worker`), Valkey, `settings.json`, Iris | Kakao command routing, YouTube collection, YouTube canonical detection write, 게임 서버 호출·이벤트 등급 관측 발행 | `services/alarm-worker.md` |
| `collector` | AP fleet (`a`/`b`/`c`/`d`) external clients, provider adapters, fixture-backed parsing, normalization, collection target read, DB job lease/fence, bounded scheduling, rate limit/retry/cooldown, checkpoint, observation publish, provider health, collector c 전용 이벤트 등급 게임 수집·관측 발행 | Community/content/live/stats/profile/photo/schedule observations for the `hololive-api` YouTube plane, 이벤트 등급 관측 for `alarm-worker` | PostgreSQL (`hololive_collector_a`/`b`/`c`/`d`) | canonical tables, live transition, domain watermark, notification intent/outbox, profile/photo 최종 선택, proactive egress | `services/collector.md` |

## 저장 데이터 소유

SQLite 파일은 `hololive-api`만 엽니다. 파일마다 마이그레이션 원장과 배타 잠금이 따로 있습니다.

| SQLite 파일 | 내용 | 다른 접근 |
|---|---|---|
| `bot-durable.db` | 웹훅 inbox와 방별 선두, 웹훅 nonce, 명령 실행 원장, 답장 outbox와 이미지, 재발송·폐기 감사 | `bot-durable-admin`이 실행 중인 저장소에 연결합니다. |
| `kakao-official-images.db` | 공식 봇 응답 이미지. 마지막 사용 뒤 7일까지만 제공하는 사본 | 공개 `/i/` 경로로 읽습니다. |
| `templates.db` | 메시지 템플릿과 단문의 게시 이력 | `alarm-worker`는 `templates.snapshot.json`만 읽습니다. |

PostgreSQL은 여러 프로세스가 함께 쓰는 상태를 소유합니다. 아래 쓰기 주체는 실행 코드 기준이며 표별 권한은 `manifest.txt` 마지막 파일의 [실물 계약](../../hololive/hololive-api/scripts/migrations/contracts)이 확인합니다.

| 영역 | 표 | 쓰기 주체 |
|---|---|---|
| 멤버 | `members` | API |
| 방과 권한 | `acl_*` | API |
| 방 목록과 발송 중지 | `kakao_rooms`, `kakao_room_delivery_pauses` | API, worker |
| 알림 구독 | `alarms`, `alarm_room_display_names`, `alarm_upcoming_candidates` | worker |
| 알림 발송 원장 | `alarm_dispatch_*` | worker. 운영자 재처리와 정산은 API, 격리 종결 기록은 승인된 `scripts/maintenance` SQL |
| 이벤트 등급 | `event_grade_*` | 관측과 수집 임차는 collector c가 DB 함수로, 판정과 요청은 worker |
| X 타임라인 | `x_timeline_*` | 게시물과 수집 상태는 collector가 DB 함수로, 수집 대상 등록은 API(일정 포스터) |
| X Spaces | `x_space_session`, `x_space_starts` | 후보 저장은 API, 검증·승격과 시작 기록은 worker |
| 일정 포스터 | `schedule_poster*` | API |
| 수집 작업과 관측 발행 | `youtube_collection_job_leases`, `source_collection_checkpoints`, `source_observations`, `source_observation_payloads`, `source_observation_provenances` | collector. 보존 기한이 지난 관측 정리는 API |
| 수집 대상 | `youtube_collection_target*`, `youtube_collection_projection_generations` | API |
| 관측 처리 | `source_observation_queue`, `source_observation_applications`, `source_observation_repeat*`, `source_observation_decisions`, `source_reconciliation_conflicts` | API. 대기열 추가와 충돌 기록은 collector |
| 관측 어휘와 보존 상태 | `source_observation_{providers,kinds,completeness_values,continuity_values,entity_kinds}`, `observation_contract_generations`, `source_observation_*_state`, `source_observation_replay_epoch` | 어휘와 계약 세대는 마이그레이션, 보존 상태와 재생 기준은 API |
| YouTube 정본 | `youtube_live_*`, `youtube_content_alarm_tracking`을 뺀 `youtube_content_*`, `youtube_channel_*`, `youtube_videos`, `youtube_community_posts`, `youtube_schedule_items`, `youtube_video_availability`, `youtube_broadcast_type_decisions`, `youtube_collab_decisions` | API |
| YouTube 발송 원장 | `youtube_notification_*`, `youtube_content_alarm_tracking`, `youtube_community_shorts_alarm_states` | 발송 의도와 추적 시작은 API, 발송·정산과 발송 표시는 worker |
| 마이그레이션 원장 | `schema_migrations`, `schema_migration_checksums` | `db-migrate` |

미사용 과거 표 8종(`member_schedule_card_templates`, `message_strings`, `notification_template_revisions`, `notification_templates`, `source_observation_consumer_offsets`, `youtube_channel_profiles`, `youtube_community_shorts_source_posts`, `youtube_notification_delivery_telemetry`)과 `notification_template_row_version()` 함수는 epoch-5 후속 마이그레이션 `003_epoch5_drop_retired_tables.sql`에서 제거했습니다.

## Split Rules

- Cross-service APIs must use documented contracts under `docs/current/contracts/` and `crates/model/src/contracts/*`.
- Service-to-service `internal` package imports are not allowed as an ownership shortcut.
- Queue/PubSub changes must update `CONTRACT_MAP.md`, `QUEUE_AND_PUBSUB_CONTRACTS.md`, and affected service docs.
- Unclear ownership is marked `검토 필요` in the service doc instead of being silently assigned.
- 각 runtime은 소유 loader(API `hololive/hololive-api/src/config/load.rs`의 `load_runtime_config`, worker `crates/alarm-core/src/config.rs`의 `RuntimeConfig::load`, collector `hololive/hololive-collector/src/config.rs`의 `RuntimeConfig::load`)에서 plane 설정·worker 관계·DB 옵션을 자원 생성 전에 검증합니다.
  worker profile 적재(`hololive/hololive-api/src/config/worker_profile.rs`의 `load_api_worker_profile`, `crates/alarm-core/src/config/profile.rs`의 `load`, `hololive/hololive-collector/src/config/profile.rs`의 `load`)는 profile 자체의 수치 정책을 검증하고, `--check-worker-profile`(`hololive/hololive-shared/src/entrypoint.rs`의 `worker_profile_check`)은 같은 runtime 환경과 로컬 CA를 받아 무접속 DB preflight까지 수행합니다.
  API source-observation의 transaction/batch/lease/shutdown 및 alarm dispatch의 attempt/lease/handoff 관계를 유지합니다.
  실제 TLS·권한·endpoint 검증은 별도입니다.
- API `hololive/hololive-api/src/app/infra.rs`의 `Infrastructure::open`이 process 자원을 만듭니다.
  `bot`·`admin`·`youtube_plane` pool, Valkey client 1개, 단일 ACL Service, `bot` pool로 읽는 멤버 `Directory` 1개, 단일 Holodex·공식 일정 서비스입니다.
  `youtube_plane` pool은 YouTube plane(`crates/youtube/src/runtime.rs`)에 넘깁니다.
  bot/admin plane은 Valkey client·ACL·멤버 `Directory`·Holodex를 빌려 쓰며 독자적인 close 권한이 없습니다.
  `Directory`는 멤버 목록을 5분 동안 재사용하며, admin의 멤버 변경과 사진 동기화가 이 캐시를 비우면 bot 명령·방송 페이지·카드 사전 렌더도 다음 조회부터 새 목록을 읽습니다.
  내부 H3 옵션은 적재한 설정에서 오고, 그 밖의 client timeout과 transport는 각 plane이 소유합니다.
- API planes register acquired resources immediately for rollback.
  The process joins every borrower, including durable samplers, before `Infrastructure::close` closes the `bot`, `admin` and `youtube_plane` pools; the Valkey client is dropped with its last reference.
  `shutdown(deadline)` receives the remaining process-stop budget; join timeout preserves live resources and the error instead of starting duplicate cleanup.
  A never-started admin plane is already quiescent and must not retain the process owner indefinitely.
- Bot inbox settlement detaches from an already-canceled claim context only for the existing finite cleanup budget and fenced control-reserve operation.
  It persists a bounded reason code, not arbitrary cause text; stale tokens cannot release a new owner's claim.
- Cross-module behavior tests use the `hololive-youtube` dev-dependency on `hololive-collector` (`crates/youtube/Cargo.toml:27`) so YouTube plane tests run the actual publisher (`crates/youtube-observation/src/tests/support.rs`) without a runtime dependency on a peer crate.
  Test dependencies follow the data flow one way (collector ← youtube); alarm-worker does not require the api or collector module.
  The api consumer pins the `youtube_live_sessions` facts that worker upcoming candidates read, and the worker pins its reading of those facts with SQL-seeded rows (`crates/alarm-core/src/ledger/tests/upcoming.rs`); api tests drive the shared `alarmhttp` client against a stub that returns the worker `/internal/alarm/settings` envelope, and the actual worker handler/client roundtrip is tested in `crates/alarm-sources/src/subscription/tests.rs`(worker handler)와 `crates/api-shared/src/alarmhttp/tests.rs`(client).

## Shared Package Retention

`hololive/hololive-shared/src`는 외부 안정 API 전체가 아니라 monorepo 내부 cross-runtime 계약면입니다. 단일 runtime만 소비하는 실행 구현은 해당 크레이트의 `src/`로 이동하지만, 다음 범주는 shared에 남습니다.

- Cross-runtime 계약·domain 값: `crates/model/src/contracts/*`(YouTube 저장 payload는 `crates/model/src/contracts/youtube`), domain 값(`crates/store/src/member.rs`·`crates/holodex/src/live.rs`), hololive-api bot/admin이 쓰는 alarm HTTP client인 `crates/api-shared/src/alarmhttp.rs`.
  요청·응답 wire 타입은 `crates/model/src/contracts/alarm.rs`(경로·subscription wire는 `contracts/alarm/subscription.rs`) 하나이고, 서버 handler·route registrar·필수 값 검사는 worker `crates/alarm-sources/src/subscription/routes.rs`가 소유합니다.
  worker 발송과 API 관리자 재처리·정산이 함께 쓰는 `alarm_dispatch_deliveries.status` 값(`crates/alarm-core/src/ledger/model.rs`의 `Status`, `crates/admin/src/dispatchops/model.rs`의 `Status`)과, worker 발송 원장(alarm dispatch·YouTube)과 API bot reply outbox가 함께 쓰는 Iris 조회 결과의 handoff 판정(`crates/store/src/iris/handoff.rs`의 `decide`)과 결과 코드(같은 파일의 `Code`)도 shared에 있습니다.
  확인 간격은 worker의 두 원장이 같은 파일의 `next_step`을 함께 쓰고, bot reply outbox는 `hololive/hololive-api/src/bot/runtime/durable/handoff.rs`의 `next_step`을 따로 씁니다.
  재발송 예산과 정산은 각 원장 owner가 소유합니다.
- 공통 기반: `iris-shared-envutil` crate(`envutil`, `Cargo.toml:24`)·`hololive/hololive-shared/src/runtimepolicy.rs`·`hololive/hololive-shared/src/settings.rs`, `hololive/hololive-shared/src/entrypoint.rs`(세 runtime main의 `--check-worker-profile` 출력과 파일 logger 조립), `hololive/hololive-shared/src/rfc3339.rs`, `hololive/hololive-shared/src/alarmtiming.rs`, `crates/db/src/database.rs`, `crates/holodex/src/lib.rs`, `crates/store/src/iris.rs` 및 DB/cache/member/delivery/template·HTTP 서버 기반.
  `hololive/hololive-shared/src/settings.rs`는 설정 구획 타입·loader·순수 검증만 소유하고, API와 worker가 함께 쓰는 `HOLODEX_*` loader와 검증은 `crates/holodex/src/settings.rs`가 소유하며, runtime 설정 집계와 worker profile 조립은 API·worker `hololive/hololive-api/src/config`·`crates/alarm-core/src/config`가 소유합니다.
  shared `crates/store/src/iris/sender.rs`는 요청·결과·sender interface와 Iris transport만 둡니다.
  DB factory는 설정을 DB options로 변환하며 순수 `crates/db/src/postgres.rs`에 startup settings 의존을 넣지 않습니다.
- YouTube 공통 라이브러리: `crates/model/src/youtube/tracking.rs`, `crates/model/src/youtube/contentid.rs`, `crates/model/src/youtube/timestamp.rs`.
  API만 쓰는 canonical 저장은 API `crates/youtube-canonical/src/canonicalwrite.rs`의 transaction 전용 함수가 소유합니다.
  호출자가 없던 HTML/RSS scraper·parser·admission·YouTube 분산 limiter는 제거했으며, collector의 로컬 요청 pacing은 `crates/collector-youtube-js/src`에 있습니다.
- Worker 전용 구현은 `crates/alarm-core/src/config`, `crates/alarm-sources/src/subscription.rs`·`subscription/routes.rs`·`checker/dedup.rs`·`ledger.rs`, `crates/alarm-dispatch/src/render.rs`, YouTube 발송 원장 SQL과 감사 로그 값 도우미는 `crates/alarm-youtube/src/youtube/{store,queries}`로 회수했습니다.
  Alarm dispatch 큐 envelope `Event`·retry metadata·canonical 검증과 envelope fixture는 `crates/alarm-core/src/payload.rs`가 소유하고, envelope에 싣는 payload 타입도 같은 파일에 있습니다.
  Alarm dispatch runner와 SQL은 `crates/alarm-dispatch/src/runner.rs`·`crates/alarm-core/src/ledger.rs`가 소유합니다.
- API admin plane만 쓰는 `members.photo` Holodex PhotoSync는 주기 실행·재시도, 사진 SQL, 고해상도 URL 변환까지 `crates/admin/src/photosync.rs`가 소유합니다.
  shared Holodex provider는 채널 ID별 사진 URL을 돌려주는 `channel_photos`(`crates/holodex/src/provider.rs`) 하나만 엽니다.
- API admin·bot plane이 함께 쓰는 일정 포스터 저장소(`schedule_poster*` 테이블 SQL, 일정표 행·변경 적용)는 `crates/api-shared/src/scheduleposter.rs`가 소유합니다.
- Collector의 순수 job 계약·target snapshot·수집 입력/결과·retry 값은 `crates/collector-core/src/collection`, lease SQL은 `crates/collector-lease/src`, observation publish·checkpoint SQL은 `crates/collector-lease/src/publish`가 소유합니다.
  Provider는 저장 adapter를 import하지 않습니다.
  API의 consume·canonical·replay·retention과 private reducer는 `crates/youtube/src/{sourceobservation,canonicalwrite,reconcile,community}`가 소유합니다.
  공용 envelope·canonical JSON·hash·lease 값 계약은 shared `crates/model/src/contracts/sourceobservation`에 남습니다.
- Observation publisher와 consumer는 서로 import하지 않으며 같은 테이블을 각자의 DB role 권한으로 다룹니다.
  실제 발행·소비 교차 시험은 `hololive-youtube`의 dev-dependency `hololive-collector`(`crates/youtube/Cargo.toml:27`)를 사용합니다.
  테스트 소비가 있다는 이유로 단일 runtime의 실행 구현을 shared에 남기지 않습니다.
- YouTube outbox formatter의 `MemberNameSource`는 메시지마다 PostgreSQL 표시명 정본을 조회합니다.
  Valkey 이름 cache를 정본으로 사용하지 않으며, 조회 오류와 성공한 빈 결과는 [alarm 계약](contracts/alarm.md)의 서로 다른 경로를 따릅니다.

YouTube dispatcher와 수집 실행처럼 단일 owner로 확정된 코드는 각각 `crates/alarm-youtube/src/youtube`와 `hololive/hololive-collector/src/runtime`이 소유합니다.
public package 잔류는 구현 ownership을 공유한다는 뜻이 아니며, 새 single-owner 실행 구현을 `hololive/hololive-shared/src`에 추가할 근거로 사용할 수 없습니다.

## Validation

```bash
cargo test --locked -p hololive-api -p hololive-alarm-core --lib -- config::
cargo test --locked -p hololive-collector config::
cargo test --locked -p hololive-youtube-observation --lib
cargo test --locked -p hololive-collector-lease --lib -- publish::
cargo test --locked -p hololive-alarm-core --lib -- ledger:: payload::
```
