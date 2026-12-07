# send_unit 다중 멤버 선점 원자성 증명

임의 크기의 멤버 집합(`List Member`)에서 단위 선점 질의 `claim_due.sql`이 부분 선점 없이 단위의 모든 멤버를 함께 선점하거나 전원 그대로 두는지(`unit_claim_atomic`) Lean 4로 증명한다.

## 대상과 대응

대상: Rust 정본 `hololive/hololive-alarm-worker/src/ledger/queries/claim_due.sql`의 단위 선점 조건식(Go `D/queries/`는 fadeout 경로로 더 이상 정본과 바이트 동일성을 유지하지 않는다).

| SQL 계약 | `SendUnitClaimAtomicity.lean`의 정리 |
| --- | --- |
| 단위 전원 `status IN ('pending', 'retry')` 및 최소 1명 `next_attempt_at <= clock.now` 검사 뒤 전체 `leased` 갱신 | `unit_claim_atomic`: 초기 미선점(`claimed = false`) 단위에서 `applyUnitClaim` 결과의 모든 멤버는 동일한 `claimed` 값을 가진다. |
| 전제 조건: 준비 상태 전원 충족 | `unit_claim_only_eligible`: 한 명이라도 `claimed = true`이면 단위 내 모든 멤버가 `isReadyStatus`를 만족한다. |
| 전제 조건: 최소 1명 기한 도래 | `unit_claim_requires_due`: 한 명이라도 `claimed = true`이면 단위 내 최소 1명은 `isDue now`를 만족한다. |
| 기존 행별 `(d.xmin = picked.row_version OR d.next_attempt_at <= clock.now)` 조건의 분할 반례 | `legacy_per_row_predicate_splits`: 2멤버 단위 `[m1, m2]`에서 `m2`만 `curVersion ≠ snapVersion`이고 미래 시각일 때 `applyLegacyRowClaim`이 `m1`만 `leased`로 분할함을 구성적 반례로 보인다. |

## 가정과 제외 범위

- SQL의 `FOR UPDATE OF u SKIP LOCKED` 단위 잠금과 `READ COMMITTED` 문장 실행이 한 단위 멤버들의 `eligible` 판정과 `UPDATE`를 원자적으로 커밋한다고 가정한다.
- PostgreSQL 락 획득 순서, 시계 샘플링, 만료 회수 및 `sending` 정산 인터리빙은 TLA+(`verification/tla/AlarmDispatchClaim/`의 `AlarmDispatchClaimUnitAtomicity.cfg`)와 PostgreSQL 19 `proptest` 통합 시험이 검증한다.

## 반증 실험

저장소 밖 복사본(`/tmp`)에서 `applyUnitClaim` 본문을 행별 조건(`isReadyStatus m.status && (curVersion = snapVersion || isDue now m)`)으로 바꾼 뒤 `lake build --wfail`를 실행했다. `SendUnitClaimAtomicity.lean:69`의 `unit_claim_atomic`(`rfl` 전술)과 `unit_claim_only_eligible`·`unit_claim_requires_due`가 종료 코드 **1**로 실패했다. 원본은 종료 코드 **0**이다.

## 실행

`hololive-bot` 작업 트리 루트에서 실행한다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal
```

고정 Lean `v4.36.0`에서 `lake build --wfail` 및 `lean-axiom-audit` 종료 코드 **0**(`107 declarations, axioms limited to propext, Classical.choice, Quot.sound`).

동기화 커밋: 미커밋 (기준 d46024e06eeff4dfac9b6cf179c13b454dbe6030 위 작업 트리)
