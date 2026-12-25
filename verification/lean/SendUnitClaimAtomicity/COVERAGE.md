# send_unit 다중 멤버 선점 원자성 증명

단위 잠금과 배치 선택이 끝난 임의 크기의 멤버 집합(`List Member`)에서 단위 선점 질의 `claim_due.sql`이 부분 선점 없이 단위의 모든 멤버를 함께 선점하거나 전원 그대로 두는지(`unit_claim_atomic`) Lean 4로 증명한다.

## 대상과 대응

대상: Rust 정본 `crates/alarm-core/src/ledger/queries/claim_due.sql`의 단위 선점 조건식.

| SQL 계약 | `SendUnitClaimAtomicity.lean`의 정리 |
| --- | --- |
| 단위 전원 `status IN ('pending', 'retry')` 및 최소 1명 `next_attempt_at <= clock.now` 검사 뒤 전체 `leased` 갱신 | `unit_claim_atomic`: 초기 미선점(`claimed = false`) 단위에서 `applyUnitClaim` 결과의 모든 멤버는 동일한 `claimed` 값을 가진다. |
| SQL 조건과 판정의 양방향 일치 | `eligibility_exact`는 각 행의 구체적인 상태와 시각으로 정의한 `readyAndDue`와 불리언 판정이 동치임을 보인다. |
| 전원 갱신과 미갱신 | `eligible_claim_all`은 조건 충족 시 모든 입력 행이 `leased`와 `claimed = true`를 받고 나머지 모델 필드는 보존됨을 보인다. `ineligible_unchanged`는 조건 미충족 시 입력 목록 전체를 보존한다. 빈 목록은 미갱신 대상이다. |
| 전제 조건: 준비 상태 전원 충족 | `unit_claim_only_eligible`: 한 명이라도 `claimed = true`이면 단위 내 모든 멤버가 `isReadyStatus`를 만족한다. |
| 전제 조건: 최소 1명 기한 도래 | `unit_claim_requires_due`: 한 명이라도 `claimed = true`이면 단위 내 최소 1명은 `isDue now`를 만족한다. |
| 기존 행별 `(d.xmin = picked.row_version OR d.next_attempt_at <= clock.now)` 조건의 분할 반례 | `legacy_per_row_predicate_splits`: 2멤버 단위 `[m1, m2]`에서 `m2`만 `curVersion ≠ snapVersion`이고 미래 시각일 때 `applyLegacyRowClaim`이 `m1`만 `leased`로 분할함을 구성적 반례로 보인다. |

## 가정과 제외 범위

- SQL의 `FOR UPDATE OF u SKIP LOCKED` 단위 잠금과 `READ COMMITTED` 문장 실행이 한 단위 멤버들의 `eligible` 판정과 `UPDATE`를 원자적으로 커밋한다고 가정한다.
- PostgreSQL 락 획득 순서, 시계 샘플링, 만료 회수 및 `sending` 정산 인터리빙은 TLA+(`verification/tla/AlarmDispatchClaim/`의 `AlarmDispatchClaimUnitAtomicity.cfg`)와 PostgreSQL 19 `proptest` 통합 시험이 검증한다.
- 행 식별자와 `leased` 상태는 `ledger/claim.rs`의 `claimed`가 해석하는 결과에 대응한다.
  재시도 시각은 `claim_due.sql`이 판정하고 반환하는 `next_attempt_at` 열에 대응하며 `claimed`는 이 열을 해석하지 않는다.
  버전은 과거 행별 조건의 반례용 입력이며 PostgreSQL이 UPDATE 후 부여하는 실제 새 행 버전은 모델에 없다.
  소유자·만료 시각은 TLA+가 다룬다.
  목록 순서는 원자성 비교용이며 최종 SELECT의 정렬 순서가 아니다.

## 반증 실험

선점된 행끼리의 일치와 선점의 필요조건만으로는 선점이 한 건도 일어나지 않는 오류를 배제할 수 없었다.
적격 행도 원래 상태와 `claimed = false`로 남기는 변형은 기존 증명을 통과했고 새 `eligible_claim_all`에서 실패했다.
부적격 행을 모두 버리면 `ineligible_unchanged`, 기한 비교를 `<`로 바꾸면 `eligibility_exact`가 실패했다.
모두 별도 복사본에서 종료 1을 확인했다.

저장소 밖 복사본(`/tmp`)에서 `applyUnitClaim` 본문을 행별 조건(`isReadyStatus m.status && (curVersion = snapVersion || isDue now m)`)으로 바꾼 뒤 `lake build --wfail`를 실행했다.
`SendUnitClaimAtomicity.lean:69`의 `unit_claim_atomic`(`rfl` 전술)과 `unit_claim_only_eligible`·`unit_claim_requires_due`가 종료 코드 **1**로 실패했다.
원본은 종료 코드 **0**이다.

## 실행

`hololive-bot` 작업 트리 루트에서 실행한다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal
```

고정 Lean `v4.37.1`에서 `lake build --wfail` 및 `lean-axiom-audit` 종료 코드 **0**(`118 declarations, axioms limited to propext, Classical.choice, Quot.sound`).

일회용 PostgreSQL 19에서 혼합 단위, 기한 경계, 오래된 조회와 다중 멤버 속성 시험을 통과했다. 한 명이 미래 시각이어도 다른 한 명이 기한에 도달한 준비 단위는 둘 다 선점한다.

```sh
cargo test --locked -p hololive-alarm-core --lib -- ledger::tests::claim:: claim_due_never_splits_multi_member_send_units
```

동기화 커밋: 57b482e34 (직전 동기화 419d09b1e)
