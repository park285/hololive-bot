# CI Gates

## 검사 범위

Architecture gate는 SQL 안전 정책과 보안·배포 설정을 검사합니다.
migration 적용 목록과 작성 규약은 `hololive-api`의 `src/migration_runner` 시험이
러너와 같은 manifest 파서·문장 분리기로 검사합니다.
문서 표현·경로, 패키지 이름과 퇴역 이름의 재등장은 별도 게이트로 검사하지 않습니다.
stack AGENTS.md의 기준에 따라 checker 자체 테스트, 문서 동기화와 제거 코드 문자열 검사는 두지 않습니다.

`changes`는 `cargo metadata --locked --offline --no-deps`로 변경된 크레이트와 소비자를 찾습니다. 개별 `Cargo.toml`은 해당 크레이트부터, 공통 입력과 소유자를 찾을 수 없는 경로는 전체를 검사합니다. Rust 시험에는 개발 의존성과 OpenAPI·SQL·헬퍼 파일을 직접 읽는 시험도 포함합니다.

`ci.yml`이나 검사 범위를 정하는 `scripts/ci/local-ci-packages.sh`·`scripts/ci/affected-packages.jq`가 바뀌면 전체 게이트와 세 서비스의 릴리스 검사를 실행합니다.
릴리스 번호만 바뀐 PR은 세 `VERSION` 파일의 형식을 확인하고 해당 버전을 사용하는 빌드·배포 스크립트를 시험합니다. 서비스 바이너리가 직접 읽지 않는 버전 파일만으로 Rust 작업공간과 릴리스 산출물을 다시 빌드하지 않습니다. `main`과 수동 실행은 기존 검사 범위를 유지합니다.

서비스별 빌드·검사 명령은 `scripts/build/rust-artifacts.json`에 지정한 바이너리와 기능 조합을 모두 요구합니다. 범용 `build-rust-artifact.sh`와 `check-rust-artifact.sh`는 `--package`와 `--bin`으로 빌드하거나 검사할 대상을 고를 수 있습니다. 예를 들어 전체 산출물에서 마이그레이션 도구만 검사하려면 `--package hololive-api --bin db-migrate:db-migrate:deployment-only`를 사용합니다. 부분 검사는 릴리스 전체 검사를 대신하지 않습니다.

릴리스 빌드는 일반·빌드 의존성을 따라갑니다. `tests/`, `benches/`, `src` 아래의 `tests.rs`와 `tests/`에 있는 Rust 시험 코드만 바뀌면 영향받는 패키지는 검사하되 릴리스를 다시 빌드하지 않습니다. 제품 파일도 바뀌면 그 파일의 소비자를 기준으로 빌드합니다. 기본 기능이 없는 라이브러리에서 시험만 켜는 선택 의존성은 제외합니다. 실행 파일을 포함하거나 소비자가 기능을 켜거나 전달할 수 있으면 선택 의존성도 포함합니다.

`helpers`는 바뀐 헬퍼만 검사합니다. YouTube.js와 X Spaces는 패키지 디렉터리에서 `node --run ci:install`로 잠긴 의존성을 설치합니다. YouTube.js는 `node --run check`로 두 TypeScript 설정과 동작을 검사합니다. X Spaces와 Event Grade는 `node --run test`를 실행합니다.

## 실행 순서

