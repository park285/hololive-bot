# 유튜브 관측과 저장

## YouTube 영상과 쇼츠의 관측 범위

대기열을 선점할 때와 처리 가능한 건수를 집계할 때는 같은 기준으로 목록의 선두를 고릅니다.
영상과 쇼츠는 종류와 채널별로 가장 이른 예약 시각을 먼저 찾습니다.
그 시각에 여러 건이 있으면 관측 ID가 가장 작은 건을 고릅니다.
선두의 재시도 시각이 아직 오지 않았거나 임차가 유효하면 뒤의 관측도 기다립니다.
커뮤니티 글처럼 목록 순서를 강제하지 않는 종류는 같은 채널이어도 각 건을 따로 판단합니다.

부분 목록이나 연속성이 확인되지 않은 목록은 관측된 영상 ID에 한해 정본과 관측 시계를 잠급니다.
목록이 비었으면 이 두 조회를 생략합니다.
부재 판정이 가능한 완전하고 연속된 목록은 채널의 기존 관측 이력을 함께 잠급니다.
이때만 목록에 없는 영상의 부재 횟수와 철회 여부를 판정합니다.
과거에 저장한 부재 기록을 늦게 도착한 영상에 적용하는 규칙은 유지합니다.

완전한 목록에서도 저장 전 비교용 복사본은 이번에 관측한 영상만 만듭니다.
목록에 없는 영상은 부재 판정으로 시계가 바뀔 때만 저장 후보에 포함합니다.
제목·게시 시각의 변경과 관측 시계는 각각 최대 50개씩 같은 트랜잭션에서 저장합니다.
한 영상의 필드를 여러 번 갱신하면 입력 순서대로 묶음을 나눕니다.
저장할 값이 같은 시계는 쓰지 않습니다.
정본·알림·워터마크를 함께 커밋합니다.

## Shorts observation processing

- 쇼츠 알림 초기화는 `SHORT` watermark와 저장된 canonical 영상이 소유합니다.
  비어 있지 않은 유효 목록은 `PARTIAL / GAP_UNRESOLVED`여도 최초 기준 목록으로 저장하며 알리지 않습니다.
  빈 부분 목록은 초기화하지 않고, 검증된 complete-empty 목록은 초기화합니다.
- 현재 writer는 빈 부분 목록만으로 초기화하지 않습니다.
  일반 영상으로 먼저 저장된 ID도 유효한 Shorts 기준 목록과 canonical 중복 판정에서 제외하지 않으며, 영상 종류를 강제로 변경하지 않습니다.
  이미 저장된 목록이나 complete-empty 기준은 유지합니다.
- 초기화 이후 새 canonical video ID만 기존 `NEW_SHORT` outbox로 전달합니다. 이미 저장된 쇼츠는 알림 이력이 없어도 자동 backfill하지 않습니다. 기존 영상·watermark·전송 이력을 지우거나 가짜 `SENT`를 만들지 않습니다.
- `shorts_list`와 `video_list` claim은 같은 채널·kind의 더 앞선 `(scheduled_for, id)` 관측이 replay epoch 안에서 유효하고 `PENDING` 또는 `PROCESSING`이면 후속 관측을 선택하지 않습니다.
  대기 중인 후속 관측의 attempt는 증가하지 않습니다.
  다른 채널과 다른 kind는 이 순서 제약의 대상이 아니며, 기존 retry/lease recovery/dead-letter 정책은 유지합니다.
- 활성 backlog를 한 번 materialize하여 채널·kind별 선행 목록을 선택한 뒤 due 순서로 필요한 queue 행만 잠급니다.
  완료 이력을 후보별로 재조회하지 않으며 custom/generic plan에서 전체 backlog 순회와 실제 claim 후보 조회를 따로 제한합니다.
- source replay epoch 변경이나 과거 관측 일괄 replay는 배포 절차에 포함하지 않습니다.
- 부분 목록은 삭제·비공개 근거가 아니며 `earliest_complete_effective_at`을 채우지 않습니다. 최초 목록 이전의 관측이나 수집 범위 밖의 영상까지 복구한다는 보장은 하지 않습니다.

## 일반 영상·최초공개 신규성

