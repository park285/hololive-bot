# Runbook: hololive-api

## Role

`hololive-api`는 bot/admin plane과 YouTube consume plane을 한 프로세스(중앙 Quadlet unit `hololive-api.service` 하나)에서 호스팅하는 통합 runtime입니다.

- Bot plane: Kakao/Iris webhook ingress, 사용자 명령 routing, reply orchestration (port `30001`).
- Admin plane: dashboard-facing admin HTTP control plane, worker alarm HTTP client, `members.photo` Holodex PhotoSync (port `30006`).
- YouTube plane: observation claim/finalize, canonical persist, notification intent, live-end finalizer, retention. YouTube channel photos는 `channel_photo` reducer.

## Normal status

| Check | Expected |
|---|---|
| Health (bot) | `https://127.0.0.1:30001/health` returns success through container `./bin/healthcheck` |
| Ready (bot) | `https://127.0.0.1:30001/internal/ready` with `X-API-Key` returns success through container `./bin/healthcheck` |
| Health (admin) | `https://127.0.0.1:30006/health` returns success through container `./bin/healthcheck` |
| Logs | no repeated webhook, Iris, DB, or Valkey errors |
| Queue | webhook를 로컬 SQLite 저장소(`BOT_DURABLE_STORE_PATH`)의 `bot_webhook_inbox`에 commit한 뒤 처리하고 reply를 같은 저장소의 `bot_reply_outbox`에서 Iris로 전달합니다. proactive 알림 outbox dispatch는 소유하지 않습니다. |

## Dependencies

| Dependency | Required | Failure impact |
|---|---|---|
| PostgreSQL | yes | commands, admin reads/writes, subscriptions fail |
| Bot durable SQLite (`BOT_DURABLE_STORE_PATH`) | yes | webhook admission·reply outbox·nonce 판정이 실패하고 webhook은 503을 받습니다 |
| Valkey | yes | cache/config/session/PubSub behavior degrades |
| Iris | yes | Kakao ingress/reply fails |
| 카카오톡 공식 봇 API | no (`KAKAO_BOT_TOKEN` 설정 시) | 공식 봇 방의 명령 수신·callback 응답이 멈춥니다. gateway는 1~30초 백오프로 다시 접속합니다 |
| `alarm-worker` | partial | alarm API and proactive delivery drain depend on alarm-worker |

## DB unit 재시작 주의

R-12의 `log_autovacuum_min_duration=10s`는 `holo-postgres.container`의 `Exec=` 인자 변경입니다. `sync-opt-current.sh`의 unit 설치와 `daemon-reload`는 실행 중인 DB에 반영하지 않으며, `holo-postgres.service`를 재시작하거나 멈춘 DB가 다시 시작될 때 적용됩니다. 그 재시작은 DB 중단·재연결을 포함한 별도 운영 승인이 필요합니다.

앱 unit의 restart는 `Wants=` 관계라 실행 중인 `holo-postgres`를 재시작하지 않습니다. 다만 `holo-postgres`가 멈춰 있으면 `hololive-db-migrate.service`(`Requires=`)나 앱 unit의 start가 바뀐 정의로 DB를 기동합니다. DB 재시작 승인이 없다면 이 unit 변경을 포함한 설치를 시작하지 않습니다. SQL 최적화 wave의 로컬 코드 승인은 R-12의 운영 활성화 승인이 아닙니다.

## Source observation replay epoch activation

Migration 191과 epoch-aware `hololive-api`/`hololive-alarm-worker` image를 epoch 부재 상태로 먼저 배포하고 normal health, source observation 처리, delivery compatibility writer를 관찰합니다. 이 단계에서는 historical coverage가 성립하지 않으며 ledger completion one-shot을 실행하지 않습니다.

Epoch activation은 irreversible production data write이고 통합 `hololive-api` 중지와 central/AP collector publish quiesce를 동반합니다. 현재 승인에 정확한 대상 host·collector fleet·중지·epoch insert·재시작이 모두 포함된 경우에만 다음 순서를 실행합니다.

1. 모든 collector publish를 quiesce하고 API가 이미 claim한 observation을 drain합니다. active claim과 current queue 상태를 read-only로 감사합니다.
2. `hololive-api`를 중지하고 epoch-aware image revision이 사전 관찰한 revision과 같은지 다시 확인합니다. `hololive-alarm-worker` compatibility writer는 계속 실행합니다.
3. `source-observation-replay-epoch` one-shot을 한 번 실행합니다. `activated-by`와 `reason`에는 계정/변경 ticket처럼 비밀이 아닌 bounded audit metadata만 넣습니다.

   중앙 Quadlet에는 앱 unit의 env·network·비밀을 그대로 쓰는 일회성 실행 경로가 없고, 저장소에도 이 one-shot unit이 아직 없습니다. 실행 전에 `hololive-db-migrate.container`와 같은 형식(`[Install]` 없음, `Type=oneshot`, `Entrypoint=./bin/source-observation-replay-epoch`, `hololive-api.container`와 같은 DB 연결 env·비밀 env 파일)의 unit을 `hololive-bot-ops` 절차로 정의·검토하고 승인받습니다. 인자는 다음 두 개입니다.

   ```text
   --activated-by='<operator-handle>' --reason='<approved-change-ticket>'
   ```

4. 출력의 `activated=true`와 non-zero `cutoff_received_at`을 확인합니다. 재실행에서 `activated=false`이면 기존 cutoff와 attribution이 그대로인지 확인하며 새 epoch로 간주하지 않습니다.
5. 같은 epoch-aware `hololive-api`를 `sudo systemctl start hololive-api.service`로 시작하고(alarm-worker는 실행 중이므로 `Wants=`가 새로 띄우는 peer는 없습니다) health/readiness와 `replay_epoch_expired` audit를 확인한 뒤 collector를 재개합니다.
6. 이 epoch를 기준으로 하던 YouTube delivery ledger backfill은 운영에서 2026-09-01 완료됐고(T18 2026-09-26 재확인: singleton `schema_version=1`, `completed_at` 있음), backfill 명령과 alarm-worker의 완료 gate는 지웠습니다. Migration 227은 적용 시점에 완료 전제를 검사합니다. 적용 전 singleton 원본·복구 SQL을 보존한 뒤 migration 229는 227 적용 기록과 현재 singleton 완료 상태를 잠금 아래 다시 검사하고, state DROP과 229 적용 기록을 한 transaction으로 커밋합니다. 229 적용 기록 없이 table이 사라진 상태는 자동 복구하지 않습니다. Runner의 별도 checksum 기록이 연결 단절로 빠지면 다음 실행은 실패하므로 적용 기록과 checksum을 조사한 뒤 복구합니다.

Activation 뒤에는 epoch row를 update/delete하거나 pre-epoch API image를 시작하지 않습니다. 기존 image rollback tag는 더 이상 안전한 rollback target이 아니며, 사전 관찰한 epoch-aware image를 유지하거나 source processing을 중지한 채 fix-forward합니다.

## Bot durable store

메시지 게시 이력은 같은 전용 디렉터리의 별도 파일 `templates.db`에 있습니다. 첫 기동 전 [SQLite 메시지 이관과 게시](message-templates.md)를 완료하고 워커에 `HOLOLIVE_TEMPLATE_SNAPSHOT_DIR`을 읽기 전용으로 연결합니다.

Bot plane 내구 상태는 r1.2.22부터 `BOT_DURABLE_STORE_PATH`의 SQLite 파일에 있습니다. PostgreSQL에 있던 같은 이름의 표 7개와 `reserve_bot_webhook_nonce`·replay·discard 함수는 migration 014가 지웠습니다. PostgreSQL에서 옮기던 `bot-durable-admin import-postgres` 명령도 없앴습니다. 이 저장소의 배포 스크립트와 스택 도구는 SQLite 파일을 백업하지 않습니다.

## Key environment variables

