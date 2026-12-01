# 답장 outbox의 발송 펜싱·방 순서·자동 재발송 한도

**결과:** 같은 방의 답장 2개, 발송 선점 3번, handoff 확인 선점 2번, 최대 시도 2, 운영자 재발송 허가 1번에서 다섯 규칙이 모두 통과했다. lease 회수, 결과 불명, 재시도, handoff 확인, 운영자 재발송이 섞여도 이전 선점의 정산과 이전 확인의 판정은 행을 바꾸지 못한다. 같은 방의 앞 답장이 아직 처리 중이면 뒤 답장은 발송되지 않는다. 자동 재발송은 시도 한도와 시간 한도 안에서만 일어난다.

동기화 커밋: fd0bed001127a8d4f2e75aa8fa1560ae30e9021f

## 실행

저장소 루트에서 실행한다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh tlc verification/tla/ReplyOutbox/ReplyOutbox.tla
```

`TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal`도 이 모델을 실행한다. 고정 `tla2tools` 1.7.4(TLC 2.19)와 작업자 2개로 생성 상태 15,193,627개, 고유 상태 3,170,926개, 깊이 22, 남은 상태 0개, 종료 코드 0이었다. 약 30초 걸린다.

## 규칙과 위반 시 피해

| 규칙 | 보장하려는 내용과 피해 | 결과 |
|---|---|---|
| `TypeOK` | 변수 범위. | 통과 |
| `SubmitSettlementFenced` | 발송 정산은 행의 현재 claim 토큰을 가진 실행만 적용한다. 아니면 lease 회수 뒤 늦게 끝난 이전 실행이 새 실행의 행을 `accepted`나 종료 상태로 덮어, 새 발송 결과를 잃거나 다른 요청의 Iris ID를 기록한다. | 통과 |
| `HandoffSettlementFenced` | handoff 확인의 판정은 확인을 선점할 때 본 Iris 요청에만 적용된다. 아니면 재발송으로 새로 접수된 요청을 이전 요청의 상태로 `handoff_completed`, `dead`, `retryable_pre_dispatch`로 바꾼다. 관찰 변수 `staleCheck`는 적용 시점의 `iris_request_id`가 선점 때와 다를 때 참이 된다. | 통과 |
| `RoomOrder` | 같은 방에서 뒤 답장이 `submitting`이나 `accepted`이면, 앞 답장은 활성 상태(`pending`, `submitting`, `accepted`, `retryable_pre_dispatch`, `outcome_unknown`)가 아니다. 단, 운영자가 재발송을 허가한 앞 답장은 예외다. 아니면 답장이 방에서 순서가 바뀌어 보인다. `manual_review`는 운영자 보류라 뒤 답장을 막지 않는다(`docs/current/runbooks/hololive-api.md:318`). | 통과 |
| `AttemptsBounded` | 행의 시도 수는 최대 시도 수와 허가 수의 합을 넘지 않는다. 아니면 결과 불명 답장을 한도 없이 다시 보낸다. | 통과 |
| `NoClaimAfterHorizon` | 첫 시도에서 자동 재발송 시간 한도가 지난 행은 다시 선점되지 않는다. 아니면 Iris가 `client_request_id` 중복을 더 이상 기억하지 않을 때 같은 답장이 두 번 전달될 수 있다. | 통과 |

## 코드와 모델의 대응

`D`는 `hololive/hololive-api/internal/planes/bot/internal/durability`, `RT`는 `hololive/hololive-api/internal/planes/bot/runtime`이다. SQL은 `D/queries/`에 있다. 쓰기는 모두 `Store.write` 트랜잭션 하나다.

| 동작 | 한 단계에 해당하는 소스 지점 |
|---|---|
| `Claim`, `ClaimSafetyReview` | `D/reply_outbox_repository.go` `Claim`의 트랜잭션 하나다. `reply_outbox_claim_candidate.sql`(`reply_ready_relation.sql`, `reply_safety_expired.sql`)로 후보를 고른 뒤, 안전 한도가 지났으면 `reply_outbox_claim_safety_review.sql`로 `manual_review`, 아니면 `reply_outbox_claim.sql`로 선점한다. `reply_outbox_claim.sql`은 `WHERE id = ?1`만 보므로 후보 선택과 같은 트랜잭션이어야 한다. `available_at`은 추상화해 준비된 행은 언제든 선점할 수 있게 둔다. |
| `Dispatch` | `RT/durable_reply_dispatch.go` `dispatchOutboxClaim`의 `transport.DispatchStoredReply`다. 트랜잭션 밖이다. 결과는 `RT/durable_outbox_policy.go` `replyOutboxSettlementStatusWithMaxAttempts`로 분류한다. 모델의 결과 집합은 성공, 결과 불명, 저장 답장 오류, 재시도 가능 오류, 그 밖 오류다. `permanent_conflict`는 `dead`와 같은 종료 상태로 묶었다. |
| `SettleSubmit` | `RT/durable_reply_dispatch.go` `settleOutboxDispatch` → `SettleAccepted`(`reply_outbox_settle_accepted.sql`) 또는 `Settle`(`reply_outbox_settle.sql`, `_retry`, `_terminal`)이다. 모두 `claim_token = ?2 AND status = 'submitting'`일 때만 바꾼다. |
| `ReclaimExpired` | `D/reply_outbox_reclaim.go` `ReclaimExpired`의 트랜잭션 하나다. `reply_outbox_reclaim_candidates.sql`로 lease가 지난 `submitting` 행을 고르고, 시간·시도 한도 안이면 `reply_outbox_reclaim_requeue.sql`로 `pending`, 아니면 `reply_outbox_reclaim_review.sql`로 `manual_review`로 보낸다. 한 행이라도 바뀌었으면 `errReplyReclaimSnapshotChanged`로 되돌린다. lease 만료는 처리 중 언제든 일어나게 두었다. |
| `HandoffClaim` | `D/reply_outbox_handoff.go` `ClaimHandoffDue`(`reply_outbox_handoff_claim.sql`)다. `accepted` 행의 `handoff_next_check_at`과 `row_version`을 올리고 그 값과 `iris_request_id`, 시도 수, 허가 수, 시간 한도 여부를 가져간다. 소프트 선점 시간이 지나면 다른 확인이 같은 행을 다시 선점할 수 있으므로 확인 2개가 겹칠 수 있다. |
| `HandoffSettle` | `RT/durable_reply_handoff.go` `reconcileReplyHandoff`다. Iris `GetReplyStatus`는 트랜잭션 밖이고, `decideReplyHandoff`는 선점 때 가져간 값만 쓴다. 그 뒤 `SettleHandoff`(`reply_outbox_handoff_terminal.sql`, `_settle`, `_requeue`) 또는 `RescheduleHandoff`(`reply_outbox_handoff_reschedule.sql`)가 id, `accepted`, `claim_token IS NULL`, `handoff_next_check_at`, `iris_request_id`, `row_version`이 모두 같을 때만 바꾼다. 모델의 `fresh` 표시는 `row_version`과 `handoff_next_check_at`을 함께 나타내며, 그 행에 다른 쓰기가 있으면 거짓이 된다. Iris 상태 집합은 완료, 실패, 대기, 그 밖이다. `room_not_joined`는 재시도 없는 실패와 같은 `dead`라 실패로 묶었고, 404·요청 ID 불일치·대기 시간 초과는 `manual_review`라 그 밖으로 묶었다. |
| `GrantReplay` | `D/reply_outbox_operator.go` `GrantManualReplay`(`reply_outbox_replay_grant.sql`, 감사 기록 포함)다. 생성 후 144시간 제한(`ManualReplayCutoff`)은 허가를 막기만 하므로 모델은 허가를 언제든 허용해 더 넓게 본다. 폐기(`DiscardManualReview`)는 `manual_review`처럼 비활성 상태라 위 규칙에 영향이 없고 허가 가능성만 없애므로 뺐다. |
| `HorizonPasses` | 시간이 흘러 `first_attempt_at <= now - automatic_replay_horizon`이 참이 되는 시점이다. 첫 시도 뒤 언제든 한 번 일어난다. |

## 검출력 확인

아래 변이는 저장소 밖 사본에 넣었다. 변이 없는 원본은 위 결과대로 통과했다.

| 규칙 | 망가뜨린 경계 | 관찰한 결과 |
|---|---|---|
| `SubmitSettlementFenced` | 발송 정산 SQL에서 `claim_token = ?2`를 뺀다. | 선점(t1) → lease 회수 → 선점(t2) → t1 결과로 t2의 행을 정산. 깊이 6, 종료 12. |
| `HandoffSettlementFenced` | handoff 정산 조건에서 `row_version`·`handoff_next_check_at`과 `iris_request_id`를 모두 뺀다. | 접수(t1) → 확인 1·2 선점 → 확인 2가 재발송 대기로 돌림 → 선점(t2) → 다시 접수 → 확인 1이 t1의 상태로 t2의 요청을 판정. 깊이 11, 종료 12. 둘 중 하나만 빼면 남은 쪽이 막아 통과했다. 두 펜스가 겹쳐 지키는 구조다. |
| `RoomOrder` | `reply_ready_relation.sql`의 앞 행 차단 상태에서 `accepted`를 뺀다. | 앞 답장 접수 → 뒤 답장 선점. 깊이 5, 종료 12. |
| `AttemptsBounded` | 선점 안전 한도에서 시도 수 조건을 뺀다. | 혼자서는 통과했다. 시도 한도에 닿은 행은 발송 결과 분류, lease 회수, handoff 판정이 모두 준비 상태로 돌려보내지 않기 때문이다. lease 회수의 시도 조건도 함께 빼면 선점 → 회수 → 선점 → 회수 → 선점으로 시도 3이 됐다(깊이 6, 종료 12). 결과 불명 분류의 시도 조건을 함께 빼도 깊이 7에서 종료 12였다. |
| `NoClaimAfterHorizon` | 선점 안전 한도에서 시간 조건을 뺀다. | 선점 → lease 회수 → 시간 한도 경과 → 다시 선점. 깊이 5, 종료 12. |

## 범위와 한계

- 방 하나, 답장 2개, 발송 선점 3번, 확인 선점 2번, 최대 시도 2, 허가 1번이다. 실제 시간, 백오프, 배치 크기, 다른 방과의 `available_at` 순서는 추상화했다.
- 같은 답장이 Iris에서 두 번 전달되지 않는 것은 Iris의 `client_request_id` 접수 기록이 막는다(Iris `verification/tla/ReplyAdmission`). 이 모델은 그 중복 제거를 가정하고 hololive 쪽의 선점·정산·판정만 검사한다. 자동 재발송과 운영자 재발송이 그 기록의 보존 기간 안에 끝나야 한다는 시간 조건은 모델 밖이다. 설정 검증(`hololive/hololive-api/internal/config/api_worker_profile.go:100-101`)은 웹훅 inbox 보존 기간이 `iris.ReplyAdmissionRetention`보다 길도록 검사하지만, `bot_reply_outbox.automatic_replay_horizon_ms`와 claim lease를 같은 값과 비교하는 검사는 찾지 못했다. 시험용 프로필 값은 518,400,000ms(144시간)이다(`internal/config/configtest/testdata/stack-worker-profile-api.json:48`).
- 앞 답장이 재발송 허가로 다시 활성이 되면 뒤 답장과 동시에 처리될 수 있다. 운영자가 순서보다 전달을 고른 결과라 `RoomOrder`의 예외로 둔다.
- 삽입과 내용 불일치 분류, 정리·보존, 준비 대기열 통계, 수동 검토 목록은 모델에 없다.
- 위 파일이 바뀌면 각 동작의 트랜잭션 경계와 SQL 조건을 다시 확인한다. 기본 설정의 통과와 위 변이의 위반을 다시 확인한 뒤에만 동기화 커밋을 옮긴다.
