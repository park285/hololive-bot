# Service: alarm-worker

## Runtime identity

| Field | Value |
|---|---|
| Module | `hololive-alarm-worker` |
| Binary | `alarm-worker` |
| Quadlet unit | `hololive-alarm-worker.service` (container `hololive-alarm-worker`) |
| PostgreSQL role | `hololive_alarm_worker` |
| Port | `30007` |
| Health endpoint | `https://127.0.0.1:30007/health` over H3 |
| Ready endpoint | `https://127.0.0.1:30007/ready`; diagnostic `https://127.0.0.1:30007/internal/ready` with `X-API-Key` |

## Role

Alarm checker/scheduler, alarm HTTP provider, alarm dispatch queue publishing/consumption, YouTube outbox dispatch, proactive notification egress를 담당합니다.

## 이벤트 등급 알림

`!이벤트등급 <점수> [jp|us|global]`은 서버를 지정하지 않으면 JP, global을 지정하면 AS를 씁니다. 명령은 게임 서버를 호출하지 않습니다. 최근 2분 안에 적용한 catalog에서 활성 상태인 일반·릴레이 마라톤 챕터가 하나일 때만 방·사용자별 점수를 등록하며, 다시 등록하면 같은 요청의 점수만 바뀝니다. 릴레이는 해당 챕터의 종료 시각을 안내합니다.

