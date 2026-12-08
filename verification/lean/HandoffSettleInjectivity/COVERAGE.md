# YouTube handoff 정산 사후 확인 단사성 증명

`CommitUnknown` 뒤 DB 행을 다시 읽어 내 시도가 어떤 정산으로 끝났는지 사후 판정하는 `closed_by` / `confirms`가 `handoff_settled_action`과 `handoff_settled_claim_xid`를 함께 확인할 때에만 실제 정산 결과와 1:1(단사)로 대응함을 Lean 4로 증명한다.

## 대상과 대응

대상: `hololive/hololive-alarm-worker/src/youtube/store/handoff/settle.rs`, `youtube/store/complete.rs`, `youtube/queries/handoff_{admit,complete,request_close,request_reissue,reschedule,request_state}.sql`, 마이그레이션 `019_epoch4_handoff_settlement_proof.sql`.

| 코드 계약 | `HandoffSettleInjectivity.lean`의 정리 |
| --- | --- |
| 각 정산 분기(`complete`, `reissue`, `exhaust`, `quarantine`, `pauseRoom`, `closed`)의 DB 투영과 사후 확인 일치 | `confirms_sound_self`: 임의의 `(action, c, t)`에 대해 `confirms action c (project action c t) = true`. |
| 사후 확인 성공 시 기대 액션·세대·클레임 XID(비재발급 시 Iris 요청 ID 포함) 유일 복원 | `confirms_injective`: `confirms expected c1 (project actual c2 t) = true`이면 `expected = actual`, `c1.generation = c2.generation`, `c1.claimXid = c2.claimXid`이고 `actual ≠ .reissue`일 때 `c1.irisRequestId = c2.irisRequestId`. |
| 새 접수(`admit`) 시 이전 정산 증적 초기화 | `admit_clears_confirmation`: `confirms expected c (admit irisId gen nextCheck) = false`. |
| 기존 `legacyClosedBy`(액션·XID 미비교) 충돌 반례 | `legacy_closed_by_collides`: 서로 다른 `claimXid`를 가진 `c1`, `c2`가 `.pauseRoom` 투영에서 모두 `legacyClosedBy = true`로 충돌함을 보인다. |

## 가정과 제외 범위

- SQL `handoff_{request_close,request_reissue,complete,reschedule}.sql`이 단일 트랜잭션에서 `handoff_settled_action`과 `handoff_settled_claim_xid`를 기록하고 `handoff_admit.sql`이 이를 `NULL`로 초기화한다고 가정한다(실제 PostgreSQL 시험 `settle_unknown_requires_matching_action_and_claim_xid`로 확인).
- 비재발급 정산의 세부 내부 전이와 동시 워커 인터리빙은 범위 밖이다.
- `complete.rs`의 `confirm_sent`는 커밋 불명 뒤 같은 요청·세대, 또는 그 요청에서 재발급된 다음 세대(`iris_request_id`가 없음)에 정산 표식이 있으면 admission이 커밋된 것으로 본다(`settled_after`). 이 판정은 `admit_clears_confirmation`(admission이 표식을 지움)과 세대가 줄지 않는다는 SQL 성질에 기대며, 세대 단조성 자체는 이 증명이 다루지 않는다. 커밋 불명 뒤 정산이 먼저 끝난 경우는 PostgreSQL 시험 `a_completion_settled_by_a_later_handoff_check_is_still_confirmed`(`youtube/store/tests/handoff.rs`)가 확인한다.

## 반증 실험

저장소 밖 복사본(`/tmp`)에서 `closedBy` 본문의 `decide (s.settledAction = some expected) &&` 한 줄을 제거하고 `lake build --wfail`를 실행했다. `HandoffSettleInjectivity.lean:96`의 `confirms_injective`가 서로 다른 `HandoffAction` 쌍(`.exhaust` vs `.reissue` 등)에서 반례로 막히며 종료 코드 **1**로 실패했다. 원본은 종료 코드 **0**이다.

## 실행

`hololive-bot` 작업 트리 루트에서 실행한다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal
```

고정 Lean `v4.36.0`에서 `lake build --wfail` 및 `lean-axiom-audit` 종료 코드 **0**(`121 declarations, axioms limited to propext, Classical.choice, Quot.sound`).

동기화 커밋: 미커밋 (기준 d46024e06eeff4dfac9b6cf179c13b454dbe6030 위 작업 트리)
