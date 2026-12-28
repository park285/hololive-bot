# YouTube handoff 정산 사후 확인 단사성 증명

`CommitUnknown` 뒤 DB 행을 다시 읽어 내 시도가 어떤 정산으로 끝났는지 사후 판정하는 `closed_by` / `confirms`가 `handoff_settled_action`과 `handoff_settled_claim_xid`를 함께 확인할 때에만 정산 종류와 세대, 클레임 XID를 구분함을 Lean 4로 증명한다.

## 대상과 대응

대상: `crates/alarm-youtube/src/youtube/store/handoff.rs`, `youtube/store/handoff/settle.rs`, `youtube/store/complete.rs`, `youtube/queries/handoff_{admit,request_lock,request_close,request_reissue,reschedule,request_state}.sql`, 마이그레이션 `001_schema_epoch5_baseline.sql`의 `handoff_settled_action`·`handoff_settled_claim_xid` 열과 `chk_youtube_send_request_handoff_settled` 제약(epoch-4 019에서 추가한 정의와 같으며 기존 DB는 019를 실행했다).

| 코드 계약 | `HandoffSettleInjectivity.lean`의 정리 |
| --- | --- |
| 각 정산 분기(`complete`, `reissue`, `exhaust`, `quarantine`, `pauseRoom`, `closed`)의 DB 투영과 사후 확인 일치 | `confirms_sound_self`: 임의의 `(action, c, t)`에 대해 `confirms action c (project action c t) = true`. |
| 사후 확인 성공 시 기대 액션·세대·클레임 XID(비재발급 시 Iris 요청 ID 포함) 유일 복원 | `confirms_injective`: `confirms expected c1 (project actual c2 t) = true`이면 `expected = actual`, `c1.generation = c2.generation`, `c1.claimXid = c2.claimXid`이고 `actual ≠ .reissue`일 때 `c1.irisRequestId = c2.irisRequestId`. |
| 임의의 조회 행에서 확인 성공의 필요충분조건 | `confirms_iff_project`는 일치하는 정산 시각이 존재하고 행의 여섯 필드가 그 정산 투영과 같을 때만 성공함을 보인다. 재발급은 시각과 이전 요청 ID를 지우므로 두 값의 유일성을 주장하지 않는다. |
| 접수 커밋 불명 뒤 다른 워커가 먼저 정산한 경우 | `settled_after_project`는 같은 세대와 요청 ID, 재발급이면 이전 세대의 일치를 검사한다. `admit_not_settled`는 아직 정산하지 않은 새 접수를 배제한다. |
| 새 접수(`admit`) 시 이전 정산 증적 초기화 | `admit_clears_confirmation`: `confirms expected c (admit irisId gen nextCheck) = false`. |
| 기존 `legacyClosedBy`(액션·XID 미비교) 충돌 반례 | `legacy_closed_by_collides`: 서로 다른 `claimXid`를 가진 `c1`, `c2`가 `.pauseRoom` 투영에서 모두 `legacyClosedBy = true`로 충돌함을 보인다. |

## 가정과 제외 범위

- `handoff_room_pause.sql`은 인계 정산과 접수 응답 유실 후의 409 방 미참여 처리가 공유한다. 전자의 정산 액션·세대·XID 기록은 그대로다. 후자는 인계 선점 없이 `SENDING` 소유권을 검사하는 별도 실패 트랜잭션이므로 이 증명의 대상이 아니다. `a_room_failure_after_lost_admission_never_splits_or_revives_the_group`이 방 중지와 재개 후 재전송 금지를 검사한다.

