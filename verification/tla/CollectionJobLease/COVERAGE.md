# YouTube 수집 작업: 같은 슬롯을 다시 시작해도 되는 때

동기화 커밋: 57b482e34 (직전 동기화 419d09b1e)

epoch 4와 epoch 5 기준선에서도 `job_key` PK, `fence_epoch`와 슬롯 제약, 만료 전 owner 교체를 막는 트리거가 유지된다.
`419d09b1e`부터 작업 트리까지 대상 리스 SQL과 호출 경로에 차이가 없었다.
일회용 PostgreSQL 19의 `cargo test --locked -p hololive-collector-lease --lib -- tests::lease::`에서 인계·갱신·완료·반환을 포함해 12건을 통과했다.

Rust 이식(squash `1af1bb8df`)은 같은 SQL 파일을 `include_str!`로 읽고 트랜잭션 경계를 유지하며, `JobLease::release`의 `StoppedCallback` typestate와 `JobLease::complete_lease`의 `VerifiedFence<'tx>` typestate로 콜백 정지 후 반환 및 fence 검증 후 완료 불변식을 컴파일 타임에 강제하고 `joblease/run.rs` `Supervisor`는 콜백 성공 뒤 fence 상실을 `CallbackCompleted`로 분류한다(`runtime/failure.rs`의 `run_cause`는 `CallbackCompleted`를 오류 원인에서 제외한다. 콜백이 오류 없이 끝나 `CallbackCompleted`이면 fence 상실이나 `ProjectionStale`·`TargetDisabled` 갱신 철회가 있어도 `Attempt::Success`이고, 콜백이 끝나지 않은 채 갱신이 철회됐을 때만 `Attempt::Superseded`로 센다. 이 경우들은 `runtime/tests/decision.rs`의 `lifecycle_attempts`와 `supersession_attempts`가 고정한다).
연결 차선과 클라이언트 쪽 결과 분류는 모델 밖이다.

리스 저장소와 발행 저장소의 연결 획득은 `repository.rs`의 `connect` 하나를 함께 쓰고, 대상 묶음 조회 SQL은 `queries/repository_target_bundle.sql` 한 파일에서 주제 조건만 바꿔 만든다.
`runtime/failure.rs`는 재시도 힌트를 값이 든 열거형으로 읽는다.
발행은 계속 control 차선을, 일반 조회는 ordinary 차선을 쓰며, 모델이 다루는 행 전이·잠금 순서·fence 판정은 바뀌지 않았다.

여러 AP가 하나의 `job_key`를 순회한다. 작업을 빼앗긴 AP가 뒤늦게 반환하거나 같은 인스턴스 이름으로 재획득할 수 있으므로, 작업자의 이름과 현재 실행 권한은 같지 않다. 이 검사는 실제 네트워크 호출 수가 아니라 **DB가 인정한 권한과 슬롯 완료 경계**를 검사한다.

| 속성 | 검증하는 약속 | 깨질 때의 피해 |
|---|---|---|
| `NoEarlyGrant` | ACTIVE는 만료 전, DEFERRED는 재시도 시각 전, IDLE은 마지막 완료 슬롯의 다음 주기 전에 획득할 수 없다. | 다른 AP의 유효한 수집 또는 공급자 쿨다운을 침범한다. |
| `OnlyCurrentUnexpiredProofWrites` | 갱신·완료·지연·반환은 마지막으로 발급된 증명으로 만료 전에만 성공한다. | 늦게 도착한 과거 실행의 결과가 현재 소유자의 리스를 바꾼다. |
| `CompletedSlotsStayClosed` | 획득한 ACTIVE 슬롯의 `scheduled_for`는 마지막 완료 슬롯보다 반드시 뒤다. | 성공 처리한 슬롯의 수집을 다시 시작한다. |

## 코드와 원자적 단계

경로 기준: `crates/collector-lease/src/repository.rs`와 그 옆 `queries/`다.
한 행의 성공한 전이만 관찰한다.
`Acquire`, `Renew`, `CompleteCurrent`에서 표현한 효과는 트랜잭션이 보유한 행 잠금 아래의 최종 갱신이다.
그 앞의 SQL을 서로 독립적으로 재정렬하거나 외부 콜백까지 같은 단계로 취급하지 않는다.

