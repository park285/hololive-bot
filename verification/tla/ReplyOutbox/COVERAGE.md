# 답장 outbox의 발송 펜싱·방 순서·자동 재발송 한도

같은 방 답장 2개, 발송 선점 3번, handoff 확인 선점 2번, 기본 최대 시도 2번, 운영자 재발송 허가 1번으로 두 경로를 따로 검사했습니다.
Iris 방은 접수·상태 조회와 재발송 한도를 확인합니다.
공식 카카오 방은 미발송이 확인됐거나 운영자가 새로 허가했을 때만 다시 발송할 수 있습니다.
결과를 확정하지 못한 발송과 회수한 발송은 `manual_review`에 보존합니다.

동기화 커밋: 57b482e34d32f06ac357deb5db58ce29ac6baca0

`ProbeIris`는 준비 확인이 필요한 후보를 발견하고 쓰기 트랜잭션을 끝내는 무변화 단계입니다.
`RT/readiness.rs`가 DB 밖에서 준비 상태를 확인한 뒤 `claim_step`은 쓰기 트랜잭션에서 방별 선두와 재발송 창을 다시 확인합니다. 유효한 성공 결과가 없는 확인 대기·실패 구간에는 두 후보 탐색 경로 모두 공식 방만 선택합니다. 성공 결과 갱신 중에는 기존 성공의 유효기간까지만 선점을 허용합니다.
SQLite 쓰기 대기 중 종료되면 트랜잭션 진입 시점과 실제 선점 직전에 두 발송 경로 모두 중단 여부를 확인합니다. `hololive/hololive-api/src/bot/runtime/tests/outbox_grants.rs`의 `shutdown_while_a_ready_claim_waits_for_sqlite_preserves_both_routes`가 Iris와 공식 카카오의 시도 횟수와 미사용 재발송 허가가 유지되는지 확인합니다. 같은 파일의 `expired_readiness_during_renewal_preserves_the_unused_grant`는 갱신 응답을 기다리다 이전 성공의 유효기간이 끝나면 Iris 답장을 선점하지 않고 허가도 소모하지 않는지 확인합니다.
임대·첫 시도·허가를 변경하는 전이와 상한은 동일합니다. 모델은 경로별 안전성을 검사하며 준비 시간이나 경로 간 진행성은 다루지 않습니다.
`D/tests/outbox_order.rs`와 `hololive/hololive-api/src/bot/runtime/tests/{outbox_readiness,outbox_grants}.rs`에서 혼합 대기열, 확인 중 취소·기한, 첫 재개 순서와 기존 허가 보존을 대조합니다.

 재발송 창 판정(`WindowClosed`)은 `reply_replay_window_closed.sql` 조각과 이를 각 SQL에 끼우는 `sql.rs`에, 허가 수를 더한 발송 결과 한도는 `classify_dispatch_failure`에 대응하며 두 파일도 seal로 봉인한다.
 handoff 판정표를 소유하는 `crates/store/src/iris/handoff.rs`도 봉인한다.

상태 확인 작업은 최대 32개를 실행합니다.
모두 찬 경우 절반이 끝나거나 첫 확인 간격이 지난 뒤 비어 있는 수만큼 다시 선점합니다.
실행 중인 조회의 다음 확인 시각 중 가장 이른 시각보다 앞선 행만 추가로 선점합니다.
조회가 끝나면 해당 시각을 제외하고, 가장 이른 시각이 달라지면 남은 자리를 다시 채웁니다.
한 행의 임시 점유가 만료된 경우에도 새 작업자가 인수하면 이전 작업자의 정산은 기존 시각·요청 ID·버전 검사로 거절됩니다.
추가 선점마다 DB 쓰기 기한을 새로 계산합니다.
Rust 시험에서는 시계 이동, 첫 쓰기 기한이 지난 뒤 33번째 요청의 진행, 알림 없이 한 자리가 빈 경우, 이전 확인이 끝나고 다른 확인이 남은 동안 새로운 방의 처리, 연속 알림과 완료의 순서를 확인합니다.
처리량과 스케줄링은 모델 밖입니다.


## 이미지 저장과 선점 경계