- `video_list`는 항목별 공개 근거(Publication)를 싣는 generation 2(`crates/model/src/contracts/sourceobservation/lists.rs`의 `VIDEO_LIST_PUBLICATION_CONTRACT_GENERATION`)만 받으며, 기준 시각 `earliest_baseline_effective_at`과 항목별 `novelty_pending`으로 신규성을 판정합니다.
  generation 1 관측은 지원 계약이 아니므로 consume 때 `unsupported_contract`로 DEAD_LETTER가 되며 canonical·replay에 반영하지 않습니다.
- 첫 유효한 비어 있지 않은 목록은 PARTIAL이어도 조용히 기준을 세웁니다.
  빈 부분 목록은 기준이 아니며 complete-empty는 기준입니다.
  기존 complete 기준은 보존하고 year-1 first-positive clock을 신뢰 가능한 과거 기준으로 추정하지 않습니다.
- 기준 이후 처음 발견한 영상은 신뢰 가능한 게시 시각이 기준 이후일 때만 알립니다.
  과거에 게시됐지만 처음 목록에 나타난 영상은 알리지 않습니다.
  게시 근거가 없으면 pending으로 저장하며 후속 증거가 확인되면 한 번 알립니다.
  이미 알려진 canonical ID·다른 채널/Shorts에서 먼저 저장된 ID는 자동 backfill하지 않습니다.
- 새 미래 최초공개는 검증된 예정 시각으로 신규성만 닫고 발견 시 `NEW_VIDEO`를 만들지 않습니다.
  같은 관측으로 확정한 live 세션(`is_premiere=true`)의 분 전·시작 알림이 공개 알림을 소유합니다(`contracts/alarm.md`).
  기준 목록에 있던 최초공개와 공개 전환도 알리지 않습니다.
  부분 목록은 끝까지 COMPLETE 부재 근거와 구분합니다.
- 요청 상한 안에서 증거를 확보하지 못하거나 목록 범위를 벗어난 영상의 알림 복구를 보장하지 않습니다. 이 정책은 알림 누락을 감수하고 과거 영상의 오알림을 막습니다.

## Collection projection heartbeat와 eligibility

- projection 만료의 정본은 `youtube_collection_projection_generations.valid_until`뿐이며 target에는 만료 시각을 두지 않습니다.
  API의 bot LiveQuery·수집 진단, collector acquire·Publish membership은 모두 유효한 CURRENT header를 요구하며, acquire의 bundle 조회 statement도 만료를 다시 검사합니다.
- API는 기존 projection guard를 입력 Build **이전**부터 한 번 배타 잠금합니다.
  READ COMMITTED에서 대기한 writer는 앞선 commit 이후의 입력을 읽으므로 오래된 Build의 역순 활성화를 막습니다.
  조회·검증·저장 실패는 transaction을 rollback하며 validity를 연장하지 않습니다.
- refresh transaction은 guard를 잡기 전에 `lock_timeout`을 2초로 둡니다.
  기다리는 배타 요청 뒤에는 collector의 공유 요청이 모두 줄을 서므로, 공유 잠금을 쥔 collector 연결 하나가 멈추면(예: tailnet 단절) 다른 collector까지 함께 멈춥니다.
  2초 안에 잡지 못하면 `55P03`으로 그 refresh를 rollback하고 다음 주기(기본 5초)에 다시 시도합니다.
  validity(기본 1시간)가 남아 있는 동안 수집은 이전 CURRENT로 계속됩니다.
- header의 `validity_refreshed_at`은 마지막으로 수락한 supplied refresh 시각입니다.
  그보다 최신이거나 PostgreSQL 마이크로초 정밀도에서 같은 시각이면 `valid_until`을 해당 시각+현재 TTL로 대체하여 설정 하향·상향을 모두 반영합니다.
  더 과거 시각의 호출만 기존 만료를 보존합니다.
  migration 이전 시각은 NULL로 남기고 첫 성공 refresh에서 수립하며, 과거 TTL을 추정하지 않습니다.
  API 재시작 후에도 이 기준은 DB에 유지됩니다.