| 단계 | 원본 |
|---|---|
| `Acquire` | `Repository::acquire` → `acquire_tx` → `initialize`, `queries/repository_lease_acquire.sql.tpl`의 기존 행 `candidate`/`updated`. 잠기지 않은 due 행만 획득하며 epoch을 증가시킨다. IDLE은 현재 시각을 실효 due 기준의 `date_bin`으로 내림한다. 만료·지연 재획득은 기존 슬롯을 보존한다. |
| `Renew` | `JobLease::renew_tx`, `queries/{lock_active_lease,lease_membership_query,renew_tx}.sql`. 행 잠금 뒤 최종 `lease_expires_at > clock.now_at` 판정과 TTL 연장이다. |
| `CompleteCurrent` | `JobLease::complete_tx`/`complete_lease`, `queries/complete_current_lease.sql`. 소유권을 비우고 `scheduled_for + poll_interval`로 정상 슬롯을 전진시킨다. |
| `Defer` | `defer_lease`와 `queries/defer.sql`. 잠긴 행의 DB 시각으로 만료를 검사하고 DEFERRED 및 `retry_not_before`를 기록한다. 여기서는 유효한 입력이 2틱 뒤를 선택한다. |
| `Release` | `JobLease::release`, `queries/release.sql`. 보통 반환은 1틱으로 고정한 jitter를 적용한다. |
| `ReleaseSuperseded` | 같은 메서드의 별도 문장 `queries/repository_lease_release_superseded.sql`. 지연을 두지 않고 IDLE로 돌리되 완료로 기록하지 않는다. |
| `ClockTick` | DB 시각이 한 단위 흐른다. 정확히 만료된 시각에는 갱신·종료는 거부하고 획득은 허용한다. 실패한 시도, 잠금 건너뛰기, 롤백은 행에 효과가 없다. |

`proofs`는 삭제하지 않은 이전 호출 인자로, 각 전이에서 과거 증명도 선택할 수 있다.
`completedThrough`, `earlyGrant`, `staleWrite`는 검사기 관찰값이다.
발급 순서로 오래된 증명을 판정하므로 실제 epoch 비교식을 검사기에 그대로 복사한 것이 아니다.

## 실행과 반증

저장소 루트에서 실행한다. 고정 `tla2tools` 1.7.4 배포본(TLC 배너 2.19), 작업자 2개로 종료 0, 서로 다른 상태 2,243개, 깊이 11, TLC 표시 1초 미만이었다.

```sh
TLC_WORKERS=2 bash scripts/ci/verify-tools.sh formal
```

기본 설정은 생성 6,890개, 고유 2,243개, 깊이 11에서 통과했다.
`mutations/*.cfg` 다섯 개는 각 행의 불변식만 깨뜨리는지 독립 실행한다.
예전 `NoFenceCheckRelease`는 소유자·슬롯·만료 비교도 제거해 최초 리스 만료만으로 실패했다.
이제 `MatchesProof`에서 일반 반환의 epoch 비교만 끈다.
같은 소유자와 슬롯, 유효한 만료 시각을 유지하고도 과거 증명이 새 리스를 바꾸는지 확인한다.

| 속성 | 잘못된 변형 | 관찰한 결과 |
|---|---|---|
| `NoEarlyGrant` | `IgnoreIdleDue`로 IDLE 획득 시각 검사 제거 | 종료 12. 슬롯을 완료하고 다음 주기 전에 다시 획득했다. |
| `NoEarlyGrant` | `IgnoreRetryTime`으로 획득의 DEFERRED 분기에서 `retry_not_before <= now` 제거 | 종료 12. 시각 0에서 Defer가 2까지 미뤘는데 같은 시각에 새 epoch을 발급했다. |
| `OnlyCurrentUnexpiredProofWrites` | `NoFenceCheckRelease`로 보통 `Release`만 `fence_epoch = $3` 검사 제거 | 종료 12. 대상 교체 반환 뒤 같은 소유자가 같은 슬롯을 epoch 3으로 재획득했고, epoch 2의 반환이 새 리스를 DEFERRED로 바꿨다. |
| `OnlyCurrentUnexpiredProofWrites` | `ReleaseAtExpiry`로 보통 `Release`만 만료 비교를 `>`에서 `>=`로 변경 | 종료 12. 시각 0에 받은 리스를 만료 시각 2에 반환했다. |
| `CompletedSlotsStayClosed` | `RepeatCompletedSlot`으로 완료 시 `next_due_at`을 다음 주기 대신 현재 `scheduled_for`로 기록 | 종료 12. 시각 0에 완료한 슬롯을 곧바로 다시 획득했다. |

