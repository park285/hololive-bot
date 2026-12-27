# Hololive PostgreSQL 마이그레이션

## Epoch 5 적용 경계

빈 PG19 DB에는 `001_schema_epoch5_baseline.sql` 한 파일로 업무 스키마와 시드를 설치합니다.
`r1.2.101`(`acc93f37341adf40e5cd00f54d6bf26e174b8cae`)의 공식 migrator가 적용한 epoch-4 023의 최종 상태입니다.
구 봇 표·함수, 수집 중간 열과 폐기된 트리거, Go 문구 백업을 거쳐 가지 않습니다.
기존 DB에는 기준선을 실행하거나 새 기준선 영수증을 추가하지 않습니다.

| 입력 | 판정 |
|---|---|
| 빈 DB | 전용 관리자 창에서 `/app/bin/db-migrate --initialize`. 스키마·seed·sequence와 양쪽 원장을 한 트랜잭션으로 만듭니다. |
| epoch-3 출발 | 원본 001–032와 epoch-4 002–023을 모두 실행한 54쌍이 필요합니다. |
| epoch-4 출발 | 기준선과 002–023까지 실제 실행한 23쌍이 필요합니다. |
| epoch-5 출발 | 실제 실행한 기준선 1쌍이 필요합니다. |
| 세 경로 공통 | 위 원본 한 종류와 순서대로 적용한 epoch-5 후속 파일만 수용합니다. `--check`는 현재 위치의 실물 계약과 남은 파일을 읽기 전용으로 확인합니다. `--schema-only`는 승인된 정비 창에서 누락된 후속 파일만 적용합니다. |
| epoch-4 023 미완료 | epoch-3 032만 있는 DB도 포함합니다. 원본과 복구점을 보존하고 독립 복원본에서 해당 릴리스 러너로 023까지 완료한 뒤 다시 검사합니다. |
| epoch-2 또는 부분 epoch-3 | 해당 세대 도구로 epoch-2 372와 epoch-3 032까지 전환한 다음 epoch-4 023까지 마칩니다. 030 카드 전환·031 배치가 불확실하면 자동 재개하지 않습니다. |
| 원장 한쪽·해시 불일치·구멍·혼합·추가 행·미추적 객체 | 원장이나 데이터를 고치지 말고 hold와 원본 증거를 보존합니다. 별도 복원·원인 확인·fix-forward는 운영 승인 대상입니다. |

파일명과 SHA256의 대조 기준은 `lineage_head.sql`이며, 기존 영수증의 시각과 실제 행 버전을 보존합니다.
완료한 DB에 `--initialize`를 다시 실행하면 읽기만 합니다. 후속 파일이 남았으면 첫 파일명을 보고하고 거부합니다.
배포용 이미지에서 신규 설치나 관리자 로그인 변경을 시도하지 마십시오.

이미 수용한 DB에서 로그인 비밀번호를 회전할 때는 별도 관리자 창에서 독립 CLI `--configure-login-roles`를 사용한다.
이 명령은 먼저 같은 보호 socket·완료 head를 검증하며 배포 전용 이미지에서 허용하지 않는다.
마이그레이션 skip이 암호를 회전하지 않는다.

`--initialize`는 빈 DB 전용이다.
지원하는 완료 head에서 다시 호출하면 읽기만 하고, 기존 lineage에 pending suffix가 있으면 첫 파일명을 보고하고 쓰기 없이 거부한다.
신규 DB에 사용자 정의 standalone FDW 같은 미추적 객체가 있어도 거부한다.
runtime·scraper는 표 권한과 별도로 `public` USAGE가 있어야 한다.
일반 배포 서비스에는 이 옵션과 관리자 비밀번호를 넣지 않는다.
독립 신규 초기화에 관리자 자격을 명시한 경우에만 허용된 빈 DB 판정 후 기존 역할 bootstrap을 호출한다.
제외된 역할이 있는 격리 시험에서는 해당 조건부 GRANT를 수행하지 않는다.
운영에서는 `hololive_migrator`가 업무 객체를 소유하고 runtime, NOLOGIN scraper 그룹·slot별 collector, 전용 alarm-worker login을 먼저 준비한다.
`pg_stat_statements`는 PG init-db/관리자 소유이며 업무 baseline이 복제하거나 소유권을 바꾸지 않는다.
기본 권한이 있더라도 민감한 객체에는 역할별 권한 제한을 적용한다.