- `crates/youtube/src/runtime/tests/guard.rs`의 `collection_real_policy_guard_survives_cancellation_and_expiry`와 `collection_real_policy_shared_guard_load`는 실제 PolicyBuilder/Roster의 10,000 target·영상 1,000개·현재 검토 500개·과거 영수증 15,000개에 독립 collector 공유 guard 조회 4개를 병행합니다.
  실제 lock 대기, reader/writer 취소, 대기 중 header 만료 거부와 회복을 검증하고 30회 refresh의 guard/transaction p95·p99를 기록합니다.
  이는 해당 DB 경로의 격리 부하이며 외부 provider부터 intent까지의 전체 지연이나 운영 지속 부하를 뜻하지 않습니다.
- `crates/youtube/src/runtime/queries/live_check_videos.sql`은 구조적 LIVE/지난 일정·출처 미상 UPCOMING과 현재 원본에 적용되는 검토 영수증(`youtube_live_review_current_receipt`, migration 262) 제외를 cap+1 이전에 적용하고, 같은 statement의 DB 시각과 필요한 사실만 반환합니다.
  API가 미래/NULL 근거를 거부하고 밀리초 단위 기존 예산으로 positive/availability deadline을 계산합니다.
  notification/operational/live 입력은 READ COMMITTED의 별도 statement이며 하나의 공통 snapshot이라고 보장하지 않습니다.
  지연된 refresh 호출 시각은 기존 header validity를 줄이지 않습니다.
- 구조 identity(subject/kind/priority/cadence/enabled)가 같으면 generation/hash와 연속 `member_since_generation`·`created_at`을 유지합니다.
  실제 `not_before` 변경 row만 UPDATE하고 같은 transaction에서 header의 양수 `eligibility_version`을 한 번 올립니다(새 generation 기본값 1).
  변경 없는 heartbeat는 header만 쓰며 target/reason 행을 갱신하지 않습니다.
  이유만 바뀌면 기존처럼 이유를 교체하되 eligibility version은 바꾸지 않습니다.
- collector는 현재 header·target·lease를 같은 후보 statement에서 확인하는 관계형 조회를 유지합니다.
  전체 target/lease를 캐시해 AP에서 정렬하는 안은 전송량 회귀로 채택하지 않았으며 target별 eligibility version도 추가하지 않습니다.
  기존 상한 10,000 targets/50,000 reasons/1,000 live 입력, membership·lease/fence·DB slot·원자적 Publish와 기존 bounded retention의 CURRENT/STAGING·lease 보호, collector의 reasons/canonical 접근 금지는 유지합니다.
- IDLE 대상의 관측 due는 scheduler와 같은 `LEAST(next_due_at, scheduled_for + 현재 bundle cadence)`이며 `eligible_at`보다 앞당기지 않습니다.
  cadence 연장 때 이미 도래한 slot을 늦추지 않고 ACTIVE 만료·DEFERRED 재시도·projection 만료의 의미는 유지합니다.
- 이 header validity 구조를 모르는 이전 API·collector binary와 혼합 운용하지 않고, 롤백 경계는 [migration 규약](../../../hololive/hololive-api/scripts/migrations/CONVENTIONS.md)의 epoch-5 적용 경계를 따릅니다.

## Live canonical 저장과 잠금 순서

- `youtube_live_sessions`·`youtube_live_reconciliation_heads`·`youtube_live_pending_ends`·`youtube_video_availability`의 writer는 `crates/youtube-observation/src` 하나입니다.
  worker·collector의 참조는 읽기 SQL입니다.
- 세션의 status·관측 시각·메타데이터 정책(ENDED 유지, LIVE→UPCOMING 후퇴 방지, 필드별 관측 시각 우선순위, 저장된 채널·`ended_at` 유지)은 `crates/youtube-reconcile/src/live/session.rs`의 `reduce`, `crates/youtube-reconcile/src/live.rs`의 `finalize_due`와 `crates/youtube-reconcile/src/schedule.rs`의 `reduce`가 정합니다.
  저장은 잠금 안에서 읽은 행과 결과를 비교해 바뀐 행만 씁니다.
  읽은 행이 있으면 그 행 전체가 그대로일 때만 적용되는 `UPDATE`(`repository_live_session_update.sql`), 없으면 `INSERT … ON CONFLICT DO NOTHING`(`repository_live_session_insert.sql`)이며 SQL은 값을 병합하지 않습니다.
  0행 적용은 `Error::LiveSessionConflict`(`crates/youtube-observation/src/error.rs`)로 보고하고 트랜잭션을 되돌리며, YouTube plane은 이를 40001과 같은 재시도 대상으로 분류합니다.
  최초공개 분류는 `is_premiere`가 NULL일 때만 채우는 별도 SQL을 유지합니다.