## 범위

기존 IDLE 행 1개와 직전에 완료한 슬롯 하나에서 시작한다.
소유자 2명, 추가 발급 3회 이하, DB 시각 0~4, 고정 주기·TTL 각 2틱이다.
한 틱은 이산화한 시간이지 실제 설정값이 아니다.
`job_key`·발급 projection generation은 고정하고 입력·admission·해당 작업이 요구하는 membership 검사가 통과하는 경로만 택한다.
대상 교체 반환은 반환 SQL의 입력으로 다루며, 교체 이유 자체는 검증하지 않는다.
기존 행의 권한 변경은 행 잠금으로 직렬화하고 시간 경과는 허용하지만, 개별 SQL의 실행 계획·잠금 대기 시간이나 시계 역행은 모델링하지 않는다.

최초 INSERT 경쟁, 행 삭제·재생성, 주기/대상 변경, 신규 세대의 membership 판정, 오류 진단·재시도 시각 산식의 전체 입력, publish 트랜잭션·체크포인트·스케줄러·실제 콜백은 범위 밖이다.
만료 후 `scheduled_for`를 유지한 재획득은 의도한 동작이다.
물리적으로 이전 콜백이 아직 실행 중일 수 있으므로 외부 API 폴링이 절대 겹치지 않는다거나 결국 성공한다는 증명이 아니다.

## 반례 경로

`hololive-bot`에서 다음 명령으로 변형의 최단 경로를 다시 구한다.
정상 SQL의 `release.sql`은 세 번째 단계에서 갱신된 epoch을 검사해 네 번째 단계의 쓰기를 거부한다.
그림은 전체 2,535개 상태에서 최단 반례 5개 상태만 표시한다.
표시 이름은 소유자·슬롯·epoch 중심으로 줄였다.

```sh
d=verification/tla/CollectionJobLease
../.agents/skills/statechart/scripts/statechart "$d/CollectionJobLease.tla" --config "$d/mutations/NoFenceCheckRelease.cfg" --out "$(mktemp -d)"
```

```mermaid
---
title: "반환 시 epoch 검사를 생략한 변형"
---
stateDiagram-v2
  state "Legend" as legend {
    lg0: Breaks OnlyCurrentUnexpiredProofWrites
    lg1: Path to the OnlyCurrentUnexpiredProofWrites bug
  }
  class lg0 breaks
  class lg1 bugPath
  s0: 획득 대기
  s1: 같은 소유자 #183; epoch 2
  s2: 대상 교체로 반환
  s3: 같은 소유자 #183; epoch 3
  s4: 옛 증명으로 새 리스 반환
  [*] --> s0
  s0 --> s1: 슬롯 0 획득
  s1 --> s2: 대상 교체
  s2 --> s3: 슬롯 0 획득
  s3 --> s4: epoch 2로 반환
  classDef breaks fill:#ffecee,stroke:#e72e3b,stroke-width:2.5px,color:#cd2834
  class s0 bugPath
  class s1 bugPath
  class s2 bugPath
  class s3 bugPath
  class s4 breaks
  class s4 bugPath
```

## 상태도

`statechart`의 기본 설정은 500상태 예산을 넘는다. 아래 그림만 `LastTick=2`, `MaxGrants=2`로 줄였다(195상태, 499단계). 같은 표시 상태에 머무르는 갱신 등 257단계는 화살표로 나타나지 않는다. 위 검증 수치는 축소 전 설정이다.

```mermaid
---
title: "수집 작업의 슬롯과 리스"
---
stateDiagram-v2
  s0: 정상 슬롯 획득 가능
  s1: 수집 권한 보유
  s2: 재시도 시각 대기
  s3: 다음 슬롯 대기
  s4: 재시도 가능
  s5: 리스 만료
  [*] --> s0
  s0 --> s1: 새 증명 발급
  s1 --> s0: 대상 교체로 반환 or 현재 슬롯 완료
  s1 --> s2: 지연 또는 반환
  s1 --> s3: 현재 슬롯 완료
  s2 --> s4: DB 시각 경과
  s1 --> s5: DB 시각 경과
  s4 --> s1: 새 증명 발급
  s3 --> s0: DB 시각 경과
  s5 --> s1: 새 증명 발급
```