## 후속 변경과 읽기 전용 확인

`manifest.txt`는 기준선과 그 뒤의 모든 suffix를 적용 순서대로 나열한다.
다음 변경은 사용하지 않은 연속 번호의 `NNN_epoch5_<이름>.sql`을 실제 SQL로 추가하고 같은 순서로 manifest에 올린다.
이전 세대 파일명은 재사용하지 않는다.
같은 이름의 `contracts/<파일명>`은 migration이 아닌 **그 head의 전체 물리·권한 계약을 검사하는 읽기 전용 SQL**이다.
`public.<대상>`과 `pg_catalog`를 명시한 SELECT 하나로 확인 항목마다 `(이름, 판정)` 행을 하나씩 돌려주고, 변경되지 않은 필수 권한·객체 계약도 포함한다.
이름은 `영역.내용` 형식으로 파일 안에서 유일하게 짓고, 다른 항목이 이미 보장하는 조건은 다시 적지 않는다.
모든 판정이 참일 때만 계약을 만족한다. 거짓이나 NULL인 항목, 빈 결과, 실행 오류는 모두 거부한다.
runner와 배포 gate는 이 파일 하나에서 전체 판정을 만들고, `--check`는 실패한 항목의 이름을 `is not satisfied: <이름>, …`으로 출력한다.
부작용 있는 함수 호출은 금지한다.
CLI와 배포 gate는 후보와 같은 소스의 계약을 사용한다.

- 먼저 현재 원장 전체가 위 표의 54쌍, 23쌍, 1쌍 **중 하나**, 그리고 해당 방식에서 실제 실행한 연속 suffix인지 확인한다. 짝 없는 행·누락·해시 불일치·순서 구멍·다른 후보의 추가 행은 SQL 실행 전에 거부한다. 원장은 바이트 원문의 SHA256을 사용한다.
- 해당 DB에 **마지막으로 적용된 head**의 물리·권한을 먼저 검증한다.
  아직 만들어지지 않은 후보 객체를 선행 조건으로 읽지 않는다.
  `--check`는 PostgreSQL READ ONLY 트랜잭션이며 빠진 단계가 있으면 첫 파일명을 반환하고 실패한다.
  역할 bootstrap, 업무 SQL, 원장 기록을 하지 않는다.
- 적용 명령은 누락된 suffix만 manifest 순서로 실행한다.
  각 파일은 비어 있지 않은 `BEGIN; … COMMIT;` 블록 하나다.
  runner가 같은 트랜잭션 안에서 각 단계의 SQL과 checksum·실행 행을 기록한 뒤 스키마와 이름으로 각 DEFERRABLE 제약의 예약된 FK·트리거를 즉시 처리하고 실물 계약과 이전 영수증 보존을 확인한다.
  처리 후 원래 INITIALLY DEFERRED인 제약만 지연으로 돌린다.
  INITIALLY IMMEDIATE나 다음 파일이 처음 만드는 제약의 기본 모드는 바꾸지 않는다.
  `SET CONSTRAINTS ALL`은 허용하지 않는다.
  같은 스키마의 같은 이름으로 서로 다른 초기 모드를 구분할 수 없으면 전체 호출을 거부한다.
  다음 파일이나 최종 COMMIT까지 검사를 미룰 수 없다.
  각 파일 시작과 실물 계약 검사에서 `search_path`를 `pg_catalog, public, pg_temp`로 고정하고 `check_function_bodies`를 켠다.
  신규 SQL이 이전 원장의 정의나 기존 행(내용·시각·물리적 행 버전)을 바꾸면 거부한다.
  검사에는 같은 호출에서 앞서 추가한 쌍도 포함된다.
  한 단계라도 실패하면 이번 호출 전체를 롤백한다.
  같은 head 재실행은 검증만 한다.
  기존 두 계보에 새 기준선 영수증을 남기지 않는다.