- `0048` head 저장은 18개 mutable 필드 전체의 `IS DISTINCT FROM`으로 같은 근거의 tuple rewrite를 피하며 `updated_at`·review snapshot을 유지합니다. 실제 사실 시계·ignored-absence 변화는 계속 저장합니다.
- `youtube_live_runtime_state`는 원본 트리거가 아니라 writer가 같은 READ COMMITTED 트랜잭션 끝에서 `refresh_youtube_live_runtime_state(text[])`를 한 번 호출해 갱신합니다.
  관측 writer는 `Reconciled::live_runtime_video_ids`(finalizer는 decision의 세션·pending key)를 넘기며 빈 key는 DB를 호출하지 않습니다.
  함수는 READ COMMITTED가 아니면 `live runtime refresh requires read committed transaction`으로 거절하고, 영상 key를 1024개 bucket으로 접은 advisory 잠금을 bucket 순으로 잡은 뒤(같은 영상은 커밋까지 직렬화, 전체 재계산도 잠금 표를 고갈시키지 않음) 문장별 새 snapshot으로 원본을 다시 읽어 행을 지우거나 바뀐 행만 upsert합니다.
- 전역 잠금은 같은 advisory key의 두 모드입니다.
  관측 writer는 `lock_youtube_live_runtime_state_shared()`, 증거 retention·수동 영수증(`record_youtube_live_review`)·terminal head 복구·라이브 원본을 바꾸는 data migration은 `lock_youtube_live_runtime_state()`(exclusive)를 원본 잠금보다 먼저 잡습니다.
  관측 writer끼리는 원본 행 잠금과 영상 잠금으로만 직렬화되며, 그 사이의 40001·40P01·55P03과 `Error::LiveSessionConflict`는 YouTube plane의 관측 재시도로 처리합니다.
- 아래 표는 경로별로 잡는 잠금을 앞에서 뒤 순서로 적습니다. "갱신"은 트랜잭션의 마지막 공유 쓰기인 `refresh_youtube_live_runtime_state`이며 영상 잠금을 잡은 뒤에는 다른 행 잠금을 기다리지 않습니다.