`scripts/architecture/ci-boundary-gate.sh`는 비밀·로컬 산출물 추적,
SQL 안전 정책과 topology 설정 일치를 검사합니다.
배포·로그·빌드 스크립트의 동작 시험은 Rust 시험 크레이트 `hololive/hololive-scripttest`가 소유합니다. 시험 대상(`tests/<영역>/`)마다 대상 스크립트를 임시 fixture에서 bash로 실행하고 결과와 부작용만 단언합니다.
`local-ci-packages.sh`는 PR의 변경 경로에 맞는 시험 이름을 고릅니다. 전체 실행은 `cargo test --locked -p hololive-scripttest --tests -- --test-threads=4`, 선택 실행은 `--tests` 대신 `--test <영역>`을 사용합니다.
이 크레이트는 배포되는 제품이 아니므로 `rust-gate.sh`의 작업공간 시험에서 제외하고(`--exclude hololive-scripttest`) 스크립트 시험 실행기로만 돌립니다. 원격 `script-tests`는 같은 경로 매핑으로 Dockerfile·헬퍼·내부 배포 스크립트 변경을 감지합니다. PR에서는 스크립트 시험이 직접 읽는 파일을 먼저 분류합니다. 함께 바뀐 Rust 소스가 collector 바이너리에 영향을 주면 변조된 산출물의 거절 시험도 실행합니다. 그 밖의 Rust 소스·시험은 `rust`가 검사합니다. 공통 CI 입력·알 수 없는 경로·삭제·분류되지 않는 혼합 변경과 main·수동 실행은 전체 동작 시험을 유지합니다. `rust`가 실행되면 전체 서식 검사를 맡고, 모든 패키지를 선택하면 스크립트 시험 크레이트의 Clippy까지 맡습니다. 나머지 서식·Clippy 검사는 `script-tests`가 실행합니다. 필수 `fast-gate`는 이 job과 `rust`·`lint-formal`·`helpers`·`artifacts` job이 모두 성공했거나 범위 밖이라 건너뛰었는지 판정합니다. `lint-formal`은 주석 금지 검사, `ci-boundary-gate.sh`, `check-postgres-capacity.sh`를 차례로 매번 실행하고, 형식 검증이 선택됐으면 마지막에 실행합니다. 형식 검증은 `verification/`의 모델·증명·설정, `seal.sha256`에 적힌 파일, `verify-tools.sh`, `lean-axiom-audit.lean`이 바뀔 때 선택합니다. 수동 실행이거나 비교 기준 커밋을 읽지 못하거나 `ci.yml`이 바뀌면 항상 선택합니다. `helpers`는 YouTube.js·Event Grade·X Spaces 헬퍼 시험을 실행합니다. `artifacts`는 바뀐 서비스와 바뀐 크레이트를 쓰는 서비스마다 `scripts/ci/check-release-artifact.sh`로 릴리스 산출물을 빌드·검사하며, collector는 AP 호스트 설정(`scripts/deploy/ap-hosts/osaka.conf`)의 `AP_GLIBC_MAX`를 GLIBC 상한으로 씁니다. `local-ci.sh`도 세 서비스에 같은 스크립트를 실행합니다. GitHub hosted runner는 저장소에 고정된 Python과 uv를 준비하고 rootless Podman·quadlet·user/mount namespace 지원을 먼저 확인합니다. 소유권 fixture는 `podman unshare`로 호출자를 namespace의 UID 0으로 매핑하고 별도의 mount namespace에서 배포 스크립트를 실행합니다. 이미지 빌드·실행 권한과 소유권 단언을 모두 실제 검사합니다.
같은 시험이 시작한 Bash 세션은 시험 정리 시 `/proc`를 한 번 읽어 함께 종료합니다. Bash job control이 별도 process group을 만드는 경우도 세션 ID로 찾아 정리합니다.
`pre-push-gate.sh`의 전체 모드는 운영 이미지 목록 검사와 Python 스크립트 시험 두 건을 항상 실행합니다. release version 검사는 전체 모드에서는 항상 실행하고, 기본 모드에서는 변경 경로에 따라 선택합니다.
함수 길이·복잡도·중첩은 `clippy.toml`의 한도가 검사하며 별도 구조 예산 검사는 없습니다.

로컬 전체 Rust 게이트의 `cargo fmt --all`과 기본·전체 기능 Clippy는 `hololive-scripttest`도 검사하므로 `local-ci.sh`는 이를 반복하지 않습니다. `RUST_GATE_PACKAGES`로 범위를 좁히면 스크립트 시험 크레이트의 Clippy를 별도로 실행하며, 스크립트 동작 시험은 그대로 전부 실행합니다. full pre-push는 상속된 패키지 선택과 관계없이 전체 Rust 게이트를 실행한 뒤 로컬 빌드·헬퍼·스크립트 동작 시험을 이어가고, 마지막에 `verify-epoch5-lineage.sh`로 신규 설치와 기존 두 계보의 마이그레이션을 검사합니다. Rust 시험은 신규 설치 원장만 다루며 원격 CI는 이 계보 검사를 실행하지 않습니다.