- `--schema-only`는 정상 보호 endpoint에서만 후속 변경을 수행한다.
  collector c를 `quiesce-verified`로 정지할 때는 현재 실적용 head와 그 실물 계약을 읽고 pending suffix를 허용한다.
  `deploy`·`resume`은 후보의 실제 DB 경로 SQL을 검증하고 활성화 직전 pending 0과 최종 실물 계약을 다시 확인한다.
  실패하면 잡고 있던 hold를 해제하지 않는다.
  후속 migration을 동반한 배포는 별도 승인된 정비 창에서 진행한다.
- `CONCURRENTLY`, 파일 중간 COMMIT, `PREPARE TRANSACTION`, 배치별 커밋·autocommit 재개는 지원하지 않는다.
  기존 영속 sequence의 `nextval`/`setval`(암묵적 ID 할당 포함), 외부 I/O처럼 PostgreSQL rollback의 보호를 받지 못하는 부작용을 원자적인 suffix로 취급하지 않는다.
  이런 작업에 대해 실패 시 트랜잭션 밖에서 다시 실행하거나 영수증만 쓰는 경로는 없다.
  구 006·031은 구 릴리스 절차에만 속한다.

## 되돌리기와 검증

- 023 이전의 원본·역방향 SQL과 이를 실행하는 러너는 위 표 앞에 적은 `r1.2.101` 태그에만 보관합니다. 이 태그는 지우거나 옮기지 않습니다. 운영 DB에 이전 러너를 자동 실행하거나 두 세대의 파일을 섞지 않습니다. 기준선 적용 전으로 돌아가려면 검증한 백업을 별도 DB에 복원하십시오. 앱 롤백과 DB 롤백은 별개입니다.
- 후속 변경에는 같은 이름의 `revert/` SQL을 작성합니다. 뒤 영수증이나 보존할 데이터가 남으면 거부하고 되돌린 파일의 영수증 한 쌍만 같은 트랜잭션에서 지웁니다. 운영 실행은 별도 승인 대상입니다.
- writer를 열기 전에 후보 revision·API/worker 이미지와 프로필·collector/issuer 쌍, 각 slot의 직접 TLS 경로와 역할별 실제 SQL, 카드 읽기와 준비 상태를 확인합니다. DB 수용은 배포 승인이 아닙니다.
- 로컬 `bash scripts/ci/verify-epoch5-lineage.sh`는 네트워크와 운영 볼륨을 쓰지 않는 PG19에서 신규 설치와 기존 두 계보의 스키마·권한·시드·시퀀스·DB 설정을 기준선과 현재 manifest 끝에서 각각 비교합니다. 세 경로에서 후속 변경, 부분 원장, 해시 변조, 권한 누락, 실패 원복, 영수증 보존과 재실행을 검사합니다.
- `hololive/hololive-dbtest/testdata/epoch5-lineage.sql.gz`는 시험 전용입니다. 재생성할 때는 위 릴리스의 `scripts/ci/testdata/epoch4`와 `bootstrap_writer_admission.sql`로 역할과 `base`를 만들고 같은 릴리스의 `epoch4-lineage.sql.gz`를 복원합니다. `hololive`를 `epoch3_032`로 복제한 뒤 `hololive`와 `epoch2_epoch3`에 023까지 적용하고 `base`에서 복제한 `epoch4`에는 `--initialize`를 실행합니다. 나머지 부분 상태는 그대로 둡니다. 각 DB의 `pg_dump -Fc --create`를 `pg_restore --create --restrict-key=fixture -f -`로 풀어 이어 붙이고 `gzip -9 -n`으로 압축합니다.
- `RUST_GATE_PACKAGES="hololive-api hololive-db hololive-dbtest" bash scripts/ci/rust-gate.sh`는 독립 fixture의 초기화·트리거·권한·원자 실패와 재시도를 검사합니다. 앱 설치에는 구 릴리스나 시험 고정본이 필요 없습니다.