썸네일 다운로드와 디코딩을 합치는 캐시는 발송함에 넣기 전까지만 관여합니다.
캐시 대기자의 취소와 우선순위 변경은 발송함의 선점·재발송·정산을 바꾸지 않습니다.
이 경계는 `crates/bot-commands/src/render/tests/photos.rs`와 `hololive/hololive-api/src/bot/orchestration/tests/transport.rs`에서 확인합니다.

`D/migrations/0004_legacy_media_fields.sql`부터 구 이미지 필드가 남은 행은 종류와 무관하게 검사합니다.
구 본문을 변환하는 코드는 없으며 `media_count`가 비어 있는 행은 발송하지 않습니다.
선점 시 발견한 구 본문은 `ClaimSafetyReview`에 해당하며 발송 토큰과 재발송 허가를 소모하지 않습니다.
`D/tests/outbox_media.rs`에서 최초 시각과 감사 기록도 확인합니다.
공식 카카오 응답 안쪽의 이미지와 구 본문의 최상위 필드를 구분합니다.

`D/outbox/media.rs`와 `D/migrations/0002_reply_media.sql`은 답장과 이미지 순서를 한 트랜잭션에 기록합니다.
선점 직전 같은 쓰기 트랜잭션으로 본문 종류와 이미지 개수·순서·내용을 대조합니다.
`D/migrations/0003_release_reply_media.sql`은 본문이 지워진 행의 원본을 선언 개수와 무관하게 정리합니다.
원본 불일치는 해당 행만 `manual_review`로 바꾸고 DB 실패는 트랜잭션을 취소합니다.
모델은 Iris 후보의 원본 검사가 실패할 수 있는 분기를 `ClaimSafetyReview`에 포함합니다.
재시도, 결과 불명, 수동 검토, Iris 접수만으로는 이미지를 지우지 않습니다.
본문을 지우는 조건부 전이가 성공해야 트리거도 이미지를 지웁니다.
어떤 손상이 검토 분기를 선택하는지, 원본 내용과 해시는 TLC 상태에 포함되지 않으며 `D/tests/outbox_media.rs`에서 검증합니다.
선점·재발송·인계 상태의 경계와 모델 한도는 유지합니다.

## 실행

새 발송 토큰과 확인 번호는 종류별로 발급 순서에 따라 번호를 붙입니다.
두 번호 모두 처음 사용한 뒤 다시 미사용 상태가 되지 않습니다.
미사용 번호를 가리키는 요청이나 소유자가 없고, 발급 후에는 번호가 같은지만 비교합니다.
따라서 어느 실행도 첫 발급 순서로 번호를 바꿀 수 있습니다.
행 순서, 발급·회수·정산의 교차 순서와 횟수는 제한하지 않습니다.
이 정규화 없이도 Iris 경로는 생성 1,352,954,144개, 고유 235,188,439개, 깊이 27에서 통과했고 공식 카카오는 생성 5,125,573개, 고유 1,043,905개, 깊이 20에서 통과했습니다.
번호를 정규화하기 전과 후에 아래 일곱 변이가 각각 같은 규칙을 위반했습니다.