Rust 작업공간(`hololive/`와 `crates/`)은 `scripts/ci/rust-gate.sh`가 검사합니다. 이미지 빌드는 digest로 고정한 빌더의 rustup으로 `rust-toolchain.toml`에 지정한 컴파일러와 대상 표준 라이브러리를 설치합니다.

부분 검사에서 `hololive-bot-durability`는 SQLite만 쓰므로 서버를 띄우지 않습니다. `hololive-valkey`는 Valkey만 준비합니다. 다른 패키지도 선택되면 함께 필요한 서버를 모두 시작하고, 전체 검사와 분류되지 않은 패키지는 두 서버를 모두 사용합니다. Rust 시험용 Node는 수집기 계열이나 전체 검사를 선택할 때 준비합니다.

전체 검사 순서는
`cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings`(패키지별 기본 기능과 전체 기능),
일회용 PostgreSQL·Valkey에 대한 `cargo test --locked --workspace --exclude hololive-scripttest` 순서입니다. PostgreSQL은 고정 이미지를 rootless Podman으로
127.0.0.1 임의 포트에 띄우고, 실행마다 만든 비밀번호를 출력하지 않으며, 종료·중단 때 컨테이너를 지웁니다.
서버는 실행마다 만든 일회용 CA로 서명한 `localhost` 인증서로 TLS를 켜고, 시험은 `HOLOLIVE_TEST_POSTGRES_URL`과
`HOLOLIVE_TEST_POSTGRES_CA`로 접속 정보와 CA를, `HOLOLIVE_TEST_POSTGRES_SOCKET_DIR`로 유닉스 소켓 디렉터리를 받습니다.
인증서와 소켓 디렉터리도 종료 때 지웁니다. 게이트는 서버의 `postgres` DB에 `ci_ephemeral_sentinel` 토큰을 심고
`HOLOLIVE_TEST_POSTGRES_OWNER_TOKEN`으로 넘깁니다. 시험은 이 토큰이 맞을 때만 역할과 DB를 만들고 지우며, 토큰 없이
다른 서버를 쓰려면 전용 일회용 서버라는 뜻으로 `HOLOLIVE_TEST_POSTGRES_ALLOW_EXTERNAL=true`를 줘야 합니다.
Valkey도 `scripts/ci/lib/ephemeral-valkey.sh`의 고정 이미지를 127.0.0.1 임의 포트에 TLS 전용으로 띄우고,
`default` 사용자를 끈 뒤 시험용 사용자와 API·worker 사용자에게 각각 새 비밀번호를 발급합니다. 두 서비스의 명령·키·채널은
`scripts/ci/lib/hololive-services.acl`에서 읽습니다. 시험은 `HOLOLIVE_TEST_VALKEY_HOST`·`_PORT`·`_CA`·`_USER`·`_PASSWORD`와
서비스별 `_API_PASSWORD`·`_WORKER_PASSWORD`를 받고, 컨테이너·인증서는 PostgreSQL과 함께 종료·중단 때 지웁니다.
`hololive-bot-durability`의 수동 재전송 시험은 Iris의 `reply_admission_retention.json`으로 허용 기한 전·경계·경과 뒤를 확인합니다.
이 입력만 변경하면 해당 크레이트만 검사하고 제품 이미지를 빌드하지 않습니다.
`--audit`은 `cargo audit`과 `cargo deny`를 실행합니다. `local-ci.sh`는 이 게이트를 실행하므로 `build-all.sh`의 이미지 빌드도 이를 통과해야 합니다.
pre-push 전체 모드는 게이트를 항상 실행하고 의존성 점검 단계에서 `--audit`을 실행합니다. 원격 `rust` job도 같은 스크립트를 실행하며 `fast-gate`가 그 결과를 요구합니다.