| Env | Purpose | Required |
|---|---|---|
| `SERVER_PORT` | bot plane HTTP/H3 port (`30001`) | yes |
| `HOLOLIVE_HTTP_TRANSPORTS` | enabled transports | yes |
| `IRIS_*` | Iris URL/certs/tokens | yes |
| `KAKAO_BOT_TOKEN` | 카카오톡 공식 봇 토큰(`bot.env`). 비어 있으면 공식 봇 gateway를 열지 않고, 형식이 틀리면 시작하지 않습니다. 웹훅을 등록하지 않은 봇이어야 합니다. 동작 계약은 [서비스 문서](../services/hololive-api.md#카카오톡-공식-봇-ingress) | no |
| `KAKAO_BOT_IMAGE_BASE_URL` | 공식 봇 응답 이미지의 공개 origin(운영 `https://short.holoshi.com`, 비밀이 아니므로 Quadlet `hololive-api.container`에 고정). `KAKAO_BOT_TOKEN`과 함께 있으면 `BOT_DURABLE_STORE_PATH` 옆에 `kakao-official-images.db`를 만듭니다. 경로·query 없는 https origin만 받고 `HOLOLIVE_SHORT_LINK_ADDR`가 필요합니다. 비어 있으면 이미지를 공개하지 않습니다. 켜기 전에 공개·중앙 ingress의 `/i/*`를 적용하고 `SHORTLINK_SMOKE_OFFICIAL_IMAGES=true scripts/deploy/shortlink-smoke.sh`를 통과해야 합니다([계약](../contracts/kakao-official-images.md)) | no |
| `STACK_WORKER_PROFILE_FILE` | strict `hololive/api` profile for `bot_webhook_inbox`, `bot_reply_outbox`, `source_observation` | yes |
| `BOT_DURABLE_STORE_PATH` | bot plane inbox·outbox·명령 기록·webhook nonce를 담는 SQLite 파일의 절대 경로. 상위 디렉터리는 실행 uid 소유 `0700`이어야 하고, `<path>.lock` 배타 잠금으로 한 프로세스만 소유합니다. 중앙 Quadlet 값은 `/app/bot-durable/bot-durable.db`(호스트 `/opt/hololive-bot/compose/bot-durable/`). 이 디렉터리는 `hololive-api`에만 마운트하며, `current/data`를 함께 쓰는 collector·alarm-worker는 읽거나 쓸 수 없습니다. 배포 동기화는 `current` 밖에 있는 이 디렉터리를 지우거나 백업 사본에 넣지 않습니다 | yes |
| `PHOTO_SYNC_ENABLED=true` | admin plane `members.photo` Holodex PhotoSync | yes |
| `BOT_SEE_MORE_FOLD` | bot plane의 조회·보고서 2건 이상과 프로필·전체 도움말 텍스트에 전체보기 패딩 적용; 0·1건 목록과 알림은 펼침. 기본 `true`, `false`는 자동 패딩 차단 (`docs/current/architecture/MESSAGE_STYLE_GUIDE.md` §8) | no |
| `BOT_MARKDOWN_REPLIES` | 확인된 오픈채팅의 새 응답을 `Route::RichText`(`crates/store/src/iris/sender.rs`)로 전송. 미설정은 `false`; RichText 운영 시 API·알람 워커 양쪽에 `true` 명시 | RichText 운영 시 필수 |
| `CACHE_*`, `POSTGRES_*` | state dependencies | yes |
| `YOUTUBE_PLANE_RETENTION_LIVE_ABSENCE_SLOTS_DAYS` | `youtube_live_absence_slots` 보존 기간; 소스 기본 14일, production에서는 양수 | production YouTube plane |
| `YOUTUBE_PLANE_RETENTION_CONTENT_ABSENCE_SLOTS_DAYS` | `youtube_content_absence_slots` 보존 기간; 소스 기본 14일, production에서는 양수 | production YouTube plane |

RichText 활성화는 코드·DB 배포와 별도입니다. 기본 템플릿은 방 유형별 `plain`·`richtext` 변형으로 나뉘어 있고(epoch-4 baseline 포함), bot plane은 요청마다 방 유형을 한 번 판정해 같은 값으로 변형과 발송 경로를 고릅니다. 변형별 본문은 표준 기본 템플릿만 다르고, 사용자 지정 기본값·채널 override는 같은 본문을 두 변형에 두며 저장된 답변은 그대로입니다. API와 알람 워커는 같은 창에서 함께 교체합니다. API와 워커를 검증된 이미지·프로필 쌍으로 재생성한 뒤 양쪽 플래그, 신규 `richtext` 요청과 handoff를 확인합니다. `mdsafe`는 표시용 동적 필드를 한 번 보호하며 전체보기 패딩과 frozen 요청에는 재적용하지 않습니다.

## YouTube 관측 보존

소스 기본값에서 `youtube_live_absence_slots`는 14일이 지난 `scheduled_for` 행을 retention tick당 최대 1000건 삭제합니다. 과거 positive 재처리는 삭제된 slot을 복원할 수 없으므로 보관 기간 밖의 absence 역재생 결과는 보장하지 않습니다. 이미 session/head에 반영된 absence clock과 `youtube_live_pending_ends`는 이 삭제에 포함되지 않습니다. 오래된 `live_snapshot`이 queue에서 대기·처리 중이면 slot 삭제를 보류합니다. 오래된 작업이 장기간 남으면 slot 크기가 계속 증가할 수 있으므로 상태를 함께 확인합니다.

`youtube_content_absence_slots`도 같은 방식으로 14일(`YOUTUBE_PLANE_RETENTION_CONTENT_ABSENCE_SLOTS_DAYS`)이 지난 `scheduled_for` 행을 지웁니다. reducer는 현재 slot과 이번 관측보다 늦은 slot만 읽고 반영된 판정은 `youtube_content_evidence_clocks`에 남으므로, 보관 기간 밖의 content absence 역재생 결과도 보장하지 않습니다. 그보다 오래된 `video_list`·`shorts_list` 관측이 queue에서 대기·처리 중이면 삭제를 보류합니다.

`youtube_channel_profile_evidence`·`youtube_channel_photo_variants`는 slot별 감사 이력이고 런타임은 head 표만 읽습니다. 원본 kind(`YOUTUBE_PLANE_RETENTION_CHANNEL_PROFILE_DAYS`·`YOUTUBE_PLANE_RETENTION_CHANNEL_PHOTO_DAYS`, 기본 30일)와 같은 기간이 지난 `received_at` 행을 지웁니다. `source_observation_provenances`는 시각 열이 없어 어떤 원본도 참조하지 않는 사전 행만 id 순 창으로 지웁니다. collector_instance가 프로세스마다 달라 collector를 재시작·배포할 때마다 새 사전 행이 생기기 때문입니다. resolver가 재사용 중인 행은 건너뛰고, 정리가 먼저 잠근 행은 resolver가 정리 커밋 뒤 새 행을 만듭니다. 네 표의 삭제량은 `hololive_youtube_plane_retention_deleted_total{table=...}`로 봅니다(migration `362`~`366`).

운영 보존 기간을 바꿀 때는 stack-secrets master의 `hosts/hololive-seoul/hololive-bot/compose.env`를 수정해 sync한 뒤 `sudo systemctl restart hololive-api.service`로 재시작합니다(빌드하지 않고 다른 unit을 재시작하지 않습니다). `hololive_youtube_plane_retention_deleted_total{table="youtube_live_absence_slots"}`와 retention 오류·tick 시간(`hololive_youtube_plane_retention_tick_seconds{phase=source|projection}`, 슬롯 획득 뒤 실행분만 포함하며 슬롯을 얻지 못한 phase는 오류로만 셉니다), `pg_stat_user_tables`의 `n_dead_tup`·autovacuum, DB/`pg_wal`/호스트 여유를 함께 봅니다. 물리적 파일 축소는 별도 유지보수입니다.

`hololive_youtube_plane_retention_backlog_age_seconds`는 삭제 후 `source_observations`의 가장 오래된 삭제 가능 행 나이를 초로 표시합니다. 보존기간을 초과한 시간은 아닙니다. 종류별 인덱스 선두 1,000행에 큐·종료 근거, CURRENT/STAGING generation·ACTIVE lease·활성 세션 보호를 적용합니다. application은 원본과 CASCADE 삭제되므로 별도 backlog/delete counter 대상이 아닙니다. 적격 후보가 없다고 확정하면 0으로 갱신합니다. 보호된 행이 조회 한도를 채우거나 조회가 실패하면 시계열을 생략하므로 지표 없음은 적체 없음이 아닙니다. 뒤 단계가 실패해도 앞 단계의 커밋된 삭제량은 counter에 남고 오류 counter는 실패한 테이블에만 증가합니다.

`hololive_youtube_plane_pending_queue`·`hololive_youtube_plane_processing_queue`·`hololive_youtube_plane_queue_oldest_age_seconds`는 5초마다 `source_observation_queue`를 조회해 갱신합니다. 조회가 실패하면 세 값은 마지막 성공 값을 유지하고 `hololive_youtube_plane_queue_snapshot_success`가 0이 되며, `hololive_youtube_plane_queue_snapshot_last_success_timestamp_seconds`는 마지막 성공 시각에 머뭅니다. 실패 원인은 Warn 로그 `youtube plane observation failed`(`operation`, `error`)에 남습니다. success가 0이거나 마지막 성공 시각이 오래됐으면 세 값을 현재 적체로 해석하지 않습니다.

기본 보관 정책은 일반 원본(live/community/video/shorts) 7일, schedule 14일, profile/photo 30일, live-check 2일입니다. 그 가운데 live/community/video/shorts/live-check의 반복 관측(직전 관측과 payload·결정이 같은 관측)은 `YOUTUBE_PLANE_RETENTION_REPEAT_OBSERVATION_DAYS`(기본 1일) 뒤 지웁니다. 삭제량은 `hololive_youtube_plane_retention_deleted_total{table="source_observation_repeats"}`로 보며, 반복 관측 순회는 아래 source scanned·traversals 지표에 넣지 않습니다. terminal queue는 PROCESSED 1일·DEAD_LETTER 14일, collision audit 30일, 과거 checkpoint 2일, RETIRED projection 2일입니다. application은 원본 삭제와 동시에 CASCADE 삭제되며 추가 고아 유예가 없습니다. 큐·live head/end candidate·CURRENT/STAGING generation·ACTIVE lease·LIVE/UPCOMING 세션별 최신 application 근거와 pending-end 근거·최신 checkpoint 보호는 유지합니다(같은 세션의 더 새 application이 있는 과거 원본은 보호하지 않습니다, migration 361). tick 120초와 배치당 1000행은 유지합니다. 원본은 한 tick에서 만료 후보 창(최대 1,000건)을 최대 8개까지 이어서 처리합니다. 삭제 0건이어도 커서가 전진하면 다음 창으로 넘어가고, 순회 완료·진척 없음·창 상한·오류에서 멈춥니다. 첫 창 뒤에는 남은 DB 작업 시한의 절반 안에 끝날 것으로 보이는 창만 시작합니다. `hololive_youtube_plane_retention_source_scanned_total`은 커서가 지난 후보 수(삭제분 포함)이고, 여기서 `deleted_total{table="source_observations"}`를 빼면 보호·잠금으로 남긴 수입니다. `hololive_youtube_plane_retention_source_traversals_total`의 증가 간격이 만료 원본 한 번의 전체 순회 시간입니다. RETIRED projection은 한 tick에서 최대 64개 배치를 독립 commit하며 전체는 기존 DB 작업 시한(기본 10초)을 공유합니다. 배치마다 reasons+targets 합계 최대 1000행, lease 최대 1000행이며 CURRENT/STAGING과 lease 참조 세대는 보존합니다. 진척 없음·오류·취소에서 중단하고 실패한 문장을 재시도하지 않습니다. 뒤 배치 오류에도 확정된 삭제 계수와 오류를 함께 기록하며 source retention은 독립 실행합니다. 소스 기본값은 운영 master에 지정된 값을 자동으로 바꾸지 않습니다.

한 세대의 마지막 배치가 1000행 미만이어도 다른 만료 세대가 남을 수 있으므로 이를 전체 backlog 종료로 해석하지 않습니다. 64배치는 유입 증가에 대한 무제한 처리 보장이 아니며, 신규 세대·target/reason 생성량과 실제 삭제량·tick 시간·DB 크기를 함께 확인합니다. 특히 TTL 안의 이력은 삭제하지 않으므로 배포 직후 파일 크기 감소나 기존 용량 절감 목표 달성을 보장하지 않습니다.

## 동기 집계 정합 확인

`scripts/maintenance/check-runtime-projections.sh`는 `youtube_live_runtime_state`를 원본에서 재계산한 값과
비교합니다. dbtest와 같은 SQL 자산을 사용합니다. 수집 대상 bundle 지표는 별도 동기 테이블 없이
`youtube_collection_targets`에서 조회 시점에 집계하므로 정합 확인 대상이 아닙니다.

승인된 대상 DB의 libpq 접속 설정(`PGSERVICE` 또는 명시적 host·database·user와 기존 인증)을
준비한 환경에서 아래 명령을 실행합니다. 대상 선택·인증·원격 실행은 `stack-platform-ops`를 따르며,
스크립트는 비밀 파일을 직접 읽거나 권한을 변경하지 않습니다. 로컬 `psql`·Bash가 필요합니다.

```bash
bash scripts/maintenance/check-runtime-projections.sh
```

접속 후 `default_transaction_read_only=on`을 설정하고, `REPEATABLE READ READ ONLY` 트랜잭션에서
`SET LOCAL`로 문장당 10초·잠금 1초·idle-in-transaction 15초를 적용합니다. 읽기 전용 및 시간 제한의
유효값을 확인한 뒤 두 모델을 같은 snapshot에서 읽습니다. 연결 제한은 환경변수가 아닌 명시적
`connect_timeout=5` 인자로 전달하므로 서비스 파일의 무제한 설정이 덮어쓰지 못합니다.
[libpq 계약](https://www.postgresql.org/docs/18/libpq-connect.html#LIBPQ-CONNECT-CONNECT-TIMEOUT)에 따라
연결 5초는 각 host/IP의 시도별 제한이며, 여러 대상 전체의 합산 제한은 아닙니다.
서비스의 대상·인증과 다른 접속 옵션은 보존합니다. 원본·집계·영수증의 SELECT와 기존 영수증 조회 함수의
EXECUTE 권한이 필요하며, 권한 오류에 다른 역할로 재접속하지 않습니다.

출력은 모델별 `missing`·`extra`·`changed` 건수와 bundle의 `mapping_changed`뿐입니다.
`mapping_changed`는 값 또는 행의 중복도가 다른 observation kind의 개수입니다. 값 변경의
양방향 차이는 한 kind로 세며, 중복 행과 잘못된 NULL key도 검출합니다.
식별자·제목·payload·전체 JSON을 출력하거나 집계표를 재작성하지 않습니다.

| 종료 코드 | 의미 |
|---|---|
| 0 | 모든 비교가 완료됐고 불일치 없음 |
| 1 | 비교 완료, 하나 이상의 불일치 발견 |
| 2 | 접속·권한·timeout·guard·결과 형식 오류로 정합성을 확정할 수 없음 |

원본 재계산 비용이 있으므로 기존 5초 metrics 조회에 넣지 않습니다. 수동 점검 도구이며 자동 주기·경보는
설치하지 않습니다. 운영 데이터 규모에서 비용을 확인한 뒤 별도로 주기를 정하고, 실패를 0건으로 저장하지 않습니다.
불일치가 있으면 원본·trigger·migration 상태를 조사하며 자동 복구나 제한 시간 증액을 하지 않습니다.

## YouTube 관측 저장 구조 전환

Manifest의 **244 → 234–243** 순서와 API·collector fleet a/b/c/d·alarm-worker를 하나의 승인된 점검 창에서 전환합니다. 파일명 정렬로 적용하지 않습니다. **전체 backfill 동안 writer 정지가 필요하며**, 정지 시점과 같은 전체 복구본을 만들면 백업·복원 검증 시간도 중단 창에 포함됩니다. 온라인 backfill이나 짧은 중단을 보장하지 않습니다. 새 이미지·native artifact를 kapu에서 검증한 뒤에만 배포하며, 구현 완료와 운영 활성화를 구분합니다.

1. `stack-platform-ops`의 읽기 전용 guard로 실제 revision/ledger, 통계 source/queue/replay·MILESTONE 원장, metadata ACTIVE lease, 디스크/DB/WAL을 재확인합니다. 2026-09-29 10:19 UTC에는 MILESTONE outbox/event/collision과 처리 중 통계 queue가 모두 0건이었습니다. 이 과거 수치는 적용 승인이나 당시 재검사를 대신하지 않습니다.
2. 정확한 복구본·복원 범위를 승인받습니다. 자동 백업은 취소되어 있으며 최신 전체 DB 복구본이 있다는 전제가 없습니다. 새 일회성 복구본 생성 또는 백업 없는 복구 불가 위험의 명시적 수용 없이 234를 실행하지 않습니다. 기존 사본 제거와 이미지 정리는 별도 승인입니다.
3. `hololive-bot-ops`로 외부 ingress/admission, collector 네 대와 API/worker의 관련 작업을 quiesce하고 in-flight 작업을 정상 종료합니다. metadata ACTIVE lease, 통계 PROCESSING, MILESTONE 발송/격리를 확인합니다. 상태를 가짜 성공으로 바꾸거나 직접 재큐잉하여 드레인을 통과시키지 않습니다.
4. 유일한 적용 경로인 `db-migrate`로 manifest를 실행합니다. 244는 application의 `(observation_kind, provider)` 임시 참조 인덱스를 동시 생성합니다. 234는 통계 업무 행을 1000건씩 commit하여 제거하고 전용 객체/어휘·명령 템플릿을 삭제합니다. 다른 kind와 profile/photo는 보존합니다. 예상 밖 durable MILESTONE event/collision은 영구 closeout 원장까지 임의 삭제하지 않고 거절합니다. 235는 부분 UNIQUE를 CONCURRENTLY 생성하고, 236은 3초 lock budget 안에서 기존 전체 UNIQUE constraint를 교체합니다. 237은 bounded projection cleanup과 table-local vacuum 설정을 적용합니다.
5. 238은 JSONB(LZ4) payload 사전과 nullable 참조를 준비하고, 239–240은 참조/미처리 행 index를 각각 CONCURRENTLY 생성합니다. 큰 DB에서 241이 `backfill incomplete`로 멈추면 241 전체는 rollback되고 240까지의 적용 기록만 남습니다. 승인된 maintenance 접속에서 `SELECT public.backfill_source_observation_payloads(1000);`을 **각각 독립 commit**하며 0을 반환할 때까지 실행합니다. `payload_id IS NULL` 잔여를 재검사합니다. 동시 backfill/삭제가 있어도 누락을 숨기지 않으며 0 반환 하나만으로 완료로 간주하지 않습니다. 실패한 concurrent build의 invalid index가 있으면 자동으로 무시하지 말고 그 index만 승인된 절차로 재생성한 뒤 재개합니다.
6. `db-migrate`를 다시 실행합니다. 241은 마지막 최대 1000건과 전체 참조 검증 후 FK/NOT NULL을 적용하고 구 payload/hash 열과 backfill 함수를 제거합니다. 242는 미처리 행 전용 임시 index를, 243은 contract 퇴역 참조 인덱스를 각각 동시 제거합니다. Cutover transaction에는 전체 FK/NULL 검증이 있으므로 대형 DB에서 짧은 종료 시간을 가정하지 않습니다. JSONB 사전의 hash는 32바이트이고 외부 hex 표현은 유지합니다. 모든 새 writer/reader를 함께 배포하고 API의 새 projection이 활성화된 뒤 collector를 재개합니다.
7. 정상 metadata profile/photo와 live/schedule/content 발행, queue age, canonical/intent·중복 방지, GC·retention 오류, p95/p99를 확인합니다. 새 TTL 적용은 master 수정/sync/재생성 승인을 별도로 따릅니다. 오류·결과 불일치, 여유 20 GiB 미만, 6시간에 5 GiB 이상 감소, 반복 timeout이면 추가 backfill/정리를 중지합니다.

`db-migrate --statement-timeout=10m`은 승인된 대용량 DDL 점검 창에만 명시적으로 사용합니다. 생략하거나 `0`이면 기존 문장당 4분이며, 음수와 10분 초과는 DB 접속 전에 거절합니다. 전체 명령 15분·세션 lock 10초와 각 migration의 더 짧은 lock budget은 유지합니다. 전역 DB 설정이나 Quadlet unit 기본값에는 이 예외를 저장하지 않습니다. 늘린 한도에서도 timeout이면 자동 증액·반복 실행하지 않고 정지 상태와 복구점을 보존한 채 다음 조치를 승인받습니다.

추가 공간 상한을 사전 과소평가하지 않습니다. backfill 중 구 payload와 고유 payload·새 index가 함께 존재하며 UPDATE dead tuple/WAL이 발생합니다. 사전 표본 이득은 최대 공간 보장이 아닙니다. `DELETE`나 `DROP COLUMN` 뒤 relation 파일이 즉시 줄어들지 않을 수 있습니다. VACUUM FULL/파일 재작성은 강한 lock·임시 여유·중단 창·복구 계획을 별도로 승인받아 시행합니다. active `pg_wal`은 직접 삭제하지 않습니다.

234 이후 통계 데이터는 구 이미지만으로 복원되지 않습니다. 241 이후 구 API/collector는 존재하지 않는 열에 접근하므로 이미지 단독 rollback도 금지합니다. 오류 때 모든 writer를 정지한 채 검증한 전체 복구본과 그 시점 schema/ledger/image를 함께 복원하거나 fix-forward합니다. TTL로 만료된 원본은 설정 원복으로 돌아오지 않습니다. 새 retry/fallback/dual writer는 추가하지 않습니다.

### 감사 CASCADE와 binary hash cutover (307–308)

- API consumer/retention과 모든 publisher를 배수·정지한 같은 점검 창에서 schema와 새 binary를 함께 전환합니다. 구 writer와 새 schema의 rolling 혼용·이미지 단독 rollback은 지원하지 않습니다.
- 307은 기존 고아 감사를 PK keyset 최대 1000행씩 실제 COMMIT하는 절차로 영구 삭제합니다. 중간 실패 뒤 재실행하면 남은 고아부터 계속합니다. 이어 orphan index/function·중복 5열을 없애고 FK CASCADE와 NOT NULL을 적용합니다. 제약 검증은 metadata DDL과 별도 autocommit이며 전체 스캔을 수행합니다. DROP COLUMN은 기존 heap을 즉시 축소하지 않으므로 application의 물리 회수에는 별도 승인된 `VACUUM FULL`이 필요합니다.
- 308은 `source_observations`, `youtube_content_absence_slots`, `youtube_live_absence_slots` 각각의 두 hash 열을 한 ALTER로 text→bytea 변환합니다. **각 표의 heap·index 전체 재작성 동안 ACCESS EXCLUSIVE**를 유지합니다. 3초 `lock_timeout`은 락 획득 대기만 끊으며 재작성 시간을 제한하지 않습니다. 새 heap/index와 WAL·복제 지연을 감당할 디스크 여유와 충분한 점검 창을 확보합니다. 각 표는 독립 원자 문장이며 완료된 표는 재실행 시 타입 가드로 건너뜁니다. 부분 완료 상태에서 구 binary를 재개하지 않습니다.
- 외부 JSON·identity/replay 잠금 API의 hash는 여전히 64자 소문자 hex이며 digest equality와 observation identity는 바뀌지 않습니다. hash 변환 자체가 canonical hash profile/version 변경이나 새 관측 발행 사유가 아닙니다.
- `YOUTUBE_PLANE_RETENTION_APPLICATION_AUDIT_GRACE_DAYS`는 제거합니다. 감사 지표는 부모 삭제 계수에 간접 반영되며 별도 application 삭제량으로 합산하지 않습니다. 2026-10-14 승인에서는 백업 중단 상태를 확인한 뒤 사용자가 새 백업 없이 진행을 선택했습니다. 기존 백업·이미지·배포 트리는 보존하지만 삭제 감사/퇴역 데이터 복구나 DB rollback을 보장하지 않습니다.



## Logs

```bash
sudo journalctl -u hololive-api.service -f
```

## Metrics

통합 단일 프로세스의 자원·연결 상태를 실측하는 운영 명령입니다. 모든 명령은 호스트(central main host)에서 실행합니다.

### Container resource / health

기동과 정기 점검은 `./bin/healthcheck --container --api-key-env API_SECRET_KEY https://127.0.0.1:30001/internal/ready https://127.0.0.1:30006/health`를 사용합니다. 두 포트 모두 응답해야 성공합니다. API 키는 서비스 환경에서 읽으며 소켓으로 전달하지 않습니다. PID 1의 서비스가 매번 CA 파일을 읽고 새 HTTP/3 연결로 확인합니다. 독립 진단 시에는 `--container`를 생략합니다. 이전 이미지로 복구할 때는 해당 버전의 Quadlet도 함께 복원합니다.

```bash
sudo podman stats --no-stream hololive-api hololive-alarm-worker valkey-cache holo-postgres
sudo podman inspect hololive-api --format '{{json .State.Health}}'
sudo systemctl show hololive-api.service -p NRestarts   # 마지막 명시적 restart 뒤 unhealthy 정지(HealthOnFailure=stop)·종료 후 systemd 재시작 횟수
sudo journalctl -u hololive-api.service -n 300
```

### Runtime metrics (Prometheus)

`/metrics`는 **bot plane만** 평문 HTTP/1.1로 `:30091`에 노출합니다(admin plane은 metrics listener 없음). `process_*` collector(`crates/http/src/exposition/process.rs`)가 프로세스 전체(3 plane 합산)를 커버합니다. prod에서는 `API_SECRET_KEY`가 설정되어 있어 `:30091`이 loopback bypass 대상이 아니므로 `X-API-Key` 헤더가 필요합니다.

```bash
# 키 출처는 실행 중 컨테이너의 실제 env(metrics 서버가 검증에 쓰는 값과 동일).
# process substitution으로 키를 호스트 argv/ps에 노출하지 않는다.
curl -s --config <(printf 'header "X-API-Key: %s"\n' "$(sudo podman exec hololive-api printenv API_SECRET_KEY)") \
  http://127.0.0.1:30091/metrics \
  | grep -E 'process_resident_memory_bytes|process_cpu_seconds_total'
```

- pprof 리스너는 없습니다. 바이너리는 `HOLOLIVE_PPROF_ADDR`가 설정되면 `--check-config` 단계에서 기동을 거부합니다.
- Rust `hololive-api`: `:30091/metrics`(`X-API-Key` 필수) 하나가 프로세스 전체 노출 묶음이며 bot·admin·YouTube plane 지표가 모두 여기에 나옵니다(`src/app/planes.rs`). pprof는 없습니다. 메모리는 `process_resident_memory_bytes`와 `podman stats`로, CPU는 `process_cpu_seconds_total` 증가율로 봅니다. Go 런타임 지표(`go_*`)는 나오지 않으며, 이를 조회하던 Iris Console 보드의 Go 패널은 iris-console #163에서 지웠습니다.

### DB pool·YouTube plane DB 슬롯 지표

- `hololive_db_pool_*{pool}`은 API의 `bot`·`admin`·`youtube_plane`, 알람 워커의 `alarm_worker`, 수집기의 `collector`별로 기록합니다. 일회성 CLI인 `source-observation-replay-epoch`는 이 지표를 노출하지 않습니다.
- `hololive_db_pool_conns{state="acquired"} / ignoring(state) hololive_db_pool_max_conns`로 풀별 사용 비율을 봅니다. `conns`는 수집 순간의 값이므로 `max_over_time`도 수집 사이의 최고치는 놓칠 수 있습니다. 제어용 연결을 예약한 풀은 이 비율이 1보다 낮아도 일반 작업이 기다릴 수 있습니다.
- `empty_acquires_total`은 획득을 시작할 때 유휴 연결이 없거나 일반 작업의 허가가 소진된 상태에서 **성공한** 횟수입니다. `empty_acquire_wait_seconds_total`은 해당 시도에 걸린 전체 시간입니다. 새 연결을 여는 시간과 풀 앞에서 허가를 기다린 시간도 포함될 수 있습니다. 5분 평균은 `rate(hololive_db_pool_empty_acquire_wait_seconds_total[5m]) / rate(hololive_db_pool_empty_acquires_total[5m])`로 계산하며 분모가 0이면 보고하지 않습니다.
- `youtube_plane`·`alarm_worker`·`collector`는 제어 작업용으로 한 자리씩 남깁니다. `bot`·`admin`에는 이 예약이 없습니다. 기본 획득 제한 시간인 5초에는 일반 작업이 허가를 기다리는 시간도 포함됩니다. 획득 시간 초과와 호출자 취소는 `canceled_acquires_total`에 함께 집계합니다. [획득 순서](../../../crates/db/src/postgres/pool.rs)와 [일반 작업 대기 테스트](../../../crates/db/src/postgres/tests/pool.rs)를 참고하십시오.
- `hololive_youtube_plane_db_slot_wait_seconds{operation}`, `hololive_youtube_plane_db_slot_hold_seconds{operation}`: YouTube plane 앱 DB 슬롯(`db_operation_concurrency`)의 대기와 보유 시간입니다. operation은 `probe`, `claim`, `consume`, `retry`, `release`(종료 시 in-flight 반납), `dead_letter`, `live_end`, `projection_refresh`, `retention_source`, `retention_projection`, `queue_snapshot`, `collection_snapshot`입니다. 대기는 획득에 실패한 경우(`acquire DB slot: deadline exceeded`)도 포함하고, 보유는 획득한 작업만 기록합니다. 전용 pool의 최대 연결 수가 슬롯 수보다 커서 슬롯 포화는 `pool="youtube_plane"` 지표에 드러나지 않으므로, 슬롯 고갈은 이 두 지표의 operation별 분포로 진단합니다.
- 슬롯을 잡는 claim·consume·retry·dead letter·live end·projection refresh·retention은 슬롯 대기와 실행을 합쳐 `transaction_timeout`(기본 10초) 안에 끝나야 합니다. 넘으면 슬롯을 돌려주고 `acquire DB slot: deadline exceeded` 또는 `youtube plane transaction deadline exceeded` 오류를 남기며, 각 loop는 기존 분류대로 오류 로그를 남기고 다음 주기를 계속합니다. 기동 중 첫 projection refresh가 이 시한을 넘으면 YouTube plane 생성이 실패합니다. startup claim probe와 queue·collection 관측 조회는 이 시한을 쓰지 않습니다. 종료는 plane 종료 예산 25초(30초에서 공유 자원 정리 5초를 뺀 값) 안에서 claim 정리와 in-flight 반납에 이 시한을 하나씩 남기므로, 기동 검증은 `transaction_timeout`의 두 배에 worker 정지 5초를 더한 값이 25초를 넘는 프로필(10초 초과)을 거부합니다.
- `hololive_youtube_plane_consume_total{result}`, `hololive_youtube_plane_retention_errors_total{table}`, `hololive_youtube_plane_retention_deleted_total{table}`는 알려진 라벨 값을 기동 때 0으로 노출하므로, 재시작 뒤 첫 retry·dead letter·retention 실패도 `increase()`에 잡힙니다.
- YouTube plane health component `youtube`의 `degraded`는 두 원인의 OR입니다. 하나는 target projection refresh 실패이고, 다음 refresh 성공이 이 원인만 풀어 줍니다. 다른 하나는 `source_observation_queue`의 `DEAD_LETTER` 행 존재입니다. dead letter가 기록되면 바로 켜지고, 5초 주기 queue 관측이 `DEAD_LETTER` 행이 없다고 볼 때만 풀립니다(replay 또는 DEAD_LETTER 보존 14일 뒤 retention 삭제). 관측 조회가 실패하면 직전 판정을 유지합니다. 재시작 뒤에도 남은 `DEAD_LETTER` 행은 첫 관측에서 다시 `degraded`로 드러납니다. `degraded`는 process readiness를 실패시키지 않습니다.
- `youtube_live_runtime_state`는 writer가 같은 트랜잭션 끝에서 명시적으로 갱신합니다(epoch-4 baseline 포함). 정합성 점검은 `scripts/maintenance/queries/live_runtime_state_drift.sql`(누락·잉여·값 변경 행 수)이며 정상값은 모두 0입니다. 0이 아니면 해당 영상 key를 빠뜨린 writer 경로가 있다는 뜻이므로 exclusive 전역 잠금 아래 변경 key로 `refresh_youtube_live_runtime_state`를 호출해 맞추고 경로를 고칩니다.
  - 원본 트리거 제거와 writer의 명시 갱신은 epoch-4 baseline(`001_schema_epoch4_baseline.sql`)에 포함되어 있어 별도 선행 migration이 없습니다. 명시 갱신을 모르는 이전 API 이미지로만 되돌리는 롤백은 지원하지 않으며(트리거가 없어 수명 모델이 갱신되지 않음) 복구는 수정 이미지로 전진합니다.
  - 수동 검토 영수증(`record_youtube_live_review`)은 READ COMMITTED 트랜잭션에서 실행합니다. SERIALIZABLE·REPEATABLE READ에서는 `live review requires read committed transaction`으로 거절됩니다.

### 외부 HTTP 호출 지표

- `hololive_http_client_requests_total{client,code,method}`, `hololive_http_client_request_duration_seconds{client,method}`: 외부 API HTTP 요청마다 전송 계층에서 기록합니다. API와 alarm-worker의 Holodex client는 `client="holodex"`, collector는 provider 이름(`holodex`, `hololive_official`)을 씁니다. `code`는 응답 상태 코드이고, 응답을 받지 못한 요청(연결 거부·timeout·취소)은 `code="error"`입니다. 재시도한 시도도 각각 셉니다. 지연은 응답 헤더 도착이나 전송 실패까지이며 본문 읽기는 포함하지 않습니다. 오류율은 `sum by (client) (rate(hololive_http_client_requests_total{code=~"5..|error"}[5m])) / sum by (client) (rate(hololive_http_client_requests_total[5m]))`로 봅니다. 공식 일정 페이지 scraper와 collector의 youtube.js helper 호출은 이 지표에 포함하지 않습니다(helper는 `youtubejs_rpc_phase_duration_seconds`).

### PostgreSQL connections (PG19)

컨테이너 내부 socket-trust로 admin user(`POSTGRES_ADMIN_USER`, 기본 `postgres_admin`)로 접속해 조회합니다.

```bash
sudo podman exec holo-postgres psql -U postgres_admin -d hololive -c \
  "SELECT application_name, usename, state, count(*) \
     FROM pg_stat_activity WHERE datname='hololive' \
    GROUP BY application_name, usename, state ORDER BY application_name, usename, state;"
```

런타임 풀은 `application_name`에 `<PGAPPNAME>/<pool>`을 기록합니다. 같은 프로세스와 DB 역할을 쓰는 `hololive-api/bot`, `hololive-api/admin`, `hololive-api/youtube_plane`도 이 값으로 구분합니다. 알람 워커는 `hololive-alarm-worker/alarm_worker`, 수집기 a는 `collector-a/collector`입니다. `postgres_exporter`는 연결 문자열에 이름을 지정하지 않으면 빈 값으로 보입니다.

#### 연결 예산 확인

|확인할 값|확인 방법|
|---|---|
|저장소 기본값|저장소 루트에서 `bash scripts/ci/check-postgres-capacity.sh`를 실행합니다. [할당 정책](../../../scripts/ci/postgres-capacity-policy.tsv)과 Quadlet 기본값이 일치하는지 확인하고 출력에서 `allocated`와 `reserve`를 읽습니다.|
|배포 대상의 연결 예산|[배포 전 검사](../../../scripts/deploy/lib/postgres-capacity.sh)가 대상 호스트의 설정을 적용한 뒤 출력한 `[pg-capacity]` 값을 확인합니다. API 세 풀과 알람 워커, 수집기 네 곳, 마이그레이션, `postgres_exporter`와 야간 작업을 포함합니다.|
|실행 중인 풀별 상한|Prometheus에서 `hololive_db_pool_max_conns`를 호스트·서비스·풀별로 확인합니다. 현재 사용량은 `hololive_db_pool_conns`와 위의 `pg_stat_activity` 조회로 대조합니다.|

일반 연결 여유는 `max_connections`에서 `superuser_reserved_connections`와 총 배정량을 뺀 값입니다. 검사기는 여유가 3개 미만이거나 역할별 한도와 수집기 점검용 예약을 지키지 못하면 배포를 거부합니다. 여러 풀이 공유하는 역할의 상한을 풀마다 더하면 배정량을 과대 계산합니다.

`postgres_exporter` 0.20.x는 기존 연결을 유지하면서 수집 때 연결을 하나 더 엽니다. 역할 한도를 1개로 두면 수집 때마다 `too many connections for role`이 발생했습니다(2026-10-19~24 관측). 풀 상한을 조정할 때는 실제 최대 사용량, 획득 대기와 취소를 함께 확인합니다.

### Valkey latency / slowlog

중앙 `valkey-cache`는 unix socket 없이 TLS `16379`만 엽니다. 아래 `operator` 명령은 기존 HA/`standalone-persistent` 단계 전용입니다. 현재 `aof` 단계는 이 계정을 배포하지 않으며 관측은 `health`의 `PING`·`INFO`로 제한합니다.
비밀번호는 argv·호스트 process list에 남지 않도록 승인된 호스트 파일을 stdin으로 넘깁니다.
컨테이너 안의 마운트(`/run/valkey/operator-password`)는 root 0600이어서 컨테이너 사용자 `valkey`도, capability가 없는 컨테이너 root도 읽지 못합니다.

앱 ACL 사용자 `hololive-api`와 `hololive-worker`는 각자 쓰는 key 접두어에만 접근합니다. 허용 명령과 접두어는 메타 저장소 `deploy/valkey-ha/stage.py`의 `APPLICATION_COMMANDS`·`APPLICATION_KEYS`에 있습니다. CI의 임시 Valkey(`scripts/ci/lib/ephemeral-valkey.sh`)는 같은 두 사용자를 같은 명령·접두어로 만들어 api·alarm-worker 시험에 씁니다.
접두어 변경은 해당 단계에서 실제 앱 요청과 거부 경로를 검증한 별도의 ACL 변경입니다. 다른 그룹이나 전체 키 권한을 부여하지 않습니다. `NOPERM` 또는 `acl_access_denied_key` 증가 때 ACL을 임의 확장하지 않습니다.

```bash
vk() { sudo cat /etc/stack-secrets/valkey/hololive/operator-password | sudo podman exec -i valkey-cache sh -c 'IFS= read -r p; VALKEYCLI_AUTH="$p" exec valkey-cli --no-auth-warning --tls --cacert /run/valkey-certs/ca.pem --user operator -h 127.0.0.1 -p 16379 "$@"' vk "$@"; }
vk slowlog get 25
vk --latency   # Ctrl-C로 종료
vk info commandstats
```

## Common failure modes

### 1. Health check fails

Symptoms:
- Podman healthcheck marks `hololive-api` unhealthy; `HealthOnFailure=stop` stops it with SIGTERM within `StopTimeout` (45s) and systemd restarts the unit.
- Webhook replies or admin dashboard calls stop.

Diagnosis:
```bash
sudo systemctl status hololive-api.service
sudo journalctl -u hololive-api.service -n 200
sudo podman exec hololive-api ./bin/healthcheck https://127.0.0.1:30001/health
sudo podman exec hololive-api ./bin/healthcheck https://127.0.0.1:30006/health
```

Mitigation:
- Check PostgreSQL, Valkey, Iris env/cert availability.
- Redeploy only after confirming config is correct.

Rollback:
- Use `docs/current/runbooks/rollback.md`. Durable runtime cutover 이후에는 이 문서의 [Rollback](#rollback) backlog preflight 없이 이전 `hololive-api` image/config를 재배포하지 않습니다.

### 2. Durable webhook or reply backlog grows

수신함 임차를 잃은 처리기는 새 명령을 시작할 수 없습니다. 명령 선점 시 수신함의 `processing` 상태와 임차 토큰, 만료 시각을 같은 쓰기 트랜잭션에서 확인합니다. 처리 후 완료·포기·재대기 요청이 한 행도 바꾸지 못했다면 시도 결과를 미확정으로 집계합니다. 이미 확정한 명령 결과는 유지합니다. 명령의 결과가 미확정이면 수신함 정산이 실패해도 `bot_durable_command_outcome_unknown_total`에 반영합니다.

명령 선점 후 처리기 진입 전에도 임차 만료까지 남은 시간을 확인합니다. 남은 시간이 `ownership_safety_margin_ms` 이하이면 처리기를 호출하지 않습니다. 실행 중 갱신을 확인하지 못했을 때와 같이 `ownership_unconfirmed`로 취소하고, 이미 선점한 명령은 `outcome_unknown`으로 기록합니다. 대기 시간과 갱신 지연을 함께 확인하고 명령을 자동으로 재실행하지 마십시오.

답장은 방별로 가장 앞선 활성 행만 발송할 수 있습니다. 선두가 재시도 대기 중이거나 `submitting`·`accepted`라면 같은 방의 후속 답장은 기다립니다. `manual_review`는 뒤 답장을 막지 않습니다. 선점할 때는 예정 시각 순서와 방별 선두를 함께 확인하며, 발송 가능한 행 중 `(available_at, id)`가 가장 작은 행을 고릅니다.

재시도 시각은 SQLite의 `available_at`에 저장합니다. 발송과 인계 확인을 깨우는 보조 타이머는 런타임당 합계 1,024개까지 허용합니다. 한도에 닿거나 재시작으로 타이머가 사라져도 주기 조회는 계속됩니다. 종료하면 남은 타이머를 취소합니다.

`0002_reply_media.sql`을 적용하기 전에 같은 SQLite 파일을 쓰는 프로세스를 모두 중지하고 일관된 복구본과 이관에 필요한 여유 공간을 확보합니다. 최초 기동 시 미정산 이미지와 앨범을 `bot_reply_outbox_media`로 옮깁니다. 원본 검증이 실패하면 데이터 변환을 롤백하고 기동을 중단합니다. 스키마 이관과 본문 변환은 별개이므로 원인을 해결한 뒤 새 버전으로 다시 시작합니다. 구버전은 이관 전 복구본과 함께만 사용하며 그 이후의 발송 여부가 불확실한 건은 임의로 재발송하지 않습니다. `accepted`와 `manual_review`에서는 원본을 유지하고 본문이 제거되면 이미지도 함께 제거합니다.

4번 이관부터는 저장된 종류만 보고 구 이미지 본문을 건너뛰지 않습니다. `image` 또는 `images`가 남았는데 종류나 해시가 맞지 않거나 원본이 하나라도 비어 있으면 백업과 대조해 격리 사본에서 원문을 복구하십시오. 발송 시도 횟수나 재발송 허가를 바꾸지 마십시오. 기동 후 선점 단계에서 발견한 불일치는 원본을 보존해 `invalid_reply_media`로 분리합니다.

`bot_webhook_inbox`의 `pending`/`retry`와 `bot_reply_outbox`의 `pending`/`retryable_pre_dispatch`가 지속 증가하면 SQLite 저장소, command handler, Iris 상태를 함께 확인합니다. `dead`는 poison payload 또는 bounded retry 소진, `outcome_unknown`은 부수 효과 결과를 확정할 수 없어 자동 재실행하지 않은 상태입니다. `accepted`는 Iris `202` admission과 `requestId` 저장을 마치고 lease 없이 handoff 확인을 기다리는 상태입니다. lease heartbeat가 살아 있는 command는 reclaim 대상이 아닙니다.

Reply 발송은 admission(`202`)에서 끝나고 `/reply-status`를 polling하지 않습니다. 같은 API process의 `durable-reply-handoff-reconciler`가 `accepted` 행을 단일 writer 트랜잭션에서 batch로 골라 저장된 `iris_request_id`의 `/reply-status`를 조회합니다. 확인 간격은 봇 전용 250ms→500ms→1s→2s→5s→15s→60s이며 지평은 `bot_reply_outbox` executor `attempt_timeout`입니다(새 설정 key 없음). 알림 워커의 5s→15s→60s→5min과 다른 이유는 같은 방 순서(`accepted` 선행 행이 후속 응답을 막는 권고안 A)를 유지하기 때문입니다. 5초부터 확인하면 대화형 후속 응답이 매번 최소 5초 막힙니다. 결과는 다음과 같습니다.

| Iris 관측 | 전이 | `last_error` |
|---|---|---|
| `handoff_completed` | `handoff_completed`(payload 제거) | 빈 값 |
| `failed`, `reason: room_not_joined` | 예산과 관계없이 `dead`(payload 제거). 봇 계정이 없는 방이라 재발송하지 않음 | `handoff_room_not_joined` |
| `failed`, attempt·144시간 예산 남음 | `retryable_pre_dispatch`. 다음 발송의 SDK ladder가 409 `CLIENT_REQUEST_ID_FAILED`를 지나 `:r1`/`:r2`로 보내며 세대 상한 2를 넘지 않음. 세 세대 모두 409이면 `permanent_conflict` | `handoff_failed` |
| `failed`, 예산 소진 | `dead`(payload 제거) | `handoff_failed` |
| `outcome_unknown`, 알 수 없는 상태, 빈 응답, 다른 `requestId` | `manual_review`(payload 보존) | `handoff_outcome_unknown` |
| `404` | `manual_review`(payload 보존) | `handoff_status_missing` |
| 진행 중 상태, 지평 전 | 전이 없이 다음 확인 예약 | 변경 없음 |
| 진행 중 상태 또는 조회 오류, 지평 도달 | `manual_review`(payload 보존) | `handoff_unconfirmed` |
| 조회 오류(timeout·5xx 등), 지평 전 | 전이 없이 다음 확인 예약 | 변경 없음 |

Iris 방의 `outcome_unknown`은 같은 `client_request_id`로 최대 5회, 최초 dispatch인 `first_attempt_at`부터 144시간 미만인 동안에만 durable backoff 후 재확인합니다. attempt 또는 시간 경계에 도달한 행과 위 표의 확인 불가 행은 자동 발송 없이 payload를 보존한 `manual_review`로 이동합니다. Iris 방의 만료 lease 회수는 `submitting`만 다루며 attempt·시간 경계에 닿은 행만 `manual_review`로 옮깁니다. Reply outbox의 attempt `success`는 Iris admission(`202`) 완료를 뜻하며 handoff 완료를 뜻하지 않습니다. handoff 완료를 세는 지표는 없습니다. reconciler 결과는 `reply handoff failed; requeued for reissue`(WARN), `reply handoff reached non-success terminal state`(ERROR, `status`·`reason` 포함), `reply handoff status query deferred`(WARN) 로그와 `bot_reply_outbox_manual_review_backlog`·`bot_reply_outbox_manual_review_oldest_age_seconds`, `status = 'accepted'` 행 수로 관측합니다. `queue="reply_handoff"` label은 빈 claim 횟수(`bot_durable_claim_idle_total`)에만 붙습니다. Manual review는 Iris 수리 여부와 같은 `client_request_id`의 처리 이력을 조사합니다. 두 manual review 값은 durable maintenance 주기마다 갱신하며, 조회가 실패하면 마지막 성공 값을 유지한 채 `bot_reply_outbox_manual_review_snapshot_success`가 0이 되고 `bot_reply_outbox_manual_review_snapshot_last_success_timestamp_seconds`는 마지막 성공 시각에 머뭅니다. success가 0이거나 마지막 성공 시각이 오래됐으면 건수·경과를 현재 상태로 해석하지 않습니다. `bot_reply_outbox_accepted_reclaimed_total`은 엄격 CHECK 릴리스에서 삭제됐으므로 이 지표를 쓰는 대시보드·alert는 지웁니다.

공식 카카오 방에서 callback과 push를 발송하던 중 `submitting` 임차가 만료되면 시도 횟수와 관계없이 `manual_review`로 보냅니다. 이전 버전에서 다시 대기 중인 발송도 이미 시도했고 미사용 허가가 없으면 선점 단계에서 보류합니다. 이때 `last_error`는 `kakao_submit_outcome_unknown`입니다. 공식 카카오는 Iris의 요청 중복 제거와 상태 조회를 지원하지 않습니다. 기존 발송의 성공 여부를 확인할 수 없으면 재발송을 허가하지 않습니다. `retryable_pre_dispatch`는 발송 전에 실패한 건으로, 기존 한도 안에서 자동으로 재시도합니다. 운영자 허가로 발송한 건의 결과가 다시 불명확할 때도 새 판단이 필요합니다.

Command claim이 만료되어 `outcome_unknown`으로 닫히면 `bot_durable_command_outcome_unknown_total`이 증가하고 `inspect bot_command_executions status=outcome_unknown` action log가 기록됩니다. 자동 재실행하지 말고 해당 시점의 부수 효과를 조사합니다. Inbox 임차가 만료되어 새 소유자가 아직 `claimed`인 command를 만나면 같은 트랜잭션에서 그 command를 `outcome_unknown`으로 닫습니다. 이 건은 위 지표에 한 번만 세고 다시 실행하지 않으며, inbox 행을 완료해 같은 방의 다음 메시지를 계속 처리합니다.

먼저 `list-manual-review --view=delivery`로 발송 경로를 확인합니다. 오래 멈춘 순서로 원장 번호, 공급자, 발송 형태, 시도와 허가 횟수, 생성·변경 시각 및 분류된 검토 사유를 표시합니다. 방·요청 식별자, 본문, 원래 오류문은 표시하지 않습니다. `--limit`의 기본값은 50이고 최대 1,000입니다.

`invalid_reply_media`는 본문 종류와 원본 개수 불일치·이미지 누락·순서 오류·내용 불일치로 발송하지 않은 건입니다. 시도 횟수와 재발송 허가를 소모하지 않고 원본을 남겨 다른 답장부터 처리합니다. 손상 원인을 확인하기 전에 재발송하지 마십시오. `0003_release_reply_media.sql`부터 본문을 지울 때 이미지 개수와 무관하게 원본을 지우며 이미 본문이 제거된 건의 잔여 원본도 정리합니다.

- `iris reply`는 Iris의 접수·상태 조회 절차를 따릅니다.
- `kakao callback`과 `kakao push`는 저장된 JSON의 형식으로 구분합니다. 해석할 수 없는 형태는 `kakao unknown`입니다. `submit_unconfirmed`, `dispatch_timeout`, `dispatch_canceled`는 발송 성공의 증거가 아닙니다. 미발송 여부를 확인할 수 없으면 수동 검토 상태를 유지합니다.
- 카카오 행에 Iris 관측값을 넘겨 `discard`를 요청하면 `invalid_iris_state`로 거절합니다. 검토 상태, 본문과 기존 증거는 유지되며 폐기 기록을 만들지 않습니다. 기존의 수동 검토 보존 기한은 계속 적용됩니다.
- Iris 요청 ID가 필요한 경우 `--view=requests`를 사용합니다. 이것은 옵션을 생략했을 때의 기존 목록입니다. 요청 ID와 오류문을 포함하므로 출력 전체를 외부에 공유하지 않습니다.

```bash
sudo podman exec hololive-api ./bin/bot-durable-admin list-manual-review --view=delivery
```

조사 결과 재발송이 필요한 한 행만 골라 `grant-replay`를 실행합니다. 이 명령이 replay 가능 시간과 상태 전이의 유일한 소유자이며, 기존 `attempts` 이력을 보존한 채 `operator_replay_grants`를 1 증가시켜 추가 dispatch 한 번만 허용합니다. `--actor`는 64자 이하의 계정/handle, `--reason`은 256 bytes 이하의 ticket·incident 근거만 사용하며 secret이나 사용자 원문을 넣지 않습니다. 판정과 감사 기록은 writer를 얻은 뒤 한 트랜잭션에서 이뤄집니다. stdout의 `outcome=` 값은 `replayed`, `cutoff_expired`, `invalid_operator_metadata`, `not_manual_review`, `not_found` 중 하나이며 `replayed`가 아니면 종료 코드는 1입니다.

```bash
sudo podman exec hololive-api ./bin/bot-durable-admin grant-replay \
  --outbox-id='<bot_reply_outbox.id>' \
  --actor='<operator-handle>' \
  --reason='<ticket-or-incident-reason>'
```

Replay cutoff는 row의 `created_at`부터 144시간입니다(`MANUAL_REPLAY_CUTOFF`(`crates/bot-durability/src/durability/outbox/operator.rs`)). Iris admission retention 168시간보다 24시간 짧게 닫아 operator 판단 뒤 실제 dispatch와 sweep이 지연되더라도 dedup retention 경계를 넘지 않게 합니다. 144시간 경계와 그 이후에는 fail-closed합니다. `cutoff_expired`이면 재발송하지 않습니다. 허가가 한 번이라도 있는 행은 첫 시도 기준 자동 재발송 시간 한도(`automatic_replay_horizon_ms`) 대신 이 cutoff로 선점·lease 회수·handoff 재시도 여부를 판정하므로, 자동 한도가 지난 행도 cutoff 전에는 허가대로 다시 보냅니다. 자동 한도는 `iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON`(144시간)을 넘게 설정할 수 없습니다. `bot_reply_outbox_replay_audit`에는 grant 시점의 `granted`, 실제 claim 시점의 `replayed` event가 같은 actor/reason과 별도 `recorded_at`으로 append되므로 이후 outbox `updated_at` 변경과 분리해 조사합니다. 감사 행은 trigger가 수정을 거부하고, 대상 outbox 행이 남아 있는 동안 삭제도 거부합니다. `invalid_operator_metadata`, `not_manual_review`, `not_found`도 상태를 임의로 고치지 말고 현재 행과 운영 이력을 다시 확인합니다.

Iris `/reply-status/{requestId}`가 `outcome_unknown`처럼 handoff 결과를 증명하지 못하고 operator가 중복 방지를 위해 재발송하지 않기로 결정한 경우에는 `discard`를 씁니다. 명령은 대상이 아직 `manual_review`인지 writer 트랜잭션 안에서 재검증하고, 관측한 Iris 상태와 actor/reason을 immutable audit에 기록한 뒤 `discarded` terminal 상태로 전이하면서 payload를 제거합니다. `outcome=` 값은 `discarded`, `invalid_operator_metadata`, `invalid_iris_state`, `not_manual_review`, `not_found` 중 하나입니다.

```bash
sudo podman exec hololive-api ./bin/bot-durable-admin discard \
  --outbox-id='<bot_reply_outbox.id>' \
  --actor='<operator-handle>' \
  --reason='<ticket-or-incident-reason>' \
  --observed-iris-state='<reply-status-state-or-not_found>'
```

`discarded`는 재발송 권한을 만들지 않고 terminal retention을 따릅니다. 실행 전에는 반드시 같은 `iris_request_id`의 최신 `/reply-status`를 조회하고, `queued`/`preparing`/`prepared`/`sending`이면 진행 중인 handoff가 끝날 때까지 보류합니다. `failed`에서 재발송이 필요하다고 판단한 경우에는 discard가 아니라 위 `grant-replay`와 144시간 cutoff를 사용합니다.

Bot plane 내구 스키마(`bot_webhook_inbox`·`bot_webhook_heads`·`bot_command_executions`·`bot_reply_outbox`·감사 두 표·`bot_webhook_nonces`)는 `crates/bot-durability/src/durability/migrations/`의 SQLite migration이 정의합니다. `hololive-api`가 기동할 때 소유 잠금을 잡은 뒤 적용하며, 적용한 파일의 sha256이 원장과 다르면 기동하지 않습니다. 스키마 변경은 새 forward migration 파일로만 진행합니다. Outbox는 같은 room의 active 선행 행을 직렬화하지만 `manual_review`는 operator 보류 상태이므로 후속 room reply를 막지 않습니다. 종결 행의 payload는 writer가 직접 비우고, 비종결 행에 payload가 없으면 CHECK가 거부합니다.

기존 DB는 epoch-3 032 완료 원본 32쌍이나 epoch-4 기준선 1쌍에, manifest 순서로 빠짐없이 적용한 후속 migration이 이어진 원장만 수용합니다. 부분 DB를 추정하거나 원장을 교체하지 않습니다. [migration 규약](../../../hololive/hololive-api/scripts/migrations/CONVENTIONS.md)을 따릅니다.

DB maintenance 명령은 libpq service와 password file로 실행하며 운영 쓰기에는 별도 승인이 필요합니다.
`PGPASSWORD`나 connection URI 대신 file-only 접속을 사용하고 `psql -w`로 대화형 입력을 막습니다.

> 중앙 런타임 호스트에는 `psql`이 없습니다. `scripts/runtime/db-maintenance-exec.sh`가
> PostgreSQL 이미지를 network 없이 일회성으로 띄워 `/migrations`, `stack-secrets`의 service/pgpass,
> `holo-postgres`의 관리 socket volume을 read-only로 마운트하고 그 안에서 명령을 실행합니다. libpq service
> 정본은 `/etc/stack-secrets/hololive-bot/postgres/{pg_service.conf,pgpass}`(둘 다 `0600 root:root`)이며
> `hololive_migrator`로 `host=/var/run/postgresql` socket에 접속합니다. `pg_hba.conf`는 `postgres_admin`과
> `hololive_migrator`의 TCP를 모두 거부하므로 `hololive-db-migrate`와 같은 socket 경로만 씁니다.
> 이 스크립트를 중앙 런타임 호스트에서 실행하십시오.

### 3. Process lifecycle startup or shutdown fails

`hololive-api`는 collector·alarm-worker와 같은 `hololive-shared`의 `entrypoint`·`lifecycle::run`으로 기동·종료합니다. aggregate `Runtime::run`(`hololive/hololive-api/src/app.rs`)이 유일한 process signal owner이며 별도 lifecycle mode나 fallback은 없습니다. plane 내부 계약과 운영 endpoint는 바뀌지 않습니다. 정상 SIGTERM은 `Received shutdown signal` → `hololive-api draining runtime planes`를 남기고 exit 0으로 끝납니다. runtime fatal은 발생 즉시 `supervised task ended`(`task`·`error` 필드)로 원인을 남기고, 종료 처리가 끝나면 runtime·drain·회수 오류를 합친 요약을 `hololive-api stopped with error`로 남긴 뒤 exit 1로 끝납니다. drain 중 두 번째 SIGTERM/SIGINT는 정리 없이 그 신호의 기본 동작으로 프로세스를 끝냅니다(`lifecycle::run`의 재발생 처리, collector·alarm-worker와 같은 동작). `systemctl stop`(Podman stop)은 신호를 한 번만 보냅니다.

| Log diagnostic | Meaning | Required response |
|---|---|---|
| `Failed to assemble hololive-api runtime` | telemetry 또는 aggregate runtime 조립이 서비스 시작 전에 실패했습니다 | Redacted error metadata로 실패한 단계를 확인하고 config/dependency 원인을 수정합니다. 이미 생성된 plane은 once-only cleanup되고 telemetry provider는 종료됩니다. |
| `supervised task ended` (즉시), 이어서 `hololive-api stopped with error` | listener/runtime component가 fatal error를 보고해 process가 종료됐습니다. listener bind 실패도 이 경로입니다 | 최초 runtime error를 원인으로 조사합니다. 일부 plane만 살아 있는 상태를 정상으로 간주하지 않습니다. scheduled job의 자체 처리 오류는 이 경로의 process-fatal이 아닙니다. YouTube 관측 Retry·DeadLetter 기록이 일시 오류(DB slot timeout, 연결·잠금 경합)로 실패하면 종료하지 않고 `awaiting lease recovery` ERROR 로그와 `retry_error`·`dead_letter_error` 지표만 남기며, `PROCESSING` 행은 lease 만료 뒤 claim이 회수합니다. 그 밖의 기록 실패는 계속 이 경로로 종료합니다. |
| `hololive-api stopped with error`, error에 `shutdown <component>` 또는 `deadline exceeded; task aborted` | 세 plane을 동시에 drain하는 종료(30초 시한 중 마지막 5초는 공유 자원 정리용)에서 하나 이상 실패했습니다. 다른 plane의 drain은 계속되고, 모든 plane이 join됐을 때만 Iris client와 PostgreSQL pool을 닫습니다. | `component` 필드가 붙은 `runtime component shutdown failed` 진단을 확인하고 실패한 plane의 listener 또는 background loop를 조사합니다. `shared infrastructure retained`가 있으면 join되지 않은 plane이 있었다는 뜻입니다. |
| `hololive-api stopped with error`, error에 `lifecycle: shutdown`과 `shutdown deadline exceeded` | drain과 자원 회수를 합친 30-second hard stop 상한이 만료됐습니다. 끝나지 않은 drain·회수는 기다리지 않고 프로세스가 종료됩니다. | 같은 resource에 concurrent forced cleanup을 실행하지 않습니다. unit의 `StopTimeout=45` 이후 종료 결과와 다음 기동 상태를 확인합니다. |

진단 문자열은 redacted `error` field로 기록됩니다. raw config, token, DSN, certificate, secret을 로그에 복사하지 않습니다. 아래 기존 log 명령과 health smoke를 사용하며, restart/redeploy/rollback은 별도 승인 후 이 runbook의 기존 절차를 따릅니다.

## Smoke test

```bash
sudo podman exec hololive-api ./bin/healthcheck https://127.0.0.1:30001/health
sudo podman exec hololive-api ./bin/healthcheck --api-key-env API_SECRET_KEY https://127.0.0.1:30001/internal/ready
sudo podman exec hololive-api ./bin/healthcheck https://127.0.0.1:30006/health
```

## Rollback

- [rollback runbook](rollback.md)을 따르되 epoch-3 전환 이후에는 epoch-2 migrator와 `x_space_login_attempts`를 읽는 앱을 실행하지 않습니다.
- 기본 복구는 현행 이미지의 forward-fix입니다. epoch-2로 돌아가야 하면 별도 승인 아래 이전 이미지와 전환 전 전체 DB 백업을
  함께 복원합니다. 원장만 되돌리거나 baseline SQL을 기존 DB에 다시 실행하지 않습니다.
- 비-durable runtime, 구형 accepted lease 모양, Iris v3 webhook payload로 돌아가는 과거 rollback 창과 전용 preflight는 폐기했습니다.
  현행 webhook 원본·lease 없는 accepted 계약을 만족하는 릴리스만 같은 DB를 사용할 수 있습니다.
- bot durable store를 SQLite로 전환한 뒤에는 전환 전 image로 돌아가지 않습니다. 그 image는 멈춘 PostgreSQL bot 표를 다시 처리합니다.
- 복구 뒤 webhook/reply, 봇 명령, dashboard health를 확인합니다.

## Post-deploy monitoring (unified runtime)

bot/admin/YouTube plane을 한 프로세스에 묶었으므로 평균값보다 동시 spike(예: YouTube 관측 backlog 처리 + admin stats 조회 + bot 이미지 렌더링 동시 발생)가 중요하다. 컷오버 후 최소 24시간 관찰:

### 단일 프로세스 blast-radius (먼저 인지할 것)

- 3 plane이 한 프로세스이므로 **한 plane의 자원 폭주(OOM/tokio task leak)가 전체 컨테이너를 끌어내립니다.** healthcheck(`30001/internal/ready`·`30006/health`)는 각 URL을 순차 검사해 하나라도 실패하면 exit 1 → unhealthy → `HealthOnFailure=stop`으로 컨테이너가 SIGTERM·`StopTimeout`(45초) 안에 종료되고 systemd(`Restart=always`)가 unit 전체를 다시 시작합니다.
- `30001/internal/ready`는 인증된 dependency readiness(PostgreSQL/Valkey/bot durable SQLite `durable_store`)를 포함합니다. 외부에서 접근 가능한 `/ready`는 dependency ping 없이 process health만 반환합니다.

### 경계값 (initial threshold — 실측으로 보정)

아래 수치는 운영 시작 기준선입니다. 실측 baseline 확보 후 조정합니다.

- **RSS**: `podman stats`의 MEM USAGE가 **650MiB(limit 768m 대비)를 5분 이상 초과** 시 경고. limit(768m)·`pids: 512` 근접 시 OOM/pid-kill 위험 → incident. 2026-11-06 기준 30일 최대 RSS는 308MiB다.
- **bot webhook p99**: Iris webhook 타임아웃(5s) 기준. **p99가 2s를 지속 초과하면 경고, 5s에 근접하면 reply drop → incident.**
- **DB 연결 획득 시간**은 풀별로 확인합니다. 현재 지표는 성공한 획득의 누적 시간과 횟수만 제공하므로 p99를 계산할 수 없습니다. 5분 평균은 `rate(hololive_db_pool_acquire_duration_seconds_total{service="hololive-api"}[5m]) / rate(hololive_db_pool_acquires_total{service="hololive-api"}[5m])`이며 단위는 초입니다. 획득이 없으면 평균을 보고하지 않습니다. 취소 건수와 풀 포화도도 함께 확인합니다. 별도로 분포를 측정한 경우에만 p99가 50ms를 계속 넘으면 경고로, 500ms를 넘으면 풀 고갈 위험으로 판단합니다.
- **unit restart**: `systemctl show hololive-api.service -p NRestarts`가 1 이상이거나 journal에 unhealthy 정지·재시작이 남으면 **즉시 incident triage**(정상 운영 중에는 0이어야 함).

### 관찰 항목

- 런타임: `process_resident_memory_bytes`, `process_cpu_seconds_total` 증가율 — `Metrics` 절 명령 사용
- 렌더 뒤 RSS: 이미지는 `GLIBC_TUNABLES=glibc.malloc.mmap_threshold=131072`로 기동합니다. 이 값은 glibc 기본값(128KiB)이며, 명시해야 mmap·trim 기준의 자동 상향이 꺼집니다. 자동 상향이 켜지면 23.7MiB 캔버스를 한 번 해제한 뒤 mmap 기준이 그 크기로, trim 기준이 약 47MiB로 올라 렌더 버퍼가 arena에 남고, RSS가 렌더 묶음마다 올라 300MiB를 넘습니다. 2코어 재현에서 이 값으로 렌더 묶음 6번 뒤 유휴 RSS가 34~35MiB에 머물렀습니다. 컨테이너에서 `GLIBC_TUNABLES`를 덮어쓰지 않습니다.
- PostgreSQL 연결은 [연결 예산 확인](#연결-예산-확인)에 따라 정책 기본값, 배포 대상의 배정량, 실행 중인 풀별 상한과 사용량을 각각 대조합니다.
- DB pool acquire latency, Valkey command latency(slowlog/--latency), H3 handshake error rate
- bot webhook p95/p99, admin API p95/p99
- unit 재시작 빈도(`NRestarts`) — 잦은 재시작은 H3 listener hang/5s 타임아웃을 의심

## Related contracts

- `../contracts/iris-boundary.md`
- `../contracts/settings.md`
- `../contracts/alarm.md`