| 경로 | 트랜잭션 | 전역 잠금 | 잠금·쓰기 순서 |
|---|---|---|---|
| 관측 소비: `live_snapshot` (`reconcile_live`) | `Repository::finalize` | `finalize_tx` 첫 문장(`lock_live_runtime`), shared | 전역 → queue 행 `FOR UPDATE`(claim lock) → advisory `live_subject_head`(subject key) → `youtube_live_sessions` `FOR UPDATE`(payload 영상, 채널의 UPCOMING·LIVE·후보 남은 ENDED; video_id 순) → heads `FOR UPDATE`(video_id 순) → pending ends `FOR UPDATE`(동결 ENDED 제외) → 부재 이력·slot 읽기 → 세션 A → head A → 세션 B → head B(video_id 순) → pending upsert → pending 삭제 → absence slot insert → application insert → queue 완료 → 갱신 |
| 관측 소비: `schedule_snapshot` (`consumer/schedule.rs`의 `reconcile`) | `Repository::finalize` | `finalize_tx` 첫 문장, shared | 전역 → queue 행 → advisory `live_subject_head`(`schedule:` group key) → 요청 영상 세션 `FOR UPDATE`(video_id 순) → 세션 없는 영상의 head `FOR UPDATE` → schedule item upsert → 세션 저장 → application → queue 완료 → 갱신 |
| live check: `video_live_check` (`consumer/livecheck.rs`의 `video`) | `Repository::finalize` | `finalize_tx` 첫 문장, shared | 전역 → queue 행 → 요청 영상 1개의 세션 → head → pending `FOR UPDATE`(동결 ENDED 제외) → availability upsert → ENDED면 시각 확정 행으로, 아니면 reducer 결과를 세션 → head → pending 순으로 저장 → application → queue 완료 → 갱신 |
| live check: `channel_live_check` | `Repository::finalize` | `finalize_tx` 첫 문장, shared | 전역 → queue 행 → `youtube_channel_live_checks` upsert. live 표 행은 잠그지 않고 갱신 key도 없음 |
| finalizer (`finalize_next_due_live_end`) | 단독 | `finalize_next`(`finalize_next_due_live_end_tx.sql`) 첫 문장, shared | 전역 → due head 1건 조회(잠금 없음, 트랜잭션 시각) → 세션 → head → pending `FOR UPDATE` → due 재확인 → `finalize_due` 결과를 세션 → head → pending 순으로 저장 → 갱신 |
| 최초공개 (`consumer/content/premiere.rs`의 `merge`) | `Repository::finalize`(`video_list`) | `finalize_tx` 첫 문장, shared | 전역 → queue 행 → advisory `content_subject_head` → content 행 잠금·저장 → advisory `live_subject_head`(subject key) → 확정 최초공개 영상 세션 `FOR UPDATE`(video_id 순) → 분류 upsert → 충돌 감사 insert → queue 완료 → 갱신 |
| 시각 확정 (`consumer/livecheck/times.rs`의 `finalize`) | `video_live_check`와 같은 트랜잭션 | `finalize_tx` 첫 문장, shared | (video live check의 세션 → head → pending(동결 ENDED 제외) 잠금 뒤) `youtube_live_time_finalizations` `FOR UPDATE` → 한 문장에서 진행 행 → 세션 시각 → head `ended_at` 순으로 저장 → (video live check와 함께) 갱신 |
| 수동 검토 영수증 (`record_youtube_live_review`) | 운영자 READ COMMITTED 트랜잭션 | DB 함수, exclusive | 전역 → 세션 → head → pending → availability `FOR UPDATE` → snapshot CAS → 영수증·사실 insert → 갱신(해당 영상) |
| maintenance: 원본 retention (`delete_source_observation_retention_window`) | 단독 | DB 함수 첫 문장, exclusive | 전역 → retention 커서 singleton `FOR UPDATE` → 원본 후보 잠금·삭제(FK `SET NULL`·`CASCADE`). 수명 모델 입력이 아니므로 갱신 없음 |
| maintenance: queue·collision·payload·absence slot·checkpoint retention | 단계별 단독 | 없음 | 각 표의 제한된 DELETE. 라이브 원본 표를 쓰지 않음 |
| claim (`claim_batch`) | 단독 | 없음 | due queue 행 `FOR UPDATE SKIP LOCKED`(replay epoch 이전·시도 소진 후보와 선점 후보) → 같은 트랜잭션에서 종료 후보 DEAD_LETTER 집합 갱신 |

- runtime 역할의 권한은 수명 모델 표 SELECT와 refresh·shared 잠금 EXECUTE입니다.
  기록 함수 실행 권한이 있는 역할은 refresh EXECUTE를 받고 scraper는 shared 잠금 권한이 없습니다.
  새로 만드는 기록 역할에는 기존 의존 권한에 더해 `refresh_youtube_live_runtime_state(text[])` 실행 권한도 부여합니다.