`run-npm-audit.sh`는 추적된 모든 `package-lock.json`을 직접 감사합니다. 별도 등록 목록은 없지만 `packageManager`로 npm을 선언한 프로젝트에서 lockfile만 추적 해제하면 실패합니다. 한 프로젝트의 실패로 나머지 감사를 생략하지 않습니다.
main push에서는 npm manifest·lockfile·감사 실행기가 바뀔 때 npm 감사를 실행합니다. Quadlet·이미지 목록·목록 검사기만 바뀌면 이미지 목록을 대조하고 Node 준비와 npm 감사를 생략합니다. 정기·수동 실행은 전체 감사를 유지합니다.
이미지는 중앙 Quadlet의 운영 이미지와 arm64 스캔 목록을 대조합니다. Trivy는 `final-image-scan-policy.sh`의 억제 없는 인자를 실제 스캔에 적용하며, 같은 인자 배열을 다시 검사하는 가드는 두지 않습니다. 태그의 플랫폼과 불변 ID를 한 번에 읽습니다. 다른 이미지나 lockfile의 검사가 성공해도 앞선 실패를 덮지 않습니다.

`security.yml`의 `rust-dependency-security` job과 pre-push 의존성 점검은 `rust-gate.sh --audit`로 `Cargo.lock`의 모든 crate를 `cargo audit`·`cargo deny`에 넣습니다. 배포되지 않는 `hololive-scripttest`도 `Cargo.lock`에 포함되어 같은 감사를 받으며, 제품 의존성의 취약점은 계속 실패합니다.

## 보존하는 제품 검사

| 검사 | 스크립트 | 실패 조건 |
|---|---|---|
| SQL 안전 정책 | `check-sql-ownership.py`(Rust 비시험 소스의 문자열 리터럴과 SQL 파일) | 런타임 DDL, wildcard projection, 불완전 쿼리, lease·조회 시계 위반 또는 재관측 INSERT의 기존 발송 상태 덮어쓰기 |
| 네트워크 경계 | `check-topology-parity.py` | 호스트 주소와 방화벽·DB·ingress·중앙 Quadlet·collector Podman unit 설정 불일치 |
| 비밀 유출 | `check-tracked-local-artifacts.sh` | 비밀·운영 산출물 추적 |
| 의존성 정책 | `check-recurring-security-scan-contract.sh` | 운영 이미지 스캔 목록 누락 |
| native 실행 권한 | 루트 `clippy.toml`의 `disallowed-types`(`std::process::Command`·`tokio::process::Command`) | collector·po-broker·alarm-worker crate 밖에서 외부 process를 실행함 |
| DB 용량 | `scripts/ci/check-postgres-capacity.sh`(예산 산식은 배포 preflight와 같은 `scripts/deploy/lib/postgres-capacity.sh`) | pool·예약 connection과 PostgreSQL 용량 불일치 |
| 스크립트 시험 | `cargo test --locked -p hololive-scripttest --tests -- --test-threads=4`·`cargo clippy --locked --all-targets --all-features -p hololive-scripttest -- -D warnings` | `hololive-scripttest`의 포맷 위반, Clippy 경고, 시험 실패 또는 원격 `script-tests` job의 skip(`SCRIPTTEST_FORBID_SKIP=1`) |
| Rust 작업공간 | `scripts/ci/rust-gate.sh` | 포맷 위반, Clippy 경고, 시험 실패, 취약점·라이선스·중복 의존성 위반 |

import 위치·심볼 이름만 고정하던 notification egress 소유권 검사는 제거했습니다.
Rust 모듈 가시성 경계와 실제 발송·저장 동작 시험을 유지하며, 제거한 이름을 찾는 별도 검사는 두지 않습니다.
SQL 파일 위치·문서 문자열 검사도 두지 않습니다. `render-release-notes.sh`는 gate가 아닌 수동 기록 도구입니다.
`hololive-scripttest`의 `deployenv` source revision 시험은 checkout·image revision의 실제 판정만 확인하며,
Dockerfile 문구를 고정하던 단언은 제거했습니다. 배포·로그·failover 시험은 실행 결과와 부작용을 검사하므로 유지합니다.
`collectorpause` 시험은 pause 실행기·completion 검사기·AP 호스트와 collector 슬롯 설정 변경에도 선택됩니다.

## 로컬 실행

```bash
./scripts/architecture/ci-boundary-gate.sh
FULL_PRE_PUSH=true bash scripts/ci/pre-push-gate.sh
```