- `settle_body`는 요청을 잠그고 발송 구성원과 원장을 확인한다. `handoff_request_close.sql`은 완료에 `complete`, 소유권 불일치에 `closed`, 실패에는 해당 동작을 쓴다. `handoff_request_reissue.sql`은 `reissue`를 쓴다. 모두 같은 트랜잭션에서 선점 XID를 기록한다. `handoff_admit.sql`과 정상 `handoff_reschedule.sql`은 두 표식을 지운다.
- `closed`는 전이 없이 확인을 끝냈다는 증거다. 같은 선점으로 어떤 호출이 닫았는지는 증명하지 않는다. `check_closed_proof`와 `settle_unknown_requires_matching_action_and_claim_xid`가 실제 PostgreSQL에서 `closed`와 실패 적용을 구별한다. 행 잠금 순서와 발송 소유권 판정은 Lean의 증명 대상이 아니다.
- `handoff_request_state.sql`은 먼저 쓰던 트랜잭션이 끝나야 요청의 현재 상태를 읽는다. 접수 증거가 필요한 `read_sent`는 원장까지 확인할 때 같은 요청 잠금을 유지한다. `unknown_commit_waits_for_the_original_request_writer_before_reporting_pre_state`와 `sent_confirmation_holds_the_request_until_ledger_readback_finishes`에서 이 전제를 검사한다. 통신 단절 자체를 재현한 시험은 아니다.
- `transition_apply_rows.sql`은 모든 대상 행을 갱신한 경우에만 커밋 단계로 넘어간다. 커밋 응답이 불명일 때는 `transition_wait_writer.sql`로 그중 한 행의 잠금을 기다린다. 이 문장이 끝나면 잠금을 놓고 `transition_read_rows.sql`의 새 스냅샷으로 전체를 판정한다. 여러 행을 잠근 채 기다리면 일부 행을 먼저 선점한 재활성화 작업과 서로를 기다릴 수 있다.
- `delivery_readback_does_not_retry_an_unresolved_completion`은 커밋과 롤백을, `delivery_readback_does_not_block_revival_of_the_same_request`은 같은 요청의 다른 행을 잡은 작업과의 경합을 대조한다. `delivery_readback_cannot_use_the_connection_cancel_grace_as_extra_budget`은 DB 취소 유예가 정산 재조회 기한을 늘리지 않는지 검사한다. 이 순서와 시간 경계는 Rust와 PostgreSQL 시험의 범위이며 Lean에서는 정산 후 요청 행의 투영만 다룬다.
- 세대는 자연수다. 실제 재발급 SQL은 `generation < 2`에서만 증가하므로 이 경로에서 Rust의 포화 덧셈은 자연수 덧셈과 같다. 비재발급 정산의 세부 내부 전이와 동시 워커 인터리빙, DB에서 읽은 액션 문자열의 파싱은 범위 밖이다.
- `complete.rs`의 `confirm_sent`는 커밋 불명 뒤 같은 요청·세대, 또는 그 요청에서 재발급된 다음 세대(`iris_request_id`가 없음)에 정산 표식이 있으면 admission이 커밋된 것으로 본다(`settled_after`).
  이 판정은 `admit_clears_confirmation`(admission이 표식을 지움)과 세대가 줄지 않는다는 SQL 성질에 기대며, 세대 단조성 자체는 이 증명이 다루지 않는다.
  커밋 불명 뒤 정산이 먼저 끝난 경우는 PostgreSQL 시험 `a_completion_settled_by_a_later_handoff_check_is_still_confirmed`(`youtube/store/tests/handoff.rs`)가 확인한다.

## 반증 실험

저장소 밖의 독립 복사본에서 `lake build --wfail`로 확인했다.
`closedBy`에서 액션 비교를 빼면 `confirms_injective`가 실패한다.
`reissuedFrom`에서 `nextCheckAt = none`을 빼는 변형은 이전 증명을 통과했지만, 예약 시각이 남은 행을 허용하므로 이제 `confirms_iff_project`에서 실패한다.
`settledAfter`의 세대 증가를 없애거나 정산 표식 검사를 없애도 각각 `settled_after_project`, `admit_not_settled`에서 실패했다.
모두 종료 1이다.

## 실행

`hololive-bot` 작업 트리 루트에서 실행한다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal
```

고정 Lean `v4.37.1`에서 `lake build --wfail` 및 `lean-axiom-audit` 종료 코드 **0**(`135 declarations, axioms limited to propext, Classical.choice, Quot.sound`).

일회용 PostgreSQL 19에서 `settle_unknown_requires_matching_action_and_claim_xid`와 `a_completion_settled_by_a_later_handoff_check_is_still_confirmed`를 실행해 통과했다.
같은 테스트 인스턴스 환경에서 다음 명령으로 재현한다.

```sh
cargo test --locked -p hololive-alarm-youtube --lib -- settle_unknown_requires_matching_action_and_claim_xid a_completion_settled_by_a_later_handoff_check_is_still_confirmed
```

동기화 커밋: fa1300c73 (직전 동기화 419d09b1e)
