# Runbook: alarm-worker

## Role

`hololive-alarm-worker`는 alarm checker/scheduler, dispatch queue publishing, dispatch queue consumption, YouTube outbox egress를 담당합니다.
proactive notification egress의 배타성은 별도 lease가 아니라 PostgreSQL row-claim(`FOR UPDATE SKIP LOCKED`) 조율과 중앙 Quadlet 단일 인스턴스 배치(`ContainerName=hololive-alarm-worker`, 고정 host port `127.0.0.1:30007`)가 함께 보장합니다.

## Normal status

기동과 정기 점검은 `./bin/healthcheck --container https://127.0.0.1:30007/health`를 실행합니다. 워커 준비 상태와 프로필은 따로 확인합니다. PID 1의 서비스가 매번 CA 파일을 읽고 새 HTTP/3 연결로 확인합니다. 독립 진단 시에는 `--container`를 생략합니다. 이전 이미지로 복구할 때는 해당 버전의 Quadlet도 함께 복원합니다.

| Check | Expected |
|---|---|
| Health | `https://127.0.0.1:30007/health` returns success over H3 |
| Ready | `https://127.0.0.1:30007/ready` returns `status=ready`; authenticated `http://127.0.0.1:30097/diagnostics/workers` reports the exact two-worker registry (`alarm_dispatch`, `youtube_delivery`) |
| Logs | scheduler/checker loops run without repeated DB/cache errors |
| Queue | publishes to and consumes due rows from `alarm_dispatch_deliveries`; Valkey wakeup tokens are only a polling optimization |
| Egress instance | exactly one `hololive-alarm-worker` container is running; `NOTIFICATION_EGRESS_ROLE=owner` and `NOTIFICATION_SCHEDULER_ROLE=worker` |

## Dependencies

| Dependency | Required | Failure impact |
|---|---|---|
| PostgreSQL | yes | alarm state lookup fails |
| Valkey | yes | dispatch queue/cache/PubSub fail |
| Iris | yes | proactive notification egress |

## Key environment variables

| Env | Purpose | Required |
|---|---|---|
| `SERVER_PORT` | HTTP health port | yes |
| `NOTIFICATION_SCHEDULER_ROLE` | scheduler enablement | yes |
| `STACK_WORKER_PROFILE_FILE` | strict `hololive/alarm-worker` profile containing `alarm_dispatch`, `youtube_delivery`. `alarm_dispatch.quarantine_threshold_ms`가 `lease_ms`보다 작으면 기동에 실패하므로 배포 전에 운영 프로필 값을 확인합니다 | yes |
| `BOT_MARKDOWN_REPLIES` | 확인된 오픈채팅의 카카오 네이티브 Markdown 전송 여부; 기본값 `false`. 명령 응답과 알림에 공통 적용 | no |
| `BOT_SEE_MORE_FOLD` | worker 렌더에는 쓰지 않음. 공통 설정 로딩이 bool로 검증하므로 잘못된 값이면 worker도 기동 실패; 기본 `true` | no |
| `ALARM_SHORT_LINK_BASE_URL` | grouped message path의 YouTube short-link origin | no |
| `CACHE_*` | Valkey connection | yes |
| `HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED`, `_LIMIT`, `_WINDOW_MS`, `_KEY_PREFIX`, `_BUCKET_BASE` | hololive-api와 함께 쓰는 Holodex 요청 한도; 기본값은 켜짐, 1000ms에 10회. API와 값이 같아야 하며, 형식이 잘못됐거나 켜진 상태에서 한도나 창이 양수가 아니면 기동에 실패합니다. 지원하지 않는 `HOLODEX_MAX_CONNS_PER_HOST`에 값이 있어도 기동에 실패합니다 | no |
| `POSTGRES_USER=hololive_alarm_worker` | API와 분리된 worker DB identity; 다른 role이면 기동 거부 | yes |
| `POSTGRES_PASSWORD` | prestart가 `HOLOLIVE_ALARM_WORKER_PASSWORD`에서 만든 worker 전용 비밀번호 | yes |

`ALARM_DISPATCH_MAX_DELIVERIES_PER_BATCH`(1–1000, 기본 1000), `CELEBRATION_CHECK_HOUR_KST`(0–23, 기본 0), `CELEBRATION_RUN_INTERVAL_MS`(양의 밀리초)는 키가 없으면 기본값을 씁니다. 키가 있는데 비어 있거나 공백뿐이면, 또는 정수가 아니거나 범위를 벗어나면 기본값으로 바꾸지 않고 기동에 실패합니다. `ALARM_DISPATCH_RETENTION_*` 키와 같은 규칙입니다. 다만 `ALARM_DISPATCH_RETENTION_LIMIT`은 10000을 넘어도 기동에 실패하지 않고 10000으로 줄여 씁니다. 배포 전에 alarm-worker env에 `KEY=` 형태의 빈 값이 없는지 확인합니다. celebration 키는 runner가 켜졌을 때만 읽습니다.

worker 권한은 migration 029가 worker 코드가 쓰는 표·sequence에만 줍니다. `hololive_alarm_worker`에는 미래 객체 기본 권한이 없으므로,
worker가 새 표를 쓰게 되면 그 migration에서 필요한 동사만 GRANT합니다. `alarm-worker.env`에는 API 또는 admin DB 비밀번호를 복사하지 않습니다.