- 원본 트리거가 없으므로 명시적 갱신을 모르는 이전 API 이미지로 되돌리면 수명 모델이 갱신되지 않습니다.
  이미지만 되돌리는 rollback은 지원하지 않으며 복구는 forward-only입니다.
  정합성은 [API runbook](../runbooks/hololive-api.md#db-poolyoutube-plane-db-슬롯-지표)의 `live_runtime_state_drift.sql` 점검으로 확인합니다.
- 수동 검토 영수증은 READ COMMITTED 트랜잭션(psql 기본)에서 기록합니다. 기존 `BEGIN ISOLATION LEVEL SERIALIZABLE` 절차는 `live review requires read committed transaction`으로 거절됩니다.

## Observation storage and retention

- 채널 수치 통계·구독자 수 명령·통계 알림은 제거합니다. 채널 profile/photo, 방송·일정과 알림 구독은 유지합니다.
- 각 successful collection slot의 관측은 독립 저장합니다.
  payload만 kind/schema/canonical profile과 전체 32바이트 SHA-256으로 공유하며, JSONB의 PostgreSQL LZ4 압축을 사용합니다.
  identity와 외부 hex hash 계약은 바꾸지 않습니다.
- claim은 같은 SQL에서 payload를 조회합니다. 참조 누락·kind/schema 불일치·hash 손상은 오류이며 구 저장 경로로 되돌아가지 않습니다. GC는 참조가 없는 payload만 잠금 후 새 snapshot으로 확인하여 제한된 수만 삭제합니다.
- claim SQL은 due 행 중 replay epoch 이전 자동 claim과 시도 소진 행을 다른 선점 후보와 함께 잠그기만 합니다.
  DEAD_LETTER 여부와 사유(`replay_epoch_expired`가 `attempts_exhausted`보다 우선)는 `crates/youtube-observation/src/claim.rs`의 `terminal_code`가 정하고, 같은 claim 트랜잭션의 집합 UPDATE 한 번으로 claim 트랜잭션 시각·NULL 상세와 함께 기록합니다.
  claim 시점 DEAD_LETTER는 지표를 남기지 않습니다.
- application은 entity별 멱등·CANONICALIZED 결과를 한 INSERT로 저장하며 원본의 `ON DELETE CASCADE` 수명을 따릅니다.
  고아 유예·별도 감사 retention은 없습니다.
  provider/kind/subject/hash/effective clock은 원본에서 읽고 감사 행에 중복 저장하지 않습니다.
- 원본·live/content absence slot의 scope/evidence SHA-256은 32바이트 `bytea`로 저장합니다. publisher/claim/reducer 경계에서는 기존 소문자 hex 표현과 동일한 identity·dedup 비교를 유지합니다.
- 원본 retention은 큐·종료 근거, CURRENT/STAGING generation, ACTIVE 수집 lease, LIVE/UPCOMING 세션별 최신 application 근거와 pending-end 근거를 보호합니다.
- 원본 정리는 보호 판정 전에 최대 1,000개 ID를 materialize합니다.
  kind별 인덱스 후보 반환은 최대 1,000개(정책 최대 16개), 최초 보호 검사는 합계 최대 1,000개이며 삭제·최종 보호 재검사는 `batch_size`(최대 `MAX_RETENTION_BATCH_SIZE`=1,000, `crates/youtube-observation/src/retention.rs`) 이내입니다.
  이 상한은 물리 I/O·보호 함수 내부의 자식 조회량·FK 쓰기량·실행 시간의 상한이 아닙니다.
- `(received_at,id)` 진행 커서와 고정된 순회 상한을 DB singleton에 보존합니다.
  새 유입이 계속되어도 순회 끝에서 앞쪽을 재방문하고, 잠긴 후보는 건너뛴 뒤 다음 순회에서 다시 봅니다.
  모든 kind가 같은 시간/ID 순서를 공유하며 보호 해제·늦게 삽입된 앞쪽 원본도 재방문합니다.
  커서와 원본/application 삭제는 같은 transaction으로 확정·롤백하므로 재시작 때 처음부터 훑지 않습니다.
- DB 함수가 exclusive live 전역 잠금 → 커서 → 원본 잠금을 소유합니다.
  전부 보호된 창도 성공한 tick이며 payload·absence·checkpoint 정리는 계속 실행됩니다.
  앞 단계의 별도 commit 수량과 `backlog_known=false`(`crates/youtube-observation/src/retention.rs`)의 미확정 의미는 유지합니다.
  runtime·scraper는 커서 표에 직접 접근하지 않습니다.
- provenance·어휘 사전과 bytea 키 구조를 모르는 구 binary나 이전 migration runner를 같은 DB에 섞어 실행하지 않습니다.
  감사 표의 물리 공간 회수(`VACUUM FULL`)에는 별도 점검 창·백업·용량 확인이 필요하며 로컬 검증은 운영 DDL·배포 승인이 아닙니다.
- RETIRED projection 기본 보존은 2일이며 reasons+targets 합계를 batch 상한 이하로 제한하고 CURRENT/STAGING, lease 참조 generation을 보호합니다. 호출 timeout은 8초입니다.
- 공간 회수와 만료 원본의 복구 한계는 [API runbook](../runbooks/hololive-api.md#youtube-관측-저장-공간-회수)을 따릅니다. 소스 기본값 변경은 운영 TTL 적용 완료를 뜻하지 않습니다.