worker는 게임 서버를 직접 호출하지 않고 [collector c](collector.md#이벤트-등급-수집-collector-c-전용)가 `event_grade_publish`로 발행한 관측(`event_grade_observations`)을 읽습니다. 적용을 마치고 30일이 지난 관측은 발행 함수가 지우며, 적용하지 않은 관측은 지우지 않으므로 소비 순서에 빈 곳이 생기지 않습니다. 지역마다 10초 주기로 `event_grade_consumer_offsets.applied_seq` 다음 순번부터 최대 50건을 적용하며, 관측 적용과 offset 전진은 한 트랜잭션입니다. 의미상 거부(알 수 없는 챕터, 잘못된 순위표, 오류 클래스 22·23)는 그 관측만 건너뛰고 offset을 전진합니다. 그 밖의 오류와 `schema_version`이 1이 아닌 관측은 해당 지역의 소비를 멈춥니다.

판정은 이벤트 종료와 랭킹 공개 가운데 늦은 시각 이후에 관측한, 등록한 서버·이벤트·챕터의 마라톤 점수판 최종 컷만 씁니다. 컷과 같은 점수는 경계 동점이며, 공개 후 24시간 안에 관측한 최종 자료가 없으면 실패 결과를 보냅니다. 지역에 아직 적용하지 않은 발행(`published_seq > applied_seq`)이나 진행 중인 cutoff 수집 lease가 있으면 그 지역의 만료와 판정을 미룹니다. 그래서 기한 안에 수집했지만 기한 뒤에 적용한 최종 컷도 판정에 씁니다. 판정은 지역 advisory 공유 잠금 아래에서 하고 collector c의 발행은 같은 키의 배타 잠금을 잡으므로, 판정 도중 새 발행이 끼어들지 않습니다. 결과는 먼저 고정한 뒤 같은 요청 ID로 기존 dispatch outbox에 넣고, 문구는 worker 코드가 만듭니다.

worker의 DB 권한은 이벤트 등급 canonical 테이블 쓰기, 관측·지역 상태·수집 lease 읽기, 소비 offset 갱신입니다. 관측을 쓰거나 발행 함수를 실행할 수 없습니다. 이 기능을 만드는 `002_epoch4_event_grade`는 후속 DB 변경이므로 포함한 배포는 승인된 정비 창에서 진행합니다.

## Owns

- Alarm HTTP provider route registration for `/internal/alarm/*` (`crates/alarm-sources/src/subscription/routes.rs`: handler with required-field checks, route registrar; the request/response wire types are shared `crates/model/src/contracts/alarm/subscription.rs`)
- LIVE subscriber room list for hololive-api schedule poster notices (`GET /internal/alarm/channel/:id/live-rooms`, `Store::live_rooms` in `crates/alarm-sources/src/subscription.rs`: LIVE subscribers minus `kakao_room_delivery_pauses`). The card egress itself is hololive-api's bot reply outbox, not a worker delivery row.
- YouTube alarm checking and scheduling loops
- Dispatch queue publish path
- Dispatch queue consume/render/send path, serialized by PostgreSQL `FOR UPDATE SKIP LOCKED` row claims and the single Quadlet instance
- Alarm state cache warming and mutation coordination where configured
- Pending `youtube_notification_outbox` claim/render/send under the `youtube_delivery` profile executor
- v1 YouTube outbox는 v3 ledger로 넘기지 않고 `youtube_delivery` dispatcher가 direct egress까지 소유 (`shadow|cutover` handoff 삭제)
- Birthday and anniversary celebration production

방송·콘텐츠·축하·X 스페이스 알림에는 단일·묶음·길이와 무관하게 자동 전체보기 패딩을 넣지 않습니다. worker의 렌더러와 dispatch 설정에는 접기 옵션이 없습니다. `BOT_SEE_MORE_FOLD`는 API의 조회·보고서 표시를 제어하며, worker는 공통 설정 로딩에서 값 형식만 검증합니다. 사용자 template/채널 override의 직접 패딩, 기존 예약 본문과 pinned request의 본문·route·ID는 유지합니다.

## Provides

| Contract | Type | Path/Event/Queue | Consumers |
|---|---|---|---|
| Alarm HTTP provider | internal HTTP JSON | `/internal/alarm/*` | `hololive-api` bot/admin clients |
| Alarm dispatch egress | PostgreSQL table | `alarm_dispatch_deliveries` | Iris/Kakao via alarm-worker egress |
| YouTube outbox dispatch | PostgreSQL table | `youtube_notification_outbox` | Iris/Kakao via alarm-worker egress |
| Alarm subscriptions | PostgreSQL `alarms` | `crates/alarm-sources/src/subscription.rs` (`Store`, HTTP routes), `crates/alarm-checker/src/targets.rs` (`Subscribers`, checker reads) | both read PostgreSQL directly; there is no shared in-process subscription state or cache |

Worker 설정은 `crates/alarm-core/src/config`, 실제 구독 서비스는
`crates/alarm-sources/src/subscription.rs`, alarm HTTP handler(필수 값 검사 포함)·route registrar는
`crates/alarm-sources/src/subscription/routes.rs`, dedup·queue·dispatch 저장은
`crates/alarm-checker/src/dedup.rs`·`crates/alarm-core/src/ledger.rs`(발행은 `ledger/publisher.rs`)가 소유합니다. Alarm dispatch runner·SQL은
`crates/alarm-dispatch/src/runner.rs`(runner)·`crates/alarm-core/src/ledger.rs`(SQL), 실제 YouTube formatter는 `crates/alarm-dispatch/src/render.rs`입니다.
큐 envelope 타입 `Event`·canonical 검증·envelope fixture는 `crates/alarm-core/src/payload.rs`(fixture는 `crates/alarm-core/src/payload/fixtures/`)가 소유합니다.
Shared에는 route 상수·HTTP wire 타입·envelope 버전 상수(`crates/model/src/contracts/alarm.rs`) 및 실제 공용 DB·시간·target-minute primitives가 남습니다. envelope에 싣는 payload 타입은 `crates/alarm-core/src/payload.rs`, HTTP client는 `crates/api-shared/src/alarmhttp.rs`에 있습니다.

YouTube dispatcher의 `Claimed`(`crates/alarm-youtube/src/youtube/engine.rs`)는 delivery 행·outbox·해당 claim 증거를 함께 유지하고, 발송 작업(`crates/alarm-youtube/src/youtube/engine/dispatch/task.rs`의 `Task`)은 이 선택과 고정 요청·시작된 영속 operation을 함께 다룹니다. 단건·묶음·저장 요청 복구·기존 단건 fallback이 같은 관계를 사용하며, 결과 집계와 mutex는 배치 결과가 함께 소유합니다. 영속 JSON, 요청 generation, claim 검증·해제, `outcome_unknown`과 기존 retry/fallback 정책은 바꾸지 않습니다.

## Consumes

| Dependency | Purpose | Failure impact |
|---|---|---|
| PostgreSQL (`hololive_alarm_worker`) | alarm/member/channel state and delivery outboxes | alarm evaluation, alarm HTTP CRUD/query, or proactive delivery fails |
| PostgreSQL YouTube outbox | claim, render, per-room delivery, and final send state | YouTube notification dispatch pauses |
| Valkey | dispatch wakeup, cache, member epoch Pub/Sub | dispatch wakeup and cache coordination degrade |
| `settings.json` + `PUT /internal/alarm/settings` | alarm advance minutes restore at startup and runtime apply from `hololive-api` | a failed apply keeps the previous target minutes until re-apply or restart |
| 카카오톡 공식 봇 API (`KAKAO_BOT_TOKEN`, 선택) | `kakao:<botGroupKey>` 방으로 보내는 알림 | 값이 없으면 공식 봇 방 알림만 확정 실패로 닫힙니다. Iris 방은 영향이 없습니다 |

## Must not own

- YouTube collection, owned by `collector`
- YouTube canonical persist and notification intent, owned by `hololive-api` YouTube plane
- Kakao command parsing, owned by the `hololive-api` bot plane

## Startup requirements

Chzzk·Twitch client와 조회 루프, platform mapping 동기화는 제거했습니다. 관련 자격 증명과 `ALARM_TWITCH_ENABLED`를 소비하지 않습니다. 보관된 비유튜브 방송 envelope는 전송 전에 기존 실패 경로로 거부하며 YouTube URL로 바꾸지 않습니다. 기존 retry 상한과 DLQ 전이는 유지합니다. X Spaces·celebration 알림과 YouTube 상태 소유권은 별도 계약대로 유지합니다.

- PostgreSQL and Valkey availability
- `NOTIFICATION_SCHEDULER_ROLE=worker` in the current deployment; the production validator accepts `worker|off`, and the Quadlet unit pins `worker` so the single instance always runs the alarm checker/scheduler
- A single running instance: proactive egress exclusivity comes from PostgreSQL `FOR UPDATE SKIP LOCKED` row claims plus the Quadlet `ContainerName=`/fixed host port, not from a Valkey lease
- `STACK_WORKER_PROFILE_FILE=/run/hololive-bot/worker-profiles/alarm-worker.json`
- production profile executors `alarm_dispatch` and `youtube_delivery` enabled; v1 `youtube_delivery` is a canonical direct-egress pipeline, not a v3 handoff source
- Alarm timing/config env

## Shutdown behavior

- Stop the alarm HTTP listener gracefully.
- Stop scheduler/checker loops gracefully.
- Stop dispatch queue and YouTube outbox consumers during shutdown.

Runtime은 scheduler·egress·celebration·X Spaces runner를 같은 취소 및 종료 대기 경계에서 관리합니다. 부모가 살아 있을 때 자식의 자체 timeout은 runtime 오류로 전달합니다. 종료 기한을 넘겨도 HTTP cleanup은 호출하며, 작업 대기 실패와 cleanup 오류를 함께 반환합니다.

기념일 알림은 매일 설정한 KST 시각에 그날 생일·데뷔 기념일인 활동 중 멤버를 구독 방마다 한 번 발행합니다. 2월 29일 생일·데뷔일은 평년에는 2월 28일에 축하하고, 생일 횟수는 데뷔 뒤 해마다 셉니다. 실행이 실패하면 같은 KST 날짜 안에서 5분 뒤 다시 시도합니다. 발행은 이벤트 키로 중복을 막으므로 재시도해도 같은 방에 두 번 보내지 않습니다.

부모 종료에 따른 순수 context 오류만 정상 종료로 처리합니다. 취소와 실제 오류가 함께 반환되면 오류 채널 또는 ERROR 로그에 원인을 남기며, 종료 중 소비되지 않는 오류 채널 때문에 작업이 멈추지 않도록 합니다.

Alarm-worker는 Karing template을 보내지 않습니다. Karing 전역 전송 슬롯과 chunk planner는 Karing 경로와 함께 삭제했습니다. admission을 증명하지 못한 202 결과 불명은 SENDING(YouTube outbox), quarantine(alarm dispatch)으로 보존하고, handoff 결과 불명은 두 handoff reconciler가 격리합니다.

Alarm dispatch payload/전달 문맥 복원 실패와 event 누락은 PostgreSQL worker fence 및 rows-affected 검증으로 DLQ 전이가 확인된 뒤 해당 delivery의 dedup 키를 해제합니다. 전이 실패·정상 전달·retry·결과 불명에서는 이 해제를 수행하지 않습니다.

Event 조회나 복원·거절 정리 실패로 배치를 반환하지 못하면, 확정된 DLQ를 제외한 미발송 lease를 기존 `release_leased`(`crates/alarm-core/src/ledger/transition.rs`)로 반환합니다. 부분 발송 입력은 반환하지 않으며 attempt·send-unit·미발송 dedup 키를 유지합니다. 정리는 요청 취소와 독립된 최대 5초로 제한하고, 정리 실패도 원래 오류와 함께 반환합니다. 이미 terminal이거나 다른 worker가 소유한 row는 DB fence가 보호합니다.

## 발행·복구 계약

발행 결과는 입력 ordinal별 receipt로 확인합니다. 저장된 active delivery와 SENT는 수용된 발행이며, payload collision과 DLQ·QUARANTINED·CANCELLED는 성공으로 표시하지 않습니다. 방별 수용 결과만 dedup·tier에 반영하므로 한 방의 성공이 다른 방의 복구를 막지 않습니다. commit 응답이 불명확하면 안정적인 event key·payload hash·delivery key를 한 번, 최대 5초 동안 확인하고 확인되지 않은 항목은 성공 처리하지 않습니다.

upcoming 알람 선정은 채널별 확인 시각에 맞춥니다. 채널은 가장 가까운 예정 시작이 45분 안이면 1분, 3시간 안이면 3분, 12시간 안이면 10분, 그보다 멀면 15분 뒤에 다시 확인합니다. 예정 방송이 없으면 1분 뒤에 확인하고, 5분마다 모든 채널을 확인합니다. 어느 예정 방송의 사전 알림 시각(예정 시작 − 목표 분)이 그보다 이르면 그 시각에 확인하므로 45분보다 먼 목표(최대 1440분)도 제때 보냅니다. 평가 창은 그 채널의 직전 확인부터 현재까지입니다. 직전 확인이 그 채널의 예정 간격에 조회 lookback(주기 + 15초)을 더한 것보다 오래됐으면 창을 그 길이로 잘라 장애 뒤에 오래된 분 전 알람을 만들지 않습니다. 확인 사이에 새로 공지된 방송도 이 창 안에서 지난 목표를 한 번 받습니다. 창 안에서 여러 목표를 지났으면 조회 lookback 안에서 지난 가장 큰 목표를 보내고, 그런 목표가 없으면 가장 최근에 지난 목표를 보내서 알림의 분 값이 실제 남은 시간과 크게 어긋나지 않게 합니다.

선정된 upcoming 알람은 `alarm_upcoming_candidates`에 최초 category·본문 입력·방을 저장해 commit합니다. 저장할 후보가 없는 채널 평가는 DB에 쓰지 않습니다. 보장 시작점은 이 durable staging commit입니다. 평가 창이 지난 뒤에도 미발행 후보를 복구하되 예정 시작 시각 이후에는 분 전 알람을 만료시킵니다. 확인된 일정 변경·방송 종료·구독 해제는 사유를 남겨 종료하며, 단순 조회 목록 누락만으로 취소하지 않습니다. 최신 provider 응답은 과거 canonical 보강과 분리하고 canonical 종료는 선정 이후의 실제 상태·일정 관측 시각(`status_observed_at`, `schedule_observed_at`)만 사용합니다. 확정된 최초공개도 일반 방송과 같은 분 전·시작 알림 후보입니다(`contracts/alarm.md`). 예정 시각도 저장되는 `last_seen_at`은 이 최신성의 증거가 아닙니다. 과거 행의 관측 시각은 추정하지 않습니다. Claim 대기 뒤 발행 직전에도 미발행 후보의 기한을 재검사하며, 이미 수용된 delivery의 현행 재시도 정책은 별도로 유지합니다. 제목 변경은 기존 event key/hash의 collision 거절 계약을 유지합니다. 시청자 수처럼 관측마다 바뀌고 본문에 쓰지 않는 값은 event payload identity에서 제외하므로, 같은 event에 나중에 합류한 방의 delivery는 그 값 차이만으로 거절되지 않습니다.

미발행 후보가 `schedule_changed` 또는 `subscription_removed`로 끝난 뒤 같은 키가 다시 선정되면, 더 새 선택 시각·기한·정본 상태·기존 delivery 부재·event payload 일치를 확인해 후보만 다시 엽니다. 다른 종료 사유와 모든 기존 delivery 상태는 보존합니다. 선정 시각이나 최근 검사 시각보다 오래된 검사·종료 요청은 현재 후보를 덮지 않습니다. 일정 복귀와 재구독, 종료 행 잠금 뒤 재선정, 발행과 재선정의 경합은 격리 PostgreSQL 시험으로 확인합니다.


방송 checker는 LIVE의 `status_observed_at`, UPCOMING의
`schedule_observed_at`을 각 최신성 창의 하한부터 현재까지로 제한합니다. 관측 시각이
NULL이거나 미래이면 후보에서 제외합니다. LIVE guardrail 로그도 실제로 읽은 시각을
`status_observed_at` 필드로 기록합니다.

LIVE 시작 catchup과 guardrail은 방송마다 `기준 시각 − 24시간` 이후의 LIVE event·delivery를
근거로 봅니다. 기준 시각은 과거의 실제 시작 시각, 그것이 없으면 과거의 첫 LIVE 관측 시각
(`live_first_seen_at`), 둘 다 없으면 평가 시각입니다. 예정 시각은 쓰지 않습니다(갱신되지 않은
예정 시각이 며칠 전 사전 알림까지 근거로 넓혀 시작 catchup을 막지 않도록). 평가 시각 기준 창이
아니므로 24시간 넘게 이어지는 방송도 최초 알림을 근거로 유지하여 같은 방에 catchup을 다시
만들지 않고, guardrail 로그의 `dispatch_since`도 그 방송의 하한을 기록합니다. 시작·관측 시각이
모두 없는 채로 24시간을 넘긴 방송만 평가 시각 창으로 돌아가 catchup을 다시 시도할 수 있으며,
이미 보낸 방은 `duplicate_sent`로 끝나고 그 사이 본문 field가 바뀌었으면 collision 경고로
드러납니다.

방별 근거는 발송을 마친 SENT delivery(발송 시각 기준)와 catchup event(`live_catchup`)의
delivery 가운데 DLQ·QUARANTINED·CANCELLED로 끝난 것(실패 종료 시각 기준)입니다. catchup
delivery의 dedupe key는 방송마다 하나라서, 실패 종료된 방은 ledger가 재발행을 `rejected_terminal`로
거절합니다. 그래서 catchup을 다시 만들지 않고, guardrail도 매분 경고하지 않고
`terminal_delivery` 지표로만 구분합니다. 실패 자체는 DLQ 지표와 delivery 상태가 드러냅니다.
N분 전·일정 변경 알림은 key가 달라 실패해도 catchup을 막지 않습니다. 아무 결과가 없는 방만
`partial_delivery`·`missing_delivery` 경고 대상입니다.

구독자는 `Subscribers`(`crates/alarm-checker/src/targets.rs`)가 주기마다 PostgreSQL에서 읽습니다. Valkey 구독자 set·빈 set 확인·전체 rebuild는 없습니다.


YouTube 전송은 `youtube_delivery.executor.attempt_timeout`을 실제 전송 예산으로 사용합니다. dispatcher의 발송 timeout(`crates/alarm-youtube/src/youtube/engine.rs`의 `send_timeout`)이 이 값이며 별도 설정 키는 없습니다. `youtube_delivery.delivery_send_timeout_ms`는 11.0.0에서 제거되었고, worker settings는 모르는 키를 거부합니다.

발송 후 `complete_sent`(`crates/alarm-youtube/src/youtube/store/complete.rs`)·`apply_started_failure`(`crates/alarm-youtube/src/youtube/store/failure.rs`)는 caller 취소와 분리된 하나의 5초 예산을 사용합니다. 기존 transaction 재시도와 primary read-back도 같은 deadline 안에서 수행하며 provider 호출은 원래 취소 가능한 context를 유지합니다. request generation 전이(`advance_request_generation`, `crates/alarm-youtube/src/youtube/store/send_request.rs`)는 5초 deadline 안에서 transaction을 한 번만 시도하고 재시도와 read-back을 하지 않습니다. 기록되지 않은 행은 `SENDING`으로 남아 다른 행처럼 stale quarantine으로 격리됩니다. commit 응답만 잃었다면 행은 이미 `PENDING` 재시도로 예약되어 평소대로 처리됩니다. 결과 불명을 미발송으로 바꾸거나 새 발송·재발급 예산을 만들지 않습니다. fallback singleton의 request 준비·고정 실패는 기존 SENDING 보류와 stale quarantine 경로를 유지합니다.

두 발송 경로는 최초 외부 발송 전에 최종 본문·경로·요청 ID 관계를 저장하고 재시도에서 재사용합니다. alarm과 YouTube의 묶음은 membership도 고정합니다. `CLIENT_REQUEST_ID_FAILED`의 확정 pre-handoff 실패와 alarm dispatch·YouTube handoff reconciler가 확인한 `failed`만 SDK의 결정적 r1/r2 generation을 허용하며, 기존 attempt·시간 상한을 유지합니다. unknown·payload mismatch·already exists·code 없는 409·transport 오류에는 새 ID를 발급하지 않습니다.

새 Markdown lane은 `Sender::send`(`crates/store/src/iris/sender.rs`)의 `send_rich_text`와 저장 route `richtext`를 사용하며 기존 `BOT_MARKDOWN_REPLIES`·오픈채팅 판정을 유지합니다. 두 발송 경로는 템플릿의 `plain`·`richtext` 변형을 모두 렌더하고 `Sender::prepare`(`crates/store/src/iris/sender.rs`)가 방 유형으로 하나를 골라 고정합니다(richtext 경로는 `richtext` 변형, text 경로는 `plain` 변형의 `kakaoformat::render`). 저장된 고정 요청은 `text`·`richtext` route만 발송합니다. `markdown` route는 퇴역했으며(#763), 남은 `markdown` 고정 요청은 Iris를 호출하지 않고 지원하지 않는 route로 거절됩니다. 아래 서식 admission·handoff 규칙은 RichText에 적용됩니다. 저장 경로 제약은 epoch-3 baseline에 포함되어 있으며, 새 RichText 요청 저장 후 구형 writer 롤백은 하지 않습니다.

텍스트 lane은 `iris_client`의 `send_message`, RichText lane은 `send_rich_text`(`Sender::send`, `crates/store/src/iris/sender.rs`)로 202를 받습니다. 두 lane 모두 `admitted_request_id`가 `success`·`delivery=queued`·비어 있지 않은 requestId를 모두 요구합니다. 같은 `Sender`를 쓰는 alarm dispatch·youtube 발송 모두에 적용되어, 이 조건을 채우지 못한 202는 성공이 아니라 결과 불명입니다(alarm dispatch 격리, youtube 결과 불명 실패). 두 lane 모두 202가 admission을 증명하면 `/reply-status`를 조회하지 않고 requestId를 바로 돌려주므로, sender 성공은 durable admission만 뜻합니다. admission을 증명하지 못한 202는 `SendError::NotQueued`·`SendError::NoRequestId`(`Outcome::OutcomeUnknown`)입니다. handoff 확인은 아래 두 reconciler(alarm dispatch·youtube)만 각자의 원장에서 하며, 각 executor `attempt_timeout`은 handoff 확인이 아니라 발송 호출에 걸립니다. 발송 호출은 Iris 방에서는 admission이고 `kakao:` 방에서는 공식 봇 발송입니다. 공식 봇 발송이 이 시한을 넘기면 다시 보내지 않고 격리합니다([카카오톡 공식 봇 방](#카카오톡-공식-봇-방)). handoff 확인 지평은 원장별 worker settings `handoff_horizon_ms`(`alarm_dispatch`·`youtube_delivery`)입니다.

Alarm dispatch는 텍스트·Markdown 모두 202의 Iris requestId를 `mark_sent`(`crates/alarm-core/src/ledger/request.rs`)와 같은 문장에서 send unit에 저장하고, `alarm-dispatch-handoff-reconciler`가 admission 뒤 min(5s, `handoff_horizon_ms`)에 첫 확인을 하고 이어 15s·60s·5분 간격으로 지평(`alarm_dispatch` `handoff_horizon_ms`)까지 `/reply-status`를 확인합니다. 첫 확인도 지평에서 잘리므로 5s보다 짧은 지평을 넘기지 않습니다. 조회는 트랜잭션 밖에서 병렬로 하고, 정산은 soft claim 토큰·요청 ID·멤버 전원 `sent`를 다시 확인하는 단일 문장을 일반 연결 획득으로 동시 2건까지만 실행합니다. 조회 5s와 정산 5s 예산의 합이 soft claim 15s보다 짧아 같은 단위의 확인이 겹치지 않습니다. 정산 예산을 넘긴 정산은 포기하고 다음 확인이 다시 판정하므로 경고로 남깁니다. 완료는 확인 종료, `failed`는 재발급 또는 DLQ, 결과 불명·404·지평 미확인은 격리입니다. DLQ commit 뒤 claim 키 해제는 정산 예산과 별도인 5s 예산을 씁니다. 토큰·요청은 맞지만 멤버가 더 이상 모두 `sent`가 아니면(멤버가 모두 지워진 단위 포함) 전이 없이 확인을 닫고 `check closed without transition` 오류 로그를 남깁니다.

YouTube delivery는 고정 요청(`youtube_notification_send_request`)에 같은 확인을 둡니다(migration 336·339). `complete_sent`(`crates/alarm-youtube/src/youtube/store/complete.rs`)는 고정 요청을 멤버 delivery보다 먼저 잠그고, SENT 전이·tracking·SENT 원장과 같은 트랜잭션에서 202의 Iris requestId와 첫 확인 시각(SENT 전이의 DB 시각 + min(5s, `youtube_delivery` `handoff_horizon_ms`))을 기록합니다. 요청 세대·고정 멤버가 이번 발송과 다르거나 requestId가 비면 전이하지 않고 SENDING으로 남겨 stale sweep에 맡깁니다. `youtube_delivery` executor가 켜져 있을 때만 등록되는 `youtube-delivery-handoff-reconciler`가 같은 soft claim(15s)·트랜잭션 밖 조회(5s)·정산 예산(5s, 슬롯 대기 포함, 일반 연결 획득)·batch 32·정산 동시 2건·간격으로 지평까지 확인합니다. 정산은 고정 요청 → 영향 부모 outbox(id 순서) → 논리 그룹 delivery → 원장 순서로 잠근 한 트랜잭션입니다. 부모 id는 그룹 잠금과 같은 후보 조건으로 미리 읽어 잠그므로 보존 정리·fanout과 같은 부모 → 자식 순서이며, 그 사이 같은 논리 키의 follower·outbox가 들어와 부모 집합이 늘었으면 새 부모를 더 잠그지 않고 아무것도 바꾸지 않은 fence 미스로 끝냅니다. 이 미스는 확인을 닫지 않으므로 soft claim 뒤 다음 확인이 늘어난 집합으로 정산합니다. `failed` 재발급·소진·결과 불명 격리는 고정 멤버 밖 중복 물리행까지 논리 그룹의 SENT 행을 함께 PENDING·FAILED·QUARANTINED로 옮기고, 그 owner를 출처로 한 SENT 원장만 지우며(격리는 같은 출처의 QUARANTINED 원장으로 교체), 재발급은 요청 세대를 올려 같은 고정 본문을 `:r1`/`:r2`로 다시 보냅니다. 바뀐 delivery의 부모 outbox 집계도 아래 부모 집계와 같은 문장으로 그 트랜잭션 끝에서 다시 계산하므로, 집계가 실패하면 delivery·원장·요청 갱신이 함께 되돌아가고 claim 토큰이 남아 soft claim 뒤 다음 확인이 다시 정산합니다. 정산 뒤 별도 집계나 보정 scan은 없습니다. 집계는 outbox `sent_at`을 지우지 않으므로 SENT였던 부모는 FAILED·PENDING이 되어도 처음 SENT 시각을 유지합니다. post 단위 tracking·알람 발송 표시는 되돌리지 않습니다.

묶음 고정 요청의 멤버 하나가 신선도 기한을 넘기거나 PENDING·SENDING을 벗어나거나 지워져 그 요청을 그대로 다시 보낼 수 없게 되면, 집계 동기화 주기(`aggregate_sync_interval_ms`)가 아직 신선하고 잠기지 않은 나머지 PENDING 멤버를 그 요청에서 떼어 냅니다. 떼어 낸 멤버는 다음 선점에서 새 요청(새 client request ID)으로 다시 묶여 나갑니다. 요청을 유지한 채 PENDING으로 돌아오는 경로는 Iris가 받아들이지 않았음이 확정된 재시도(확정 실패 응답, client request ID 재발급, 전송 전 lease 부족)뿐이므로 새 요청으로 보내도 중복 전송이 생기지 않습니다. 멤버가 아직 재시도 시각 전이거나 잠겨 있을 뿐인 묶음은 그대로 두어 같은 요청으로 함께 보냅니다.

YouTube 정산에서 잠긴 delivery만으로 멤버 유실·상태/버전 불일치·중복 owner·행 한도 초과·진행 중 또는 격리된 형제가 확인되면, 원장을 잠그지 않고 handoff 확인만 닫습니다. 이 경우 delivery·원장은 바꾸지 않습니다. 행 조건이 모두 맞을 때만 원장을 잠가 SENT 상태와 owner 출처를 검증합니다.

Alarm dispatch의 모든 소유자 전이(Load/Pin/Begin, mark_sent, 실패 정산, 같은 attempt 재대기, 반환, DLQ·격리, 세대 재발급)는 행 tuple `(status, locked_by, attempt_count)`를 claim과 맞추는 한 SQL 문장입니다. 문장은 대상 행을 ID 순으로 잠근 뒤 단일 `clock_timestamp()`를 채취해 lease 판정과 `next_attempt_at`·`sending_started_at`·`updated_at`을 모두 그 시각으로 기록합니다. 재시도 지연은 worker가 시각이 아니라 `retry_after_ms`로 넘기므로 같은 unit 멤버는 같은 `next_attempt_at`을 받습니다. lease와 stale 격리 기준은 밀리초로 넘기며 1ms 미만은 설정 오류입니다. stale 격리 기준(`quarantine_threshold_ms`)은 `lease_ms` 이상이어야 하며, 프로필 검증이 기동 시 더 작은 값을 거부하고 dispatch consumer도 생략·0·음수를 포함해 lease보다 작은 기준을 lease에서 계산한 값으로 바꾸지 않고 생성 오류로 거부합니다. 어긋난 행은 대상별 원인(`missing`·`status_changed`·`owner_changed`·`version_changed`·`lease_expired`·`member_terminal`·`membership_changed`·`request_changed`·`peer_missed`)을 담은 `Miss`(`crates/alarm-core/src/ledger/fence.rs`)로 돌아옵니다. Begin과 재발급은 unit 전원이 통과할 때만 바뀌는 단일 문장입니다. 발송 전 미스는 외부 호출을 하지 않고, 소유권이 남은 `member_terminal`만 격리하며 `membership_changed`는 claim을 반환합니다. lease 만료·소유자·attempt 변경은 행을 건드리지 않고 만료 회수와 현재 소유자에게 맡깁니다. 외부 호출 뒤의 mark_sent 미스는 행을 되돌리지 않고 오류로 남기며, 재발급 세대를 모두 쓰면 격리합니다.

YouTube의 freshness를 지난 known-unsent PENDING은 bounded sweep에서 ledger·logical owner·row version을 확인한 뒤 명시적 만료 사유로 FAILED 종료합니다. SENT/QUARANTINED 및 진행 중인 SENDING 증거를 우선하며, 만료로 unknown을 재발송 가능 상태로 바꾸지 않습니다. 부모 aggregate·terminal retention을 거쳐 정리하고 만료 행은 revive하지 않습니다.

YouTube 부모 집계는 READ COMMITTED transaction에서 부모를 ID 오름차순 `FOR NO KEY UPDATE`로 잠근 뒤 **다음 statement**의 snapshot으로 자식을 집계합니다. Project·ProjectPending이 같은 순서를 쓰며, revive/발송 완료 transaction은 commit 뒤 별도로 Project합니다. handoff 실패 정산만 같은 잠금 문장을 자식 잠금 전에, 같은 집계 문장을 전이 뒤 자기 트랜잭션 끝에서 실행해(부모 재잠금 없음) 자식 전이와 함께 commit하거나 되돌립니다. 집계는 자식 행을 잠그지 않습니다. 상태 우선순위·`sent_at`/`terminal_at`·no-op UPDATE 억제·SENT ledger와 immutable request는 유지하며, 집계 snapshot 이후 확정된 자식은 그 변경의 후속 Project가 반영합니다.

### 카카오톡 공식 봇 방

`kakao:`로 시작하는 방은 `Sender::send`(`crates/store/src/iris/sender.rs`)가 Iris 대신 공식 봇 `send_message`(`hololive/hololive-shared/src/kakaobot.rs`)로 보냅니다. 기념일·X Spaces·이벤트 등급 알림의 서식은 `text` 변형이고, 본문은 말풍선 1000자 단위로 최대 3개까지 나뉘며 넘치면 `(이하 생략)`을 붙입니다. 전체보기 패딩이 있으면 머리 줄을 500자로 채워 접습니다. dedupe·묶음·세대·격리 규칙은 Iris 방과 같은 원장을 씁니다.

방송 알림은 카드로 보냅니다(`crates/alarm-dispatch/src/render/card.rs`). 한 건은 `basicCard`로, 제목 `🔴 <멤버> 방송 시작`·`⏰ <멤버> 방송 5분 전`, 설명 `방송 제목`·`콜라보:`·일정 변경 문구, 썸네일(`hqdefault`)과 `방송 보기` 버튼이 모두 방송 링크를 엽니다. 묶음은 `listCard` 한 장에 헤더 `⏰ 방송 5분 전 · N개`, 항목마다 멤버 이름·`콜라보 · 방송 제목`(`【…】` 제거, 헤더와 다른 시각이면 앞에 `방송 10분 전`)·썸네일(`mqdefault`)·방송 링크를 붙입니다. 5개를 넘으면(묶음은 최대 10개) 다섯 개만 보이고 헤더 개수가 `5+2개`처럼 바뀌며 `더보기` 버튼이 `https://short.holoshi.com/streams?v=<영상>&…`(전체 영상, `hololive/hololive-shared/src/streampage.rs`)를 엽니다. 카드 본문은 원장에 `request_route = 'kakaocard'`(migration 021)로 고정해 재시도에도 같은 카드를 보냅니다. YouTube 영상 ID가 없는 방송이 섞였거나, 5개를 넘는데 `ALARM_SHORT_LINK_BASE_URL`이 꺼져 있으면 텍스트로 보냅니다.

공식 API는 결과를 바로 돌려주므로 handoff 확인은 Iris를 조회하지 않습니다. 성공은 `kakao-official:delivered:<client request id>`, 봇이 방에 없음(`-880`)은 `kakao-official:absent:<client request id>`를 handoff request ID로 저장하고, 첫 확인에서 각각 완료와 `room_not_joined`(`kakao_room_delivery_pauses`에 방을 멈춤)로 닫습니다. 멈춘 방은 그 방에서 봇을 멘션한 메시지가 들어오면 bot plane이 풉니다.

보내지 않았음이 확실한 실패(연결 실패, `-1`, `-10` 일일 한도)는 Iris의 미수락 재시도와 같이 다시 보냅니다. 응답을 해석할 수 없거나 `attempt_timeout` 안에 응답이 오지 않으면 결과 불명입니다. 공식 API에 멱등 키가 없으므로 다시 보내지 않고 격리합니다. 그 밖의 거절(`-401`·`-873` 인증, `-879` 방 알림 꺼짐, `-878` 말풍선 오류 등)은 확정 실패로 닫습니다. `-879`는 방을 멈추지 않으므로 알림마다 한 번씩 실패합니다.

YouTube 발송 복구에서는 `kakao:` 방의 확정 실패 사유인 `provider_auth`와 `provider_permanent`를 자동 재발송 대상에서 제외합니다. 일부만 전달된 응답도 여기에 포함합니다. 같은 논리 알림의 다른 행을 통해서도 되살리지 않습니다. 이 판정은 Iris 방의 기존 복구 규칙과 별개입니다. 기존 격리 행과 공급자 응답 증거는 유지합니다.

복구 후보를 한도까지 읽으면 다음 주기에 마지막 후보의 `(created_at, id)` 뒤부터 이어서 검사합니다. 앞쪽 후보가 모두 보류돼도 다른 방의 검사를 계속할 수 있습니다. 뒤에 후보가 없으면 같은 트랜잭션에서 처음부터 한 번 더 조회합니다. 한도보다 적게 읽은 경우 다음 주기는 처음부터 시작합니다. 조회 위치는 트랜잭션의 성공이 확인된 경우에만 갱신하며 워커가 재시작되면 초기화됩니다.

### 운영 전환 제한

새 migration과 코드의 로컬 검증은 운영 적용 승인이 아닙니다. 실제 적용 전에는 기존 미고정 request 행의 상태·과거 전송 증거를 inventory로 확인해야 합니다. 과거 본문을 입증할 수 없는 in-flight/retry 행은 현재 템플릿으로 복원하지 않으며, 자동 재전송·일괄 초기화하지 않습니다. 이 inventory, 공유 DB migration/backfill, 배포·재시작은 별도 승인 범위입니다.

request snapshot/generation을 보존하지 못하는 구버전 바이너리로 단순 rollback하지 않습니다. 전환 문제가 생기면 egress를 멈추고 저장된 request·membership·generation·unknown 증거를 보존한 뒤 호환 코드 또는 forward fix로 복구합니다. 구독 조회·수집은 각 기존 소유 경계를 유지합니다.

## Observability

- Logs: `sudo journalctl -u hololive-alarm-worker.service -f`
- Health: `https://127.0.0.1:30007/health`
- Ready: `https://127.0.0.1:30007/ready`; authenticated `/diagnostics/workers` reports profile match, executors, and real queue snapshots.
- Queue: `alarm_dispatch_deliveries`; dispatch wakeup is in-process and is not backlog authority. `youtube_delivery` executor는 `youtube:delivery:wakeup`을 `BRPOP`으로 기다리고 Valkey 오류 때 `poll_interval_ms`로 조회합니다. 대기 결과는 `hololive_delivery_wakeup_waits_total{channel,result}`입니다. `alarm_dispatch` executor는 `crates/alarm-dispatch/src/runner/idle.rs`에서 publisher의 프로세스 내 신호를 기다리되 대기 상한이 `idle_backoff_max_ms`이고, wakeup을 끄면 `poll_interval_ms`로 조회합니다. 대기 결과는 `alarm_dispatch_runner_wakeup_*_total`과 `alarm_dispatch_runner_idle_wait_seconds{wait_mode}`입니다.
- Metrics: alarm-dispatch backlog/retention metrics (the v3 handoff metrics were removed with the handoff)
- YouTube 공통 attempt counter는 실제 provider operation을 집계하며 grouped 호출 1회와 방별 delivery 결과를 구분합니다. 준비·claim·이미 충족된 행은 provider success로 세지 않습니다. provider 성공과 DB finalization 실패도 별도로 유지합니다.
- alarm dispatch·YouTube 발송기의 attempt outcome(`/diagnostics/workers`의 attempt 집계와 `iris_stack_worker_attempts_total{outcome}`)은 `workercontract::AttemptOutcome`(`crates/alarm-dispatch/src/runner/cause.rs`의 `Cause::attempt`, `crates/alarm-youtube/src/youtube/engine/dispatch/task/attempt.rs`) 하나가 정합니다. Iris의 명시적 결과 불명 증거(409 `CLIENT_REQUEST_ID_OUTCOME_UNKNOWN`, admission을 증명하지 못한 202)는 함께 결합된 deadline·취소보다 우선해 `outcome_unknown`입니다. 그 밖에는 deadline이 `timeout`, 취소가 `canceled`, 응답 소실 가능 transport 오류가 `outcome_unknown`, 확정 실패가 `failed`입니다. YouTube는 발송 예산(`send_timeout`) 초과도 `timeout`으로 세고, Iris client 오류 분류(`is_permanent`·`is_auth_failed`·`is_rate_limited`·`is_transport`·`is_not_sent`, `crates/alarm-youtube/src/youtube/engine/dispatch/task/attempt.rs`의 `classified_failure`)에 해당하지 않는 오류(5xx 포함)를 lifecycle과 같이 `outcome_unknown`으로 셉니다. alarm dispatch는 이런 미분류 오류를 `failed`로 셉니다. provider 호출 중 panic은 `panic`입니다.
- Alarm retention의 기존 7개 status label은 advisory lock 안의 삭제 transaction이 commit된 뒤 계상합니다. rollback·lock 미획득·commit 응답 불명은 계상하지 않으며, commit 직후 process 종료까지 보장하는 감사 원장은 아닙니다. `alarm_dispatch_pg_mark_sending_failed_total`은 발송 진입(Begin) 실패당 한 번 증가하고 빈 입력·성공에는 증가하지 않습니다. `alarm_dispatch_pg_transition_partial_total{action,reason}`은 소유자 전이 미스마다 원인별로 한 번 증가합니다.
- YouTube ready snapshot은 부모 created_at freshness·due·lock 조건을 실제 claim과 맞춥니다. `hololive_youtube_delivery_expired_pending_bounded`는 만료 대기 PENDING 수를 기존 batch size까지만 보여 주므로 전체 backlog 총수가 아닙니다.

## Related documents

- Project Map: `../PROJECT_MAP.md`
- Contract Map: `../CONTRACT_MAP.md`
- Runbook: `../runbooks/alarm-worker.md`
- YouTube egress lifecycle ownership decision (planned): `../architecture/youtube-egress-lifecycle-transition-ownership-20260831.md`
- YouTube egress lifecycle normative contract (planned): `../architecture/youtube-egress-lifecycle-contract-20260831.md`
- YouTube egress logical delivery ledger and backfill gate: `../architecture/youtube-egress-logical-delivery-ledger-20260831.md`
- YouTube egress DB commit adjudication: `../architecture/youtube-egress-lifecycle-commit-adjudication-20260831.md`
- YouTube egress direct-versus-library review: `../architecture/youtube-egress-lifecycle-library-review-20260831.md`