저장소 루트에서 실행한다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh tlc verification/tla/ReplyOutbox/ReplyOutbox.tla
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh tlc verification/tla/ReplyOutbox/ReplyOutbox.tla verification/tla/ReplyOutbox/ReplyOutboxOfficial.cfg
for m in verification/tla/ReplyOutbox/mutations/*.cfg; do
  TLC_WORKERS=2 bash scripts/ci/verify-tools.sh tlc verification/tla/ReplyOutbox/ReplyOutbox.tla "$m"
done
```

`TLC_WORKERS=4 bash scripts/ci/verify-tools.sh formal --require tla/ReplyOutbox --require tla/CollectionJobLease --require tla/AlarmDispatchClaim --require lean/SendUnitClaimAtomicity --require lean/HandoffSettleInjectivity --require lean/JSONNameOrder`는 두 설정과 `mutations/`의 일곱 설정을 실행합니다.
`tla2tools` 1.8.0으로 다음 결과를 얻었습니다.
모든 변이는 지정한 규칙을 위반해 종료 코드 12를 반환했습니다.

| 설정 | 생성 상태 | 고유 상태 | 깊이 | 남은 상태 | 종료 코드 |
|---|---:|---:|---:|---:|---:|
| `ReplyOutbox.cfg` (Iris) | 166,505,102 | 29,877,908 | 27 | 0 | 0 |
| `ReplyOutboxOfficial.cfg` (공식 카카오) | 1,094,664 | 226,301 | 20 | 0 | 0 |

## 규칙과 위반 시 피해

`AttemptsHaveOwner`는 각 행의 시도 수가 실제 발송 선점에 쓰인 토큰 수와 같은지 확인합니다. `ChargeReview`는 수동 검토도 시도로 계산해 이 규칙을 위반합니다.

| 규칙 | 보장하려는 내용과 피해 | 결과 |
|---|---|---|
| `TypeOK` | 변수 범위. | 통과 |
| `NoAutomaticOfficialReplay` | 공식 카카오 방에서 재시도 가능한 행은 직전 발송에서 미발송이 확인됐거나 직전 선점 때보다 허가 횟수가 늘어야 합니다. 이를 어기면 임차 만료나 결과 불명 뒤 같은 내용을 두 번 보낼 수 있습니다. | 통과 |
| `OfficialHasNoHandoff` | 공식 카카오 방은 Iris 요청 번호를 받거나 `accepted`로 들어가지 않습니다. | 통과 |
| `ClaimHolderKeepsRow` | 발송을 선점한 실행은 lease가 회수되거나 자기 정산을 마칠 때까지 행을 쥔다. 그동안 행은 `submitting`이고 claim 토큰은 그 실행의 것이다. 아니면 lease 회수 뒤 늦게 끝난 이전 실행이 새 실행의 행을 `accepted`나 종료 상태로 덮어 새 발송 결과를 잃는다. 관찰 변수 `holding`은 선점 때 참이 되고 그 행의 lease 회수와 그 실행의 정산 때 거짓이 된다. | 통과 |
| `HandoffVerdictMatchesIris` | handoff 확인이 행에 남긴 판정(완료 또는 실패)은 행이 지금 가리키는 Iris 요청의 상태와 같다. 아니면 재발송으로 새로 접수된 요청을 이전 요청의 상태로 판정해, 살아 있는 요청의 행을 다시 보내거나 `dead`로 끝내거나 `handoff_completed`로 닫는다. 관찰 변수 `verdict`는 판정이 행에 적용될 때 그 근거가 된 Iris 상태를 적고, 새 요청이 접수되면 지운다. | 통과 |
| `RoomOrder` | 같은 방에서 뒤 답장이 `submitting`이나 `accepted`이면, 앞 답장은 활성 상태(`pending`, `submitting`, `accepted`, `retryable_pre_dispatch`, `outcome_unknown`)가 아니다. 단, 운영자가 재발송을 허가한 앞 답장은 예외다. 아니면 답장이 방에서 순서가 바뀌어 보인다. `manual_review`는 운영자 보류라 뒤 답장을 막지 않는다(`docs/current/runbooks/hololive-api.md:319`). | 통과 |
| `AttemptsBounded` | 행의 시도 수는 최대 시도 수와 허가 수의 합을 넘지 않는다. 아니면 결과 불명 답장을 한도 없이 다시 보낸다. | 통과 |
| `NoAutomaticAttemptAfterHorizon` | 허가가 없는 행은 첫 시도에서 자동 재발송 시간 한도가 지난 뒤 시도 수가 늘지 않는다. 아니면 Iris가 `client_request_id` 중복을 더 이상 기억하지 않을 때 같은 답장이 두 번 전달될 수 있다. 관찰 변수 `attAtHorizon`은 한도가 지나는 순간의 시도 수다. | 통과 |
| `NoGrantedAttemptAfterCutoff` | 운영자가 허가한 행은 생성 후 144시간 cutoff가 지난 뒤 시도 수가 늘지 않는다. 허가한 행의 재발송 창은 자동 한도가 아니라 cutoff가 정한다(`docs/current/runbooks/hololive-api.md`의 grant-replay 절). 아니면 Iris 접수 기록 보존 기간(168시간) 밖에서 재발송해 두 번 전달될 수 있다. 관찰 변수 `attAtCutoff`는 허가한 행의 cutoff가 지나는 순간의 시도 수다. | 통과 |

## 코드와 모델의 대응

`D`는 `crates/bot-durability/src/durability`, `RT`는 `hololive/hololive-api/src/bot/runtime/durable`이다.
SQL은 `D/queries/`에 있다.
쓰기는 모두 `Store::write`의 `BEGIN IMMEDIATE` 트랜잭션 하나이며, 시각은 writer를 기다린 뒤 그 트랜잭션 안에서 읽는다.

`claim_step`은 후보가 없는 경우와 `ClaimSafetyReview`를 구분합니다.
수동 검토로 정확히 한 행을 바꾸면 워커는 발송 횟수를 늘리지 않고 다음 트랜잭션을 시작합니다.
갱신이 거부되면 트랜잭션을 취소하고 오류를 반환합니다.
공회전 대기 시간은 모델에서 다루지 않으며 두 경우의 처리 결과는 Rust 테스트로 확인합니다.

| 동작 | 한 단계에 해당하는 소스 지점 |
|---|---|
| `WindowClosed` | 재발송 창 판정을 모은 SQL 조각이다. 허가가 있으면 `created_at <= now - MANUAL_REPLAY_CUTOFF`, 없으면 `first_attempt_at <= now - automatic_replay_horizon`이다. 선점 안전 판정(`reply_safety_expired.sql`), lease 회수 후보와 재대기열, handoff 선점의 `replay_window_closed`가 같은 조각을 쓴다. |
| `Eligible` | `D/outbox/selection.rs`에서 발송 시각과 ID 순으로 읽는 `reply_outbox_claim_candidate.sql`과 활성 방의 최소 ID를 찾는 `reply_outbox_room_heads.sql`을 같은 시각으로 조회합니다. 첫 경로는 `reply_is_head.sql`로 후보의 ID가 해당 방의 첫 활성 ID인지 비교합니다. 두 번째 경로는 방과 ID 순으로 다음 방의 첫 활성 행을 찾아 그 상태와 예정 시각을 확인합니다. 활성·대기 상태 목록은 각각 `reply_active_statuses.sql`, `reply_due_statuses.sql`을 공유합니다. |
| `Claim`, `ClaimSafetyReview` | `D/outbox.rs`의 `claim_tx`에서 후보 선택부터 갱신까지 하나의 쓰기 트랜잭션으로 묶습니다. `reply_outbox_claim_policy.sql`에서 `reply_safety_expired.sql`과 `reply_official_unconfirmed.sql`로 한도 및 미확정 이력을 확인합니다. 원본 검사가 실패했거나 한도를 넘었거나 이전 버전이 공식 카카오의 미확정 발송을 다시 대기시켰다면 `reply_outbox_claim_safety_review.sql`로 수동 검토에 보냅니다. 나머지는 `reply_outbox_claim.sql`로 선점합니다. 판정과 갱신은 ID만 비교하므로 트랜잭션을 나눌 수 없습니다. |
| `Dispatch` | `RT/outbox.rs` `dispatch_claim`의 `dispatch_stored_reply`다. 트랜잭션 밖이다. 결과는 같은 파일의 `classify_dispatch_failure`·`classify_transport_error`·`retry_or_review`로 분류한다. 시간 초과와 종료 취소는 결과 불명이다. 모델의 결과 집합은 성공, 결과 불명, 저장 답장 오류, 재시도 가능 오류, 그 밖 오류다. `permanent_conflict`(`conflict`)는 그 밖 오류의 `dead`처럼 비활성 종료라 그 밖 오류로 묶었다. 결과 불명과 재시도 가능 오류의 시도 한도는 lease 회수·handoff 판정과 같은 `max_attempts + operator_replay_grants`다(`AttemptLimit`). `kakao:` 방의 행은 `dispatch_official`이 Iris 대신 공식 봇 API(callback 응답 또는 push)로 보내고 `classify_official`이 `handoff_completed`(전달 확인), 시도 한도 안의 미발송은 `retryable_pre_dispatch`, 거절은 `dead`, 결과 불명·시한 초과·발송 중 종료는 `manual_review`로 나눠 Iris 경로와 같은 `claim_token = ?2 AND status = 'submitting'` 정산(`write_settlement`, `D/outbox.rs` `SubmitStatus::Delivered`는 `reply_outbox_settle_terminal.sql`)으로 적는다. 모델의 `Official = TRUE`에서 `delivered`는 즉시 완료되며 `unknown`은 남은 시도 수와 관계없이 수동 검토로 갑니다. `retryable`은 발송 전 실패만 나타냅니다. |
| `SettleSubmit` | `RT/outbox.rs` `settle_claim`·`settle_accepted` → `D/outbox.rs` `settle_accepted` 또는 `settle`이다. 모두 `claim_token = ?2 AND status = 'submitting'`일 때만 바꾼다. 정산을 쓰지 못하면 임대 회수가 처리한다. SDK가 검증한 202만 `accepted`로 기록한다. 이전 요청이 대기·완료라면 `req`를 보존하고, 새 접수라면 실행 토큰을 요청 ID로 쓴다. 사유 없는 `CLIENT_REQUEST_ID_FAILED`만 재발급 대상이다. 같은 409의 `room_not_joined`는 `fatal`로 종료하며, 미인식 사유·잘못된 영수증·5xx는 `unknown`으로 분류한다. |
| `ReclaimExpired` | `D/outbox/reclaim.rs` `reclaim_expired`의 트랜잭션 하나다. `reply_outbox_reclaim_candidates.sql`로 lease가 지난 `submitting` 행을 고르고, Iris 방이고 시간·시도 한도 안이면 `reply_outbox_reclaim_requeue.sql`로 `pending`, 아니면 `reply_outbox_reclaim_review.sql`로 `manual_review`로 보낸다. 공식 카카오 방은 미발송을 증명할 수 없으므로 허가 이력과 관계없이 수동 검토로 갑니다. 한 행이라도 바뀌었으면 `Changed::ReplyReclaimSnapshot`으로 되돌린다. lease 만료는 처리 중 언제든 일어나게 두었다. |
| `HandoffClaim` | `D/outbox/handoff.rs` `claim_handoff_due`(`reply_outbox_handoff_claim.sql`)다. `accepted` 행의 `handoff_next_check_at`과 `row_version`을 올리고 그 값과 `iris_request_id`, 시도 수, 허가 수, 시간 한도 여부를 가져간다. 소프트 선점 시간이 지나면 다른 확인이 같은 행을 다시 선점할 수 있으므로 확인 2개가 겹칠 수 있다. |
| `HandoffSettle` | `RT/handoff.rs` `reconcile_one`이다. Iris `get_reply_status`는 트랜잭션 밖이고, `decide_handoff`는 선점 때 가져간 값과 조회 결과만 `crates/store/src/iris/handoff.rs`의 `decide`에 넘긴다. 판정표는 그 파일이 소유하고, `decide_handoff`는 시도 수·허가 수·`replay_window_closed`로 재시도 가능 여부를 계산한 뒤 판정을 행의 상태로 옮긴다. 그 뒤 `D/outbox/handoff.rs`의 `settle_handoff`(`reply_outbox_handoff_terminal.sql`, `_settle`, `_requeue`) 또는 `reschedule_handoff`(`reply_outbox_handoff_reschedule.sql`)가 id, `accepted`, `claim_token IS NULL`, `handoff_next_check_at`, `iris_request_id`, `row_version`이 모두 같을 때만 바꾼다. 모델의 `fresh` 표시는 `row_version`과 `handoff_next_check_at`을 함께 나타내며, 그 행에 다른 쓰기가 있으면 거짓이 된다. 확인 결과는 선점 때 가져간 요청의 Iris 상태(대기, 완료, 실패)나 조회 실패다. 404·요청 ID 불일치·영구 전송 오류·대기 시간 초과는 `manual_review`라 조회 실패로 묶었다. Iris 조회와 정산을 한 동작으로 합쳤으므로 조회 뒤 정산 전의 Iris 상태 변화는 따로 나누지 않는다. 완료와 실패는 끝 상태라 결과가 같다. `room_not_joined`는 시도 수와 관계없이 `dead`가 되는 비활성 종료라 모델에 넣지 않았다. 그래서 시도 한도 전의 `accepted` → `dead`는 탐색하지 않는다. |
| `IrisFinishes` | Iris가 접수한 답장을 처리해 그 요청이 완료나 실패가 되는 시점이다. 한 번만 일어나고 되돌아가지 않는다. |
| `GrantReplay` | `D/outbox/operator.rs` `Store::grant_manual_replay`에서 `reply_outbox_operator_target.sql`로 검토 상태·생성 시각·기존 허가 수를 읽고 `reply_outbox_replay_grant.sql`과 감사 기록을 함께 반영합니다. 공급자 표시는 별도 폐기 검증용이며 허가 전이에는 관여하지 않습니다. 코드는 cutoff 뒤 허가를 거부하지만 모델은 허가를 언제든 허용해 더 넓게 본다. 폐기(`discard_manual_review`)는 `manual_review`처럼 비활성 상태라 위 규칙에 영향이 없고 허가 가능성만 없애므로 뺐다. |
| `HorizonPasses` | 시간이 흘러 `first_attempt_at <= now - automatic_replay_horizon`이 참이 되는 시점이다. 첫 시도 뒤 언제든 한 번 일어난다. |
| `CutoffPasses` | 시간이 흘러 `created_at <= now - MANUAL_REPLAY_CUTOFF`가 참이 되는 시점이다. cutoff는 허가한 행의 창만 바꾸므로 허가 뒤 언제든 한 번 일어나게 둔다. 허가보다 cutoff가 먼저 지나는 실행은 허가 직후 cutoff가 지나는 실행과 같은 상태를 거친다. 자동 한도는 첫 시도부터 재므로 cutoff와 어느 쪽이 먼저 지날지 정해져 있지 않다. 기본값 144시간에서는 cutoff가 먼저이며 그 뒤의 자동 재발송은 정상이다. |

### 모델 전이를 바꾸지 않은 소스 변경

공식 카카오 답장과 공지는 전송 성공이 한 건 이상인 전체 성공 영수증만 `delivered`로 분류한다. 전체 0건·성공 0건인 영수증은 부분 성공과 마찬가지로 재시도하지 않는 `dead`다.
`bot/runtime/tests.rs`에서 실제 SDK로 영수증을 해석하고, 콜백과 공지의 발송 횟수와 최종 행을 확인한다. 성공과 오류 건수의 합이 전체 건수와 다른 경우는 0건 영수증과 달리 `manual_review`에 원문을 남긴다. 영수증의 개수 해석은 모델 밖이다.

- `RT/outbox.rs`: 접수된 답장이 도달할 수 없던 실패 분류 분기와 중복된 결과 불명 분기를 없앴습니다. 발송 결과별 정산 상태는 같습니다.
- `RT/handoff.rs`: 자체 판정표 대신 `crates/store/src/iris/handoff.rs`의 `decide`를 씁니다. 재발급 세대는 발송 쪽이 관리하므로 0을 넘기고, 시도 한도는 이전처럼 행의 시도 수와 허가 수로 계산합니다. 상태와 오류 코드는 같습니다.
- `D/outbox.rs`: 이미지를 분리하기 전에 끝난 답장의 해시를 본문에서 다시 계산해 비교하던 분기를 없앴습니다. 같은 답장을 다시 넣으면 `PayloadDiverged`로 거절하고 행을 바꾸지 않습니다. 삽입과 내용 불일치 분류는 모델 밖입니다.
- `crates/bot-durability/src/durability.rs`: `Store::open`에서 구 본문을 변환하던 단계를 없앴습니다. 남은 구 본문은 선점할 때 `ClaimSafetyReview`로 보류합니다.
- `D/queries/reply_outbox_claim_policy.sql`: 변환한 행의 별도 해시(`migrated_media_hash`)를 읽지 않습니다. `media_count`가 비어 있는 행은 종류와 무관하게 보류합니다.
- `D/sql.rs`: 새 inbox 소유자가 이전 소유자의 끝나지 않은 명령을 `outcome_unknown`으로 닫는 문장을 추가했습니다. 이 문장은 `bot_command_executions`만 바꾸며 답장 outbox에는 접근하지 않습니다.

## 검출력 확인

`mutations/`의 설정은 `Mutation` 상수로 모델의 경계 하나를 끄며 `verify-tools.sh formal`이 매번 실행한다.

| 설정 | 끈 경계 | 위반 규칙 |
|---|---|---|
| `ChargeReview` | 선점 없이 수동 검토로 넘긴 행의 시도 수도 증가시킵니다. | `AttemptsHaveOwner` |
| `GrantUsesHorizon` | 허가한 행의 재발송 창을 cutoff 대신 자동 한도로 판정한다. | `NoGrantedAttemptAfterCutoff` |
| `SettleWithoutToken` | 발송 정산에서 `claim_token` 비교를 뺀다. | `ClaimHolderKeepsRow` |
| `StaleHandoffVerdict` | handoff 정산에서 `row_version`·`handoff_next_check_at`과 `iris_request_id` 비교를 함께 뺀다. | `HandoffVerdictMatchesIris` |
| `IgnoreRoomOrder` | 앞 답장 차단을 뺀다. | `RoomOrder` |
| `RequeueOfficialExpiry` | 공식 카카오 방에서 임차 만료를 자동 재발송 대상으로 되돌립니다. 선점 → 임차 회수만으로 위반합니다. | `NoAutomaticOfficialReplay` |
| `RetryOfficialUnknown` | 공식 카카오 방에서 발송 결과 불명을 재시도 가능한 상태로 정산합니다. 선점 → 발송 결과 불명 → 정산에서 위반합니다. | `NoAutomaticOfficialReplay` |

아래 변이는 이전 모델의 저장소 밖 사본에 넣었던 기록이다.

| 규칙 | 망가뜨린 경계 | 관찰한 결과 |
|---|---|---|
| `ClaimHolderKeepsRow` | 발송 정산 SQL에서 `claim_token = ?2`를 뺀다. | 선점(t1) → lease 회수 → 선점(t2) → t1의 발송 결과가 t2가 쥔 행을 정산. 깊이 6, 종료 12. |
| `ClaimHolderKeepsRow` | `reply_outbox_claim_candidate.sql`이 `submitting` 행도 후보로 고른다. | 선점(t1) → 같은 행을 t2가 선점. 깊이 3, 종료 12. |
| `HandoffVerdictMatchesIris` | handoff 정산 조건에서 `row_version`·`handoff_next_check_at`과 `iris_request_id`를 모두 뺀다. | 접수(요청 1) → Iris에서 요청 1 실패 → 확인 1·2 선점 → 확인 2가 재시도로 돌림 → 선점(t2) → 새 ID(요청 2)로 접수 → 확인 1이 요청 1의 실패로 요청 2의 행을 재시도로. 깊이 12, 종료 12. 둘 중 하나만 빼면 남은 쪽이 막아 통과했다(`iris_request_id`만 빼면 생성 상태 33,791,578개, `row_version`만 빼면 43,126,270개, 둘 다 종료 0). 두 펜스가 겹쳐 지키는 구조다. |
| `RoomOrder` | `reply_ready_relation.sql`의 앞 행 차단 상태에서 `accepted`를 뺀다. | 앞 답장 접수 → 뒤 답장 선점. 깊이 5, 종료 12. |
| `AttemptsBounded` | 선점 안전 한도에서 시도 수 조건을 뺀다. | 혼자서는 통과했다(생성 상태 33,791,578개, 종료 0). 시도 한도에 닿은 행은 발송 결과 분류, lease 회수, handoff 판정이 모두 준비 상태로 돌려보내지 않기 때문이다. lease 회수의 시도 조건도 함께 빼면 선점 → 회수 → 선점 → 회수 → 선점으로 시도 3이 됐다(깊이 6, 종료 12). |
| `NoAttemptAfterHorizon`(현 `NoAutomaticAttemptAfterHorizon`) | 선점 안전 한도에서 시간 조건을 뺀다. | 선점 → lease 회수 → 시간 한도 경과 → 다시 선점. 깊이 5, 종료 12. |

## 범위와 한계

- 발송 시각 순으로 한 묶음을 검사할 때마다 활성 방 한 곳의 선두를 확인합니다.
  묶음 크기는 앞서 확인한 방 수를 4로 나눈 몫을 16~128로 제한한 값입니다.
  시각 순 탐색에서 첫 유효 행을 찾으면 바로 선택합니다.
  모든 방을 먼저 확인하면 유효한 선두 중 `(available_at, id)`가 가장 작은 행을 선택합니다.
  두 경로 모두 유효한 행이 없으면 선점하지 않습니다.
  교대로 읽는 간격은 탐색 비용에만 영향을 줍니다.
  실제 선택 순서와 작업량은 `D/tests/outbox_order.rs`에서 별도의 기준 쿼리 및 SQLite 명령 수와 대조합니다.
- `RT/retry.rs`의 알림은 다음 조회를 앞당깁니다. 타이머가 부족하거나 런타임이 재시작해도 발송 예정 시각은 원장에 남고 주기 조회가 이어집니다. 타이머와 조회 간격은 모델에 포함하지 않습니다.
- 방 하나, 답장 2개, 발송 선점 3번, 확인 선점 2번, 최대 시도 2, 허가 1번이다. 실제 시간, 백오프, 배치 크기, 다른 방과의 `available_at` 순서는 추상화했다.
- 같은 답장이 Iris에서 두 번 전달되지 않는 것은 Iris의 `client_request_id` 접수 기록이 막는다(Iris `verification/tla/ReplyAdmission`).
  이 모델은 그 중복 제거를 가정하고 hololive 쪽의 선점·정산·판정만 검사한다.
  재발송 창이 그 기록의 보존 기간 안에 있다는 시간 조건 자체는 모델 밖이다.
  cutoff는 `created_at`부터 144시간이라 Iris 보존 168시간 안이고, 자동 한도는 설정 검증(`hololive/hololive-api/src/config/worker_profile.rs`)이 `iris_client::REPLY_AUTOMATIC_REPLAY_HORIZON`(144시간) 이하로 막는다.
  시험용 프로필 값은 518,400,000ms(144시간)이다(`hololive/hololive-api/src/config/testdata/stack-worker-profile-api.json:48`).
- Iris 쪽은 행이 적은 요청 ID마다 대기에서 완료나 실패로 한 번 바뀌는 상태만 둔다.
  lease를 잃은 실행의 발송을 Iris가 접수했더라도 행에 적히지 않으면 모델에는 없다.
  같은 `client_request_id`라 다음 접수가 그 요청의 ID를 받을 수 있지만, 그 요청도 대기에서 시작하므로 규칙 판정은 같다.
  Iris가 `sending`·`outcome_unknown`으로 돌려주는 미확정 충돌은 발송 결과 불명으로 묶인다.
  SDK의 실제 응답 해석은 모델 밖이다. `bot/runtime/tests/outbox_readiness.rs`의 `replayed_failure_never_reissues_an_absent_room_or_an_unrecognized_reason`은 같은 ID에 대한 409를 SDK로 읽어 재발급 없이 방 미참여는 `dead`, 미인식 사유는 본문을 유지한 `outcome_unknown`으로 기록하는지 검사한다.
- 앞 답장이 재발송 허가로 다시 활성이 되면 뒤 답장과 동시에 처리될 수 있다. 운영자가 순서보다 전달을 고른 결과라 `RoomOrder`의 예외로 둔다.
- 삽입과 내용 불일치 분류, 정리·보존, 준비 대기열 통계, 수동 검토 목록은 모델에 없다.
- 수동 검토의 공급자·발송 형태 조회는 읽기 전용입니다.
  공식 카카오 행에 Iris 상태를 근거로 폐기하려는 요청을 거절하는 동작과 폐기 증거 보존은 `bot/durableadmin/tests.rs`에서 검사합니다.
  모델에서 `manual_review`와 `discarded`는 모두 발송을 막지 않는 비활성 상태입니다.
- 모델은 신규 행부터 시작합니다.
  이전 버전에서 회수한 `pending`과 `outcome_unknown` 선점 차단, 운영자가 허가한 행과 이미 사용한 허가의 구별은 `D/tests/outbox_replay.rs`에서 SQLite로 확인합니다.
  공식 카카오에서 실제로 몇 번 전달됐는지, 운영자의 판단이 맞는지는 검사하지 않습니다.
- 위 파일이 바뀌면 각 동작의 트랜잭션 경계와 SQL 조건을 다시 확인한다. 기본 설정의 통과와 위 변이의 위반을 다시 확인한 뒤에만 동기화 커밋을 옮긴다.