worker 계정 분리는 [collector DB 계정 분리 컷오버](collector.md#collector-db-계정-분리-컷오버)와 한 번에 반영합니다.
stack-secrets master에 `HOLOLIVE_ALARM_WORKER_PASSWORD`를 새로 두고, worker가 지금까지 함께 쓰던 `HOLOLIVE_DB_PASSWORD`도 새 값으로 바꿉니다.
db-migrate가 역할을 맞추는 순간 API 비밀번호가 바뀌므로, 기존 API·worker 연결은 유지되지만 새 연결은 각 서비스를 재시작해야 열립니다.
그래서 db-migrate를 포함한 `hololive-api` 재배포 직후 alarm-worker를 재배포합니다. 그 사이 이전 worker는 새 연결을 열지 못합니다.
`hololive_runtime`의 표 권한은 바꾸지 않으므로, worker를 되돌릴 때는 이전 revision의 unit·prestart·image 쌍으로 되돌리면
회전된 `HOLOLIVE_DB_PASSWORD`로 `hololive_runtime`에 접속합니다. migration 029는 되돌리지 않습니다.

## Notification egress

알람 워커는 확인된 오픈채팅에서 `BOT_MARKDOWN_REPLIES=true`이면 새 본문을 `Route::RichText`(`crates/store/src/iris/sender.rs`)로 전송합니다. 운영 RichText 활성화 시 API의 `bot.env`와 워커의 `alarm-worker.env` 양쪽에 이 값을 명시해야 합니다. 미설정 기본값은 `false`이므로 지원 이미지 배포나 health 성공만으로 활성화를 판정하지 않습니다. 일반채팅·미확인 방·명시적 비활성은 기존 `kakaoformat::render` 텍스트 경로를 유지합니다. 알람 워커는 Karing template을 보내지 않습니다.

| Room / notification | Egress |
|---|---|
| 일반채팅의 broadcast/video/Shorts/community | `plain` 템플릿 변형을 `kakaoformat.Render` 일반 텍스트로 |
| 오픈채팅 + `BOT_MARKDOWN_REPLIES=true` | `richtext` 템플릿 변형을 `Route::RichText`로 전달하고 Iris가 본문·네이티브 서식으로 변환 |
| 오픈채팅 + `BOT_MARKDOWN_REPLIES=false` | `plain` 변형, 일반 텍스트 |
| 방 유형 미확인 | `plain` 변형, 일반 텍스트 |
| celebration, YouTube milestone | 위 방 유형 규칙 적용 |

워커는 두 변형을 모두 렌더하고 발송 요청을 고정할 때(`crates/alarm-core/src/ledger/request.rs`의 `pin_request`) 방 유형을 한 번 판정해 하나를 고릅니다. 고정한 요청의 본문·route는 재시도와 재시작에서 그대로 재사용합니다.

일반 텍스트는 `kakaoformat::render`를 거칩니다. 방 resolver는 오픈채팅 여부만 제공합니다. 텍스트·RichText sender는 Iris `202` admission만 확인하고(증명하지 못하면 `SendError::NotQueued`·`SendError::NoRequestId`(`Outcome::OutcomeUnknown`)) `/reply-status`를 기다리지 않으므로, sender 성공은 durable admission만 뜻합니다. handoff 확인은 alarm dispatch·youtube handoff reconciler만 합니다. 저장된 `text`·`richtext` 고정 요청은 저장한 형식 그대로 재생합니다. `markdown` route는 퇴역했으며(#763), 남은 `markdown` 고정 요청은 Iris를 호출하지 않고 지원하지 않는 route로 거절됩니다.

방송·선행공개·영상·쇼츠·커뮤니티·축하·X 스페이스 알림은 단일·묶음·길이와 무관하게 자동 전체보기 패딩을 넣지 않습니다. `BOT_SEE_MORE_FOLD`는 API의 조회·보고서 렌더 정책에만 쓰이지만, worker도 공통 설정 로딩에서 값 형식을 검증합니다. worker는 사용자 template/채널 override에 직접 들어 있는 패딩과 저장된 예약 본문, 재전송 요청의 본문·route·ID를 보존합니다. 로컬 검증은 실제 DB template→fake Iris 최종 payload의 항목·URL·직접 패딩 보존을 확인합니다. 운영 메시지 발송은 승인된 테스트 방에서 별도로 수행합니다.

기본 본문은 방 유형별 `plain`·`richtext` 두 변형이며 epoch-4 baseline(`001_schema_epoch4_baseline.sql`)에 들어 있습니다. 표준 전역 기본값은 `plain`에 평문 본문, `richtext`에 RichText 본문을 둡니다. 사용자 지정 기본값과 채널 override는 두 변형에 같은 본문을 두어 표시를 유지하고, 이미 저장된 요청은 변경하지 않습니다. 렌더러가 변형을 골라 조회하므로 API·워커는 같은 창에서 교체합니다. API만 먼저 바뀌면 구 워커가 `rich_text_message`를 무시해 오픈채팅 예약 알림이 `plain` 본문으로 나갑니다. 설정 마스터 변경·좁은 동기화는 `stack-platform-ops`, 이미지·프로필 쌍과 no-build 재생성은 `hololive-bot-ops` 절차를 사용합니다.

이전 Karing 전송의 `outcome_unknown`이나 `SENDING` 기록은 텍스트 전환을 이유로 재발송하지 않습니다. 기존 quarantine 및 stale sweeper 계약을 유지합니다. T18(2026-09-26)에서 v1·v3 원장의 Karing 비종단 행이 0건임을 확인했습니다.

`YOUTUBE_OUTBOX_KARING_ENABLED`와 `ALARM_DISPATCH_KARING_ENABLED`는 퇴역했습니다. 코드가 두 key를 읽지 않으므로 runtime file에 남아 있어도 무시되며, 남은 key는 운영 env 정리 때 지웁니다. `ALARM_SHORT_LINK_BASE_URL`은 기존 grouped message path를 위해 유지되며, `hololive-api`의 `127.0.0.1:30101` listener와 중앙·Seoul ingress도 계속 유지합니다.

`ALARM_SHORT_LINK_BASE_URL=https://short.holoshi.com`을 사용하면 두 개 이상의 message-path 방송 알림에서 YouTube URL만 `/l/<videoID>`로 바뀝니다. Provider-first로 listener, 중앙 ingress, Seoul public route와 `scripts/deploy/shortlink-smoke.sh`를 검증한 뒤 consumer를 재기동합니다.

운영 반영은 검증된 arm64 이미지의 no-build 배포와 replica 1/readiness, 실제 loaded profile 해시, 양쪽 컨테이너의 활성화 플래그까지 확인합니다. 승인된 테스트 방에서 새 RichText 본문·서식과 handoff 완료를 확인하고, 실제 Kakao 기록의 시험 메시지가 예상 본문과 일치하는지 대조합니다. 기존 저장 요청을 재발송하거나 다른 방을 시험 대상으로 사용하지 않습니다.

## Logs

```bash
sudo journalctl -u hololive-alarm-worker.service -f
```

## Readiness

```bash
sudo podman exec hololive-alarm-worker ./bin/healthcheck https://127.0.0.1:30007/ready
sudo podman exec hololive-alarm-worker ./bin/healthcheck --api-key-env API_SECRET_KEY https://127.0.0.1:30007/internal/ready
sudo podman exec hololive-alarm-worker ./bin/healthcheck --body-api-key-env API_SECRET_KEY http://127.0.0.1:30097/diagnostics/workers
```

`/ready` fails closed when PostgreSQL or Valkey is unavailable. In production, check the authenticated `/diagnostics/workers` response for both `alarm_dispatch` and `youtube_delivery`. Each executor must be enabled and its `runningWorkers` must match `configuredWorkers`. Check that `complete` and `profile.fileMatch` are true and each queue has a current snapshot.

## Metrics

- `alarm_dispatch_pg_quarantined_rows`: DB에 보존된 격리 알림 수. 신규 격리 발생 counter와 구분하며, closeout receipt로 검토를 마친 행도 retention 삭제 전까지 포함한다.
- `alarm_dispatch_pg_oldest_quarantined_age_seconds`: 보존된 격리 중 가장 오래된 격리 시점부터의 경과.
- `alarm_dispatch_pg_unreviewed_quarantined_rows`: 처분 검토가 필요한 격리 알림 수. [closeout receipt](alarm-dispatch-quarantine-closeout.md)의 같은 send unit·대상 ID 항목이 행의 현재 `updated_at`·상태·시도 횟수·격리/발송/취소 시각과 정확히 일치할 때만 뺀다. receipt가 있어도 재처리·재격리로 바뀐 행은 다시 센다.
- `alarm_dispatch_pg_oldest_unreviewed_quarantined_age_seconds`: 검토가 필요한 격리 중 가장 오래된 격리 시점부터의 경과.
- `alarm_dispatch_pg_backlog_snapshot_success`: 마지막 발송·격리 집계 조회의 성공 여부. receipt 조회 실패도 실패이며, 0이면 건수·경과의 이전 값을 현재 상태로 해석하지 않는다.
- `alarm_dispatch_pg_backlog_snapshot_last_success_timestamp_seconds`: 마지막으로 성공한 발송·격리 집계 조회의 Unix 시각. 실패하면 갱신하지 않으므로, 경과가 관측 주기보다 크게 벌어지면 건수·경과를 현재 상태로 해석하지 않는다.
- `alarm_dispatch_pg_transition_partial_total{action,reason}`: alarm dispatch 소유자 전이가 일부 또는 전체 대상에서 fence 미스로 끝난 횟수. `action`은 `begin_send_request`·`mark_sent`·`route_failures`·`route_sending_failures`·`requeue_pre_send`·`release_leased`·`move_to_dlq`·`quarantine`·`load_send_request`·`pin_send_request`·`reissue_send_request`, `reason`은 `sendfence` 원인이며 한 문장에서 원인마다 한 번 센다. `mark_sent`의 증가는 외부 발송 뒤 행이 이미 다른 상태라는 뜻이므로 격리 검토 대상이다.
- `hololive_db_pool_*{pool="alarm_worker"}`: DB pool의 획득 횟수·대기·빈 pool 대기와 상태별 연결 수, 최대 연결 수. 이름과 해석은 [hololive-api runbook](hololive-api.md#db-poolyoutube-plane-db-슬롯-지표)과 같다.
- `hololive_http_client_requests_total{client="holodex"}`, `hololive_http_client_request_duration_seconds{client="holodex"}`: Holodex HTTP 요청의 상태 코드별 수(응답 없음은 `code="error"`)와 응답 헤더까지의 지연. 해석은 [hololive-api runbook](hololive-api.md#외부-http-호출-지표)과 같다.

발송 backlog(`alarm_dispatch_pg_backlog_rows`, `alarm_dispatch_pg_oldest_*_age_seconds`)·격리 gauge와 두 snapshot 지표는 retention 주기(`ALARM_DISPATCH_RETENTION_INTERVAL_MS`)와 별개로 60초마다(조회 시한 10초) 갱신한다. 조회 실패는 runner를 멈추지 않고 `alarm_dispatch_pg_backlog_observation_failed_total`과 경고 로그로 남는다.

격리 현황은 Grafana Bot Drilldown에서 확인한다. 검토 대상 건수 경보는 전송 증거 검토를 위한 알림이며 자동 재발송·삭제 권한을 부여하지 않는다. closeout receipt는 보존 총량을 줄이지 않으며 기존 보존 기간과 처분 계약을 유지한다.

## Outbox 파이프라인 소유

v1 YouTube 알림(`youtube_delivery`, `youtube_notification_delivery`)은 v3 alarm-dispatch ledger로 넘기지 않는 정본 파이프라인이고 executor가 direct egress를 소유합니다. v3 handoff(`off`/`shadow`/`cutover`), 비교 전용 `shadowed` 상태, handoff metric은 삭제했습니다.

### YouTube 알람 상태 선점 열 삭제(migration 331)

migration 331은 `youtube_community_shorts_alarm_states`의 발송 전 선점 열 `authorized_at`, 그 부분 색인
`idx_ycsas_authorized_at`, `delivery_status`의 `ENQUEUED` 어휘를 지우고, 남은 `ENQUEUED` 행을 `alarm_sent_at`에
따라 `DETECTED`·`SENT`로 맞춥니다. 이 표를 쓰는 binary는 `hololive-api`(canonicalwrite upsert)와
`hololive-alarm-worker`(발송 성공 전이의 발송 표시)입니다. 열이 사라지면 이 열을 참조하는 binary의 문장이 실패합니다.

| binary | `authorized_at` 참조 | 331 뒤 |
|---|---|---|
| v12.0.0 이전(post 단위 claim 제거 이전) API·worker | upsert 열 목록, claim 획득·해제, 발송 표시 | upsert·발송이 실패 |
| v12.0.0 이후 API·worker([CHANGELOG](https://github.com/park285/hololive-bot/blob/v12.0.0/CHANGELOG.md)의 "post 단위 claim 제거"와 "migration 331") | 없음 | 정상 |

v12.0.0은 claim 제거와 331을 같은 릴리스에 담았습니다. `db-migrate`는 앱 교체보다 먼저 돌기 때문에 331은 아래 적용 조건을
만족할 때만 적용합니다.

- 적용 조건: claim 제거 릴리스가 `hololive-api`와 `hololive-alarm-worker` 모두에 운영 반영되고, 그 이전 image로
  도는 컨테이너가 0개일 때만 별도 승인을 받아 적용합니다.
- 순서: [릴리즈 runbook](release.md#3-런타임-호스트-quadlet-기동)의 일반 순서를 따릅니다. (1) 331을 포함한
  manifest로 `hololive-db-migrate.service` one-shot을 실행하고 종료 코드 0을 확인합니다. (2) 331을 포함한 릴리스의 worker와
  API unit을 `systemctl restart`로 교체합니다. migrate가 실패하면 새 image를 올려 계속하지 않고, 원인을 확인한 뒤 migrate부터
  다시 실행합니다. migrate와 앱 교체 사이에 도는 claim 제거 릴리스의 API·worker는 이 열을 참조하지 않으므로 정상
  동작합니다.
- 331은 표를 3초 `lock_timeout`으로 잠그는 짧은 트랜잭션 뒤에 어휘 CHECK 검증을 별도 문장으로 실행합니다. 어느
  단계에서 실패해도 적용 기록이 남지 않으므로 같은 파일을 다시 적용할 수 있습니다. 트랜잭션이 롤백됐다면 재적용에서
  `ENQUEUED`를 정규화하고, 이미 commit됐다면 정규화할 행이 없어 행 값은 그대로인 채 CHECK를 다시 검증합니다.
- rollback: 331 적용 뒤에는 worker·API 모두 claim 제거 릴리스까지 되돌릴 수 있습니다. 그보다 이전이 필요하면
  fix-forward합니다.

## Alarm dispatch PG ledger

PG dispatch outbox(`alarm_dispatch_events`·`alarm_dispatch_deliveries`)가 유일한 발행·소비 경로입니다. 선택할 mode는 없고
`ALARM_DISPATCH_PUBLISH_MODE`·`ALARM_DISPATCH_CONSUMER_MODE`·`ALARM_DISPATCH_SHADOW_FATAL`·`ALARM_DISPATCH_WAKEUP_ENABLED`는
어느 코드도 읽지 않습니다. 이 값을 넣어도 효과가 없으므로 운영 env에서 지웁니다.

- 발행: publisher가 `pending` delivery 행을 쓰고 같은 프로세스의 dispatch runner를 깨웁니다(Valkey 미사용). wakeup 여부는
  worker profile의 `alarm_dispatch.wakeup_enabled`가 소유합니다. 한 번에 outbox에 넣는 delivery 수는
  `ALARM_DISPATCH_MAX_DELIVERIES_PER_BATCH`(1–1000, 미설정 1000)이고 `crates/alarm-core/src/config.rs`의 `RuntimeConfig`(`max_deliveries_per_batch`)가
  기동 때 검증합니다. outbox가 없거나 한도가 1–1000 밖이면 기동에 실패합니다. 1000은 원장 발행 한 트랜잭션의 delivery 수입니다.
- 소비: runner는 lease로 due 행을 claim하고, idle일 때 wakeup을 기다리며 상한이 있는 polling으로 돌아갑니다. lease·격리
  임계·batch·recovery·retention 주기는 worker profile `alarm_dispatch`가 소유합니다(`quarantine_threshold_ms ≥ lease_ms`).
- 발송 전 실패(렌더·요청 준비·send unit 불변식 위반)는 `route_failures`(`crates/alarm-core/src/ledger/transition.rs`)로 재시도 시도를 하나 쓰고 상한에서 DLQ로 갑니다.
- 발송 뒤 실패는 다음 순서로 분류합니다. 명시적 결과 불명은 재시도 없이 격리합니다. pre-handoff client_request_id 충돌은
  재발급 세대가 남아 있을 때만 다시 발급합니다. Iris 429·502·503 응답과 transport 모호 실패만 저장된 최종 요청을 같은
  send-unit `client_request_id`로 다시 보냅니다. 502·503은 Iris가 요청을 받지 않았다는 증거가 아니며, 같은 ID로 보내므로
  Iris가 중복을 막습니다([계약](../contracts/alarm.md#iris-richtext-admission)). 그 밖은 격리합니다.
  `mark_sent`(`crates/alarm-core/src/ledger/request.rs`) 실패는 외부 발송 뒤이므로 재시도하지 않습니다.

상태 점검(읽기 전용):

```sql
SELECT status, count(*)
FROM alarm_dispatch_deliveries
GROUP BY status
ORDER BY status;

SELECT COALESCE(EXTRACT(EPOCH FROM NOW() - MIN(next_attempt_at)), 0) AS oldest_pending_age_seconds
FROM alarm_dispatch_deliveries
WHERE status = 'pending'
  AND next_attempt_at <= NOW();

SELECT COALESCE(EXTRACT(EPOCH FROM NOW() - MIN(next_attempt_at)), 0) AS oldest_retry_age_seconds
FROM alarm_dispatch_deliveries
WHERE status = 'retry'
  AND next_attempt_at <= NOW();

SELECT COALESCE(EXTRACT(EPOCH FROM NOW() - MIN(sending_started_at)), 0) AS oldest_sending_age_seconds
FROM alarm_dispatch_deliveries
WHERE status = 'sending';
```

event payload는 `alarm_dispatch_events`에 한 번 저장되고 방별 상태는 `alarm_dispatch_deliveries`에 있습니다.

복구:

- 오래된 `leased` 행은 외부 발송 전이므로 다시 claim될 수 있습니다. 오래된 `sending` 행은 결과가 모호하므로 격리되며,
  격리 행은 [closeout 절차](alarm-dispatch-quarantine-closeout.md)로 검토하기 전에는 재처리하지 않습니다.
- 재처리는 [admin dispatch operations](admin-dispatch-operations.md)의 requeue를 사용합니다. 아래 수동 requeue SQL은 admin API를 쓸 수 없을 때만 씁니다.
  지정한 delivery의 send unit 전체를 `retry`로 등록하고, 멤버 중 하나라도 `dlq`·`quarantined`가 아니거나 `sent_at`·`cancelled_at`이 있으면
  아무것도 바꾸지 않습니다. 멤버마다 중복 위험을 확인했다는 감사 행을 남깁니다.
- 수동 requeue는 관리자 API와 달리 조회한 뒤 상태가 바뀌었는지 비교하지 않습니다. 실행 직전에 같은 send unit의 상태와
  `alarm_dispatch_admin_actions` 감사 행을 다시 읽고 한 번만 실행합니다. 결과를 확인하지 못하면 다시 실행하지 말고 상태와 감사
  행부터 조회합니다. 두 표에 쓸 수 있는 `hololive_runtime`을 사용합니다. `hololive_alarm_worker` 로그인은 감사 테이블에 쓸 권한이
  없으므로 사용하지 않습니다.
- 중앙 호스트에는 `psql`이 없으므로 `holo-postgres` 컨테이너의 `psql`에 SQL을 표준 입력으로 넘깁니다. 이 형태는 중복 위험을 다시
  묻지 않고 감사 행에 확인한 것으로 기록합니다. 같은 알림이 한 번 더 갈 수 있음을 먼저 확인하고 승인받은 뒤, 중앙 호스트의 배포 트리에서
  실행합니다.

```bash
cd /opt/hololive-bot/compose/current
sudo podman exec -i holo-postgres psql -U hololive_runtime -d hololive -XAtq -v ON_ERROR_STOP=1 \
  -v id='<delivery-id>' -v operator_id='<operator-id>' -v reason='<reason>' \
  < scripts/runtime/sql/alarm-dispatch/requeue.sql
```

  출력은 `retry`로 등록한 delivery 수입니다. `0`이면 delivery가 없거나 send unit이 위 조건을 만족하지 않아 거부된 것이며, 바뀐 행과
  감사 행이 없습니다. 이때도 종료 코드는 0이므로 출력값으로 판단합니다.

  `scripts/runtime/alarm-dispatch-outbox-requeue.sh`는 같은 SQL을 쓰지만 로컬 `psql`과 `DATABASE_URL` 접속이 필요합니다. 운영
  PostgreSQL의 [접속 규칙](../../../deploy/postgres/pg_hba.conf)은 `hololive_runtime`의 TCP 접속을 중앙 호스트와 그 컨테이너 대역에서만
  받으므로 다른 호스트에서도 운영 DB에 쓸 수 없습니다. 이 스크립트는 로컬 `psql`로 접속할 수 있는 개발·검증용 DB에서만 씁니다.

- retention은 `ALARM_DISPATCH_RETENTION_ENABLED=true`일 때 maintenance runner가 chunk·조회 시한·advisory lock으로
  수행합니다. 비상 수동 정리도 worker의 삭제 쿼리를 그대로 실행하므로 handoff 확인이 남은 `sent` 행은 건너뜁니다.
  status 하나씩 실행하고, 첫 번째 `DELETE n`의 n이 limit과 같을 때만 반복합니다.

```bash
DATABASE_URL=... ./scripts/runtime/alarm-dispatch-outbox-retention.sh sent 90 1000
DATABASE_URL=... ./scripts/runtime/alarm-dispatch-outbox-retention.sh dlq 180 500
DATABASE_URL=... ./scripts/runtime/alarm-dispatch-outbox-retention.sh quarantined 180 500
```

  이 스크립트도 로컬 `psql`과 `DATABASE_URL` 접속이 필요하므로 `psql`이 없는 중앙 호스트에서는 실행할 수 없습니다. 운영 DB의
  정리는 maintenance runner에 맡기고, 이 스크립트는 로컬 `psql`로 접속할 수 있는 개발·검증용 DB에서만 씁니다.

- 자동으로 `sending` 행을 재시도하지 않고, 중복 위험 확인 없이 `quarantined` 행을 재처리하지 않습니다.

## Common failure modes

### 1. Alarm queue stops growing despite due events

Symptoms:
- Expected alarms are not dispatched.
- YouTube outbox dispatcher has no new send errors.

Diagnosis:
```bash
sudo journalctl -u hololive-alarm-worker.service -n 300
sudo podman exec hololive-alarm-worker ./bin/healthcheck --body-api-key-env API_SECRET_KEY http://127.0.0.1:30097/diagnostics/workers
```

Mitigation:
- Check PostgreSQL, Valkey, scheduler role, and alarm state.
- Verify exactly one alarm-worker instance is running: `sudo podman ps --filter name=hololive-alarm-worker --format '{{.Names}}\t{{.Status}}'`.
- Verify PostgreSQL row-claim state is draining and not stuck after its lock expires:

```bash
sudo podman exec -i holo-postgres sh -lc 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB"' <<'SQL'
SELECT status,
       count(*),
       min(next_attempt_at) AS oldest_next_attempt,
       min(lock_expires_at) FILTER (WHERE status IN ('leased', 'sending')) AS oldest_lock_expiry
FROM alarm_dispatch_deliveries
GROUP BY status
ORDER BY status;
SQL
```

Rows left in `leased` or `sending` past `lock_expires_at` mean the consumer died mid-batch; recovery re-claims them on the next recovery interval.

Rollback:
- Roll back the alarm-worker image/config that changed checker or queue publishing behavior.

### 2. Settings update not applied

공개 `alarmAdvanceMinutes` 범위는 `1..1440`입니다. 0과 범위 밖 값은 파일 저장·worker 호출 전에 거절합니다.
저장 실패에서는 기존 Get·disk 값과 worker 미호출을 유지합니다. 저장 뒤 적용 응답이 유실되면 실제 worker 상태는
결과 불명이며, 자동 재시도나 저장 파일 rollback을 하지 않습니다.

Symptoms:
- Alarm advance minutes remains stale.

Diagnosis:
```bash
sudo journalctl -u hololive-alarm-worker.service -n 200
```

Mitigation:
- Check the admin settings response `runtime.alarm_applied`/`alarm_reason`; the only apply path is `hololive-api` → `PUT /internal/alarm/settings` (no Pub/Sub re-apply).
- Re-submit the setting once alarm-worker is reachable, or restart alarm-worker (it restores target minutes from `settings.json`).

Rollback:
- Roll back the `hololive-api` settings apply change.

### 3. Grouped short links do not suppress previews

Symptoms:
- Grouped message-path alarm에 YouTube 원본 URL이 남습니다.
- KakaoTalk이 YouTube preview를 생성합니다.

Diagnosis:
```bash
sudo podman exec hololive-alarm-worker printenv ALARM_SHORT_LINK_BASE_URL
./scripts/deploy/shortlink-smoke.sh
```

Expected:
- regular request: `302` with a YouTube `Location` header
- Kakao scraper request: `403` without a `Location` header

Mitigation:
- Public ingress가 `/l/*`를 bot plane으로 전달하고 `User-Agent`를 보존하는지 확인합니다.
- `ALARM_SHORT_LINK_BASE_URL=https://short.holoshi.com`인지 확인하고 alarm-worker를 재기동합니다.

Rollback:
- `ALARM_SHORT_LINK_BASE_URL`을 비우고 alarm-worker를 재기동합니다. 이미 발송된 URL을 위해 listener와 양쪽 ingress는 유지합니다.

### 4. Iris admission 이후 handoff가 확인되지 않음

Symptoms:
- Iris `202`로 admission된 alarm dispatch 단위가 `sent`인데 `alarm_dispatch_send_units.handoff_next_check_at`이 지평(`alarm_dispatch` `handoff_horizon_ms`)을 넘겨 남아 있거나, 멤버가 `handoff_*` 코드로 격리·DLQ됩니다. youtube도 같은 확인 대기 열이 남거나 `error`가 `handoff_*`로 시작합니다.
- `202`가 admission을 증명하지 못한 결과 불명(`iris reply admission outcome unknown`)이 로그에 있고 alarm dispatch는 quarantine되거나 YouTube delivery가 `SENDING`에 남습니다.

Diagnosis:
- Raw `requestId`를 로그나 응답에 복사하지 않고 bounded alarm-worker/Iris 로그에서 status state와 오류 class만 확인합니다.
- `queued`, `preparing`, `prepared`, `sending`이 확인 지평까지 계속되었는지, `failed` 또는 `outcome_unknown`으로 끝났는지 확인합니다.
- `handoff_completed`가 없는데 DB row만 수동으로 `sent` 처리하지 않습니다.
- alarm dispatch의 `sent` 단위는 `alarm-dispatch-handoff-reconciler`가 `alarm_dispatch_send_units.handoff_next_check_at`마다 `/reply-status`를 확인합니다. 확인 대기 단위는 `handoff_request_id`가 있고 `handoff_checked_at`이 없는 행입니다. 지평(`alarm_dispatch` `handoff_horizon_ms`)을 넘긴 단위가 남아 있으면 reconciler 로그와 Iris 상태 조회 오류를 먼저 확인합니다.
- 확인 결과 코드는 `last_error_code`의 `handoff_failed`(세대·시도 예산 안이면 `:r1`/`:r2` 재발송, 아니면 DLQ), `handoff_room_not_joined`, `handoff_outcome_unknown`, `handoff_status_missing`(404), `handoff_unconfirmed`(지평 미확인)입니다. 뒤의 세 코드는 격리이며 재발송하지 않습니다.
- `handoff_room_not_joined`는 Iris가 현재 카카오톡 계정이 그 방에 없다고 판정한 결과입니다(미참가·나가기·강퇴·계정 변경). 예산과 관계없이 멤버를 `cancelled`(youtube delivery는 `FAILED`)로 닫고, 같은 정산에서 방을 `kakao_room_delivery_pauses`에 넣어 구독은 둔 채 발송만 멈춥니다. 멈춘 방의 새 alarm delivery는 `cancelled`/`room_paused`로 기록되고, YouTube fan-out은 그 방을 건너뜁니다(`hololive_youtube_outbox_enqueue_paused_rooms_total`). `alarm_handoff_room_not_joined_total{ledger}`가 한꺼번에 늘면 계정 변경이나 Iris 판정 오류를 먼저 의심하고 Iris 계정 상태를 확인합니다. 봇이 방에 다시 들어가 메시지가 관측되면 hololive-api가 자동으로 재개하고, 수동 재개는 `GET`/`DELETE /api/holo/rooms/delivery-pauses[/{roomId}]`입니다. 닫힌 delivery는 재개 뒤에도 재발송하지 않습니다.
- `alarm dispatch handoff check closed without transition` 오류 로그는 토큰·요청은 맞지만 운영 SQL·관리 조치·retention 삭제로 멤버가 더 이상 모두 `sent`가 아니어서(멤버가 모두 지워진 단위 포함) 확인이 영구히 닫힌 단위입니다. 다시 확인하지 않으므로 로그의 `observed_action`·`reason`(관측한 Iris 결과)과 멤버 상태를 맞춰 보고 수동 처리를 정합니다. `lost its claim or send unit` 경고는 다음 확인이나 다른 정산이 이어받는 소유 상실이고, `settlement exceeded its budget` 경고는 정산 슬롯 대기·연결 획득·문장이 정산 예산 5s를 넘겨 soft claim 뒤 다음 확인이 다시 판정하는 지연이라 조치가 필요 없습니다. 같은 경고가 주기마다 이어지면 DB 지연을 먼저 봅니다.
- `alarm dispatch handoff check failed` 오류 로그의 오류가 `handoff dlq committed but claim keys not released`를 담으면 DLQ 전이는 기록됐지만 미발송 멤버의 dedup claim 키 해제(정산과 별도인 예산 5s)가 실패한 단위입니다. 확인이 닫혀 다시 해제하지 않으므로 키는 TTL까지 남습니다. Valkey 상태를 먼저 확인합니다.
- youtube delivery의 확인 대기 요청은 `youtube_notification_send_request`에서 `handoff_request_id`가 있고 `handoff_checked_at`이 없는 행이며, migration 336 CHECK상 `handoff_next_check_at`이 있는 행과 같습니다. `youtube-delivery-handoff-reconciler`가 `handoff_next_check_at`마다 확인합니다(첫 확인은 admission 뒤 min(5s, `youtube_delivery` `handoff_horizon_ms`)). 지평을 넘긴 확인 대기 요청이 남아 있으면 reconciler 로그와 Iris 상태 조회 오류를 먼저 확인합니다. 결과 코드는 멤버 delivery `error`의 앞부분(`handoff_failed: …` 등)에 남습니다. `handoff_failed`는 세대·시도 예산 안이면 논리 그룹의 SENT 행이 `PENDING`으로 돌아가 같은 고정 본문을 `:r1`/`:r2`로 재발송하고, 아니면 `FAILED`입니다. 나머지 세 코드는 `QUARANTINED`(같은 출처의 QUARANTINED 원장)이며 재발송하지 않습니다. 부모 `youtube_notification_outbox` 집계는 같은 정산 트랜잭션에서 바뀌므로 delivery와 따로 어긋나지 않습니다. 부모 `sent_at`은 지우지 않아 FAILED·PENDING 부모에도 처음 SENT 시각이 남습니다. post 단위 tracking·알람 발송 표시는 되돌리지 않으므로, 재발송이 실패로 끝난 post의 표시는 수동으로 판단합니다.
- `ledger`가 `youtube delivery`인 `handoff settlement not applied; the next check decides again` 경고는 YouTube handoff 확인 결과를 DB에 반영하지 못했다는 뜻입니다. 원인은 `error`에 있습니다. 로그에는 Iris requestId가 남지 않습니다. `subject` 문자열에 담긴 `delivery_ids.first_id`(첫 멤버)·`delivery_ids.count`(멤버 수)와 `generation`을 `youtube_notification_send_request`의 `member_ids`·`generation`과 맞춰 요청을 찾고, 필요하면 그 행의 `handoff_request_id`를 읽습니다.
  - `youtube delivery handoff check closed; frozen members changed since admission`: 토큰·요청은 맞지만 멤버 row_version·상태, 논리 그룹(SENDING·QUARANTINED 행, 한도 초과) 또는 원장 출처가 admission 때와 달라 전이 없이 확인을 영구히 닫은 요청입니다. 로그 문구와 달리 다시 확인하지 않으며, 요청의 `handoff_settled_action`이 `closed`로 남습니다. 로그의 `action`(Iris 상태를 보고 하려던 정산)과 요청의 `member_ids`로 멤버와 원장을 맞춰 보고 수동 처리를 정합니다.
  - `youtube delivery handoff check lost its claim or logical group changed; not applied`: 확인 claim을 잃었거나, 정산이 부모 outbox를 미리 잠근 뒤 같은 논리 키의 follower·outbox가 들어와 부모 집합이 늘어난 경우입니다. 로그만으로는 둘을 구분할 수 없습니다. 두 경우 모두 아무것도 바꾸지 않습니다. 부모 집합이 늘어난 경우에는 확인을 열어 두었으므로 soft claim(15s) 뒤 다음 확인이 늘어난 집합으로 정산합니다.
  - `youtube delivery handoff settlement deadline exceeded`와 `wait for a handoff settlement slot: deadline exceeded`는 정산이나 정산 슬롯 대기가 제한 시간을 넘긴 경우이고, `youtube delivery store: commit response:`로 시작하는 오류는 정산 commit의 응답을 확인하지 못한 경우입니다. 확인이 남아 있으면 soft claim(15s) 뒤 다음 확인이 다시 판정합니다.
- `ledger`가 `youtube delivery`인 `handoff check failed` 오류가 나면 `error`와 `youtube_notification_send_request`의 `handoff_checked_at`, `handoff_next_check_at`을 확인합니다. 부모 outbox 집계처럼 정산 트랜잭션의 커밋 전에 실패하면 변경을 되돌립니다. 반면 완료나 재예약을 한 문장으로 처리한 뒤 응답만 잃을 수도 있습니다. 이미 닫힌 요청은 다시 확인하지 않습니다. 확인이 남아 있으면 다음 확인 시각과 soft claim(15s)이 지난 뒤 재처리 여부를 봅니다.
- YouTube grouped 발송 로그와 `YouTube delivery lifecycle transition was not confirmed` 오류 로그는 아래 필드로 delivery 행을 가리킵니다. `Invalid persisted provider request`, `Failed to freeze delivery request; preserving preparation`, `Invalid frozen delivery request` 오류 로그도 같습니다. `room_id`는 다른 YouTube 발송 로그와 같은 형식입니다.
  - `delivery_ids`: 발송하려고 잡은 `youtube_notification_delivery` 행 전체입니다. 요청을 고정했으면 그 요청의 `member_ids`와 같습니다.
  - `follower_delivery_ids`: 같은 논리 키와 room을 가진 별칭 delivery입니다. 요청에는 들어가지 않고 `SENDING`으로 바뀌지도 않지만, 발송 완료나 실패를 기록하거나 오래된 `SENDING`을 격리할 때 `delivery_ids`의 행과 함께 바뀝니다. 별칭이 없으면 `[]`입니다. `SENDING` 전이를 확인하기 전에 남는 로그(`operation`이 `begin_sending`인 오류 로그 포함)에는 별칭을 아직 알 수 없어 이 필드가 없습니다. 이때는 `delivery_ids`의 행과 같은 게시물·방송과 room의 다른 delivery를 DB에서 찾습니다.
  - `request_base_id`, `generation`: `youtube_notification_send_request`의 `base_id`, `generation`과 맞춰 봅니다. 로그의 `generation`은 그 시도의 값이므로 재발급된 뒤에는 DB 값이 더 클 수 있습니다. 요청을 고정하기 전에 실패한 `Failed to format grouped delivery`, `Failed to build grouped delivery request`, `Failed to freeze delivery request; preserving preparation`과 `operation`이 `prepared_failure`인 오류 로그에는 이 두 필드가 없습니다.
- `YouTube delivery lifecycle transition was not confirmed` 오류 로그는 YouTube delivery의 상태 변경(`operation`)을 DB에 기록했는지 확인하지 못했다는 뜻입니다. 위 필드로 행과 요청을 찾습니다. 행이 `SENDING`으로 남아 격리되면 `send_state`로 방에 도착했는지 판단합니다.
  - `accepted`: Iris가 요청을 접수했거나 카카오톡 공식 봇이 발송했습니다. Iris 접수 뒤의 handoff 결과는 이 로그로 알 수 없으므로 방에서 확인합니다.
  - `not_sent`: 이번 시도에서는 방에 보내지 않은 것이 확실합니다.
  - `uncertain`: 발송이 거절됐지만 같은 요청 ID가 Iris에 이미 있거나(409) 카카오톡 공식 봇이 일부만 보냈다고 응답했습니다. 방에서 확인합니다.
  - `operation`이 `provider_failure`이면 실패 원인은 이 로그보다 최대 5초쯤 먼저 남은 경고에 있습니다. `delivery_id`가 `delivery_ids`에 있는 `Failed to send per-room delivery`나, `delivery_ids`와 `generation`이 같은 `Failed to send grouped delivery`를 찾습니다. 여러 방에 동시에 발송하므로 두 로그 사이에 다른 방의 로그가 섞일 수 있습니다.

Mitigation:
- Iris reply delivery worker와 Kakao bridge를 먼저 복구합니다.
- Outcome unknown인 alarm을 일반 텍스트로 재발송하지 않습니다. YouTube `SENDING` row는 기존 stale sweeper 계약에 맡깁니다.
- 퇴역 환경변수로 다른 경로를 다시 켜거나 startup guard를 우회하지 않습니다.

Rollback:
- Markdown post 뒤 결과가 불명확한 delivery가 있으면 이전 alarm-worker image를 시작하지 않습니다. Exact pending/sending 범위와 prior artifact의 egress 차이를 제시하고 별도 승인을 받습니다.

### 5. 5분 전 알림 뒤에 종료 직후 `방송 시작`이 다시 나감

Symptoms:
- 예정 시각 기준 `방송 5분 전`은 나갔다.
- 실제 시작 시각의 `방송 시작`은 없다.
- 방송이 끝난 직후 같은 영상에 `방송 시작`이 다시 나간다.
- `youtube_notification_outbox`의 `NEW_VIDEO`/`LIVE_STREAM` 행은 없다.

Diagnosis:
- [2026-08-17 알림 중복 판정 장애 보고서](../../incidents/YOUTUBE_LIVE_CATCHUP_DEDUPE_COLLISION_20260817.md)
- `alarm_dispatch_events`에서 같은 `stream_id`의 첫 행은 `status=upcoming`, `minutes_until=5`이고, 마지막 행은 `status=live`에 `start_actual`이 있으며 `start_scheduled`가 1–2분 이동했는지 본다.
- `youtube_live_sessions.live_first_seen_at`가 실제 시작 근처면 수집 지연이 아니라 checker dedupe 쪽이다.

Mitigation:
- [2026-08-17 알림 중복 판정 장애 보고서](../../incidents/YOUTUBE_LIVE_CATCHUP_DEDUPE_COLLISION_20260817.md)의 수정이 포함된 alarm-worker image를 배포한다.
- 배포 후 live catchup event category가 `live_catchup`이고, 같은 `stream_id`의 기존 sent room이 예정 시각 보정 뒤에도 다시 선택되지 않는지 확인한다.

Rollback:
- 수정 전 image로 rollback하면 같은 증상이 다시 열리므로, 이 결함만으로는 rollback하지 않고 current revision을 fix-forward한다.

### 6. 최초공개가 발견 시 알려지거나 공개 전 알림이 빠짐

Symptoms:
- 공개 전에 발견된 최초공개에 `N분 후 공개 예정`(`NEW_VIDEO`)이 나갔다.
- 또는 공개 전에 발견된 최초공개에 `선행공개 N분 전`도 `선행공개 시작`도 없다.
- 또는 `선행공개 N분 전`을 받은 방에 같은 `stream_id`의 시작 알림이 또 나갔다.

Diagnosis:
- 예정 최초공개의 `NEW_VIDEO`는 계약 위반이다. `youtube_notification_outbox`의 `created_at`이 v9.3.0 hololive-api 교체 이후인지 보고, 이후라면 `crates/youtube-reconcile/src/content.rs`의 `notifications`(예정 Premiere 제외)가 빠진 revision인지 확인한다. 교체 전에 만들어진 행은 이전 계약의 정상 결과다.
- 분 전 알림이 없으면 `alarm_upcoming_candidates`의 해당 `stream_id` outcome을 본다. 후보가 아예 없으면 Holodex/저장 세션의 `UPCOMING` 예정 시각이 target 창 안에 있었는지 확인한다. 가장 늦은 target 이후에 발견됐다면 시작 알림이 대신 나가야 한다.
- 시작 알림 중복은 live catchup 억제 marker(`LIVE_CATCHUP_SUPPRESS_WINDOW`) 조회 실패·만료 경로를 본다(`contracts/alarm.md`의 Live catchup 억제 marker의 실패 처리).
- `is_premiere`가 아직 분류되지 않은 상태에서 선정된 후보는 일반 방송 문구(`방송 5분 전`)로 나갈 수 있다. 남은 공백이며 계약 위반이 아니다.

Mitigation:
- 계약 위반이 확인되면 수정 revision으로 fix-forward한다. 남은 공백에 해당하는 단건 문구 차이·중복은 재발송·삭제하지 않는다.

Rollback:
- v9.3.0 이전 hololive-api로 rollback하면 예정 최초공개의 발견 시 `NEW_VIDEO`가 다시 생긴다. alarm-worker만 9.2.2 이하로 rollback하면 발견 시 알림 없이 분 전 target을 지난 최초공개의 시작 알림이 빠진다. 이 증상만으로는 rollback하지 않는다.

## Smoke test

```bash
sudo podman exec hololive-alarm-worker ./bin/healthcheck https://127.0.0.1:30007/health
sudo podman exec hololive-alarm-worker ./bin/healthcheck https://127.0.0.1:30007/ready
./scripts/deploy/shortlink-smoke.sh
```

## Rollback

- Use `docs/current/runbooks/rollback.md`.
- migration 231~233 적용 뒤의 rollback은 image만 되돌리고 `hololive-alarm-worker.service`·`hololive-api.service`를
  함께 재시작하며 구 `hololive-db-migrate`를 실행하지 않습니다(`rollback.md`의 Valkey 2차 축소 절). 구 worker는 관리자
  방 이름을 Valkey `alarm:room_names`에만 쓰므로 rollback 기간에도 Console 방 이름 변경 동결을 유지합니다.
  retag하면 `hololive-db-migrate`(`HOLOLIVE_API_IMAGE`)도 구 runner가 되므로 rollback 창에는
  `hololive-db-migrate.service`를 시작하지 않습니다. 이 unit은 `[Install]`이 없고 다른 unit이 끌어오지 않아 재부팅이
  실행하지 않습니다. 구 runner를 실행해 거절됐다면 복구는 7.0.0 image로 재전진입니다(`rollback.md`).
- 관리자 방 별칭 이관(`HGETALL alarm:room_names` export → migration 232 뒤 차이 값만 `alarm_room_display_names`에
  `ON CONFLICT DO NOTHING`)과 폐기 key 회수 순서는
  [Valkey 축소 계획](../plans/2026-09-28-valkey-dependency-reduction.md#2차-전환-관리자-방-별칭-이관)을 따릅니다.
- Stack Worker Contract v1 이전 image는 현재 profile/config와 호환되지 않습니다. 승인된
  backup에 기록된 release/profile/config 전체를 한 쌍으로 복원해야 하며, current tree의
  설정을 유지한 채 이전 image만 재기동하는 rollback은 지원하지 않습니다.
- paired rollback이 준비되지 않았거나 send-unit schema 호환성이 확인되지 않으면 이전
  image로 전환하지 않고 current revision을 fix-forward합니다.
- 발송 시도 telemetry를 없앤 image보다 이전 image는 worker profile에
  `youtube_delivery.telemetry_poll_interval_ms`·`telemetry_flush_batch`·`telemetry_retry_backoff_ms`·
  `telemetry_retention_ms`가 있어야 기동하고, delivery telemetry 단일 경로 이전 image는
  `youtube_delivery.telemetry_backfill_batch`도 요구합니다. exact-key 디코더라 새 image는 이 키들이 든 profile을
  거부하므로 stack-secrets 원본에 다시 넣지 않습니다. 배포 helper가 보존한 이전 image·profile·unit pair를
  `quadlet-rollback-service.sh --check`로 검사하고 별도 승인 뒤 `--apply`로 되돌립니다(`rollback.md`).
  되돌린 image는 제거 기간에 생긴 시도의 telemetry 행을 시도 당시에 기록하지 않습니다. backfill이 있는 image
  (delivery telemetry 단일 경로 이전)는 보존 기간 안의 delivery 현재 상태로 `delivery_mode = recovered` 행을 만들 수 있는데,
  이 행은 남은 상태에서 다시 만든 기록이지 시도 당시의 증거가 아닙니다.
- Preserve and inspect `alarm:dispatch:*` queues before replaying or deleting queue data.

## Related contracts

- `../contracts/alarm.md`
- `../contracts/shortlink.md`
- `../contracts/settings.md`
- `../QUEUE_AND_PUBSUB_CONTRACTS.md`
