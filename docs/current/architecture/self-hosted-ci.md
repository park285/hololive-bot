# Self-hosted CI 경계

Hololive Bot GitHub Actions workflow는 신뢰하지 않는 pull request 코드를 저장소 self-hosted runner에서
실행하지 않습니다. 현재 `ci.yml`과 `security.yml`의 모든 job은 GitHub-hosted `ubuntu-latest` runner에서
실행합니다. 따라서 PR이 바꾼 스크립트·테스트·패키지 lifecycle hook은 GitHub가 준비한 격리 환경에서 실행됩니다.

과거 저장소 self-hosted Linux x64 runner의 label은 `hololive-ci`였으며, 현재 이 label을 쓰는 workflow는 없습니다.
self-hosted runner를 다시 붙인다면 이미 신뢰된 코드를 checkout하는 branch 작업이나 수동 작업에만 씁니다.
`pull_request` job, PR head를 checkout하는 `pull_request_target` job, 공격자가 고칠 수 있는 저장소 스크립트를
실행하는 workflow에는 붙이지 않습니다. self-hosted runner 사용 시간은 GitHub-hosted Actions 사용 시간으로
과금되지 않지만, 이 비용 절감은 보안 통제가 아닙니다.

## Workflow 분담

- `ci.yml`의 `script-tests`는 `rust`·`lint-formal`·`helpers` job과 병렬로 같은 SHA의 셸 문법, 스크립트 시험 크레이트의 fmt·clippy와 스크립트 동작 시험 전체를 검사하고, 필수 `fast-gate`는 모든 job이 성공했거나 범위 밖이라 건너뛰었는지 판정합니다. `rust` job은 `rust-gate.sh`를, `lint-formal` job은 `verify-tools.sh scan`·`formal`을 실행합니다. 스크립트 시험은 rootless Podman 이미지 빌드·실행과 user/mount namespace의 소유권 fixture를 포함하며, 로컬과 같은 실행기(`run-script-tests.sh`, 시험 병렬도 4)로 실행합니다. 별도의 정책 러너는 없습니다. `helpers` job은 Node 설치 한 번으로 collector YouTube.js 타입 검사·시험과 Event Grade helper 시험을 수행합니다.
- `security.yml`은 비밀 없이 `main` push·정기·수동 이벤트에서 실행합니다. Rust 의존성은 `rust-dependency-security` job이 `rust-gate.sh --audit`로, npm은 독립적으로 감사합니다. 정기·수동 arm64 이미지 검사는 별도 러너에서 실행되며 새 main push가 취소하지 않습니다.- 무거운 전체 검증은 로컬 pre-push gate의 전체 모드(`FULL_PRE_PUSH=true scripts/ci/pre-push-gate.sh`)가 맡습니다. 기본 fast 모드는 주석 금지 검사, `cargo fmt --check`, Quadlet dry-run만 실행하고 나머지는 `fast-gate`에 맡깁니다.

## 차단 게이트

로컬 pre-push gate의 전체 모드는 저장소 단위의 게시 전 최종 게이트이며, 한 번 실행에서 다음을 차례로 검사합니다.

1. 릴리스 입력(`VERSION` 세 파일·검사 스크립트)이 바뀌었거나 범위 미상·`full`이면 `scripts/check-release-version.sh`로 판본 형식을 검사합니다. 변경 이력의 제목·날짜 표기는 게시 차단 조건이 아닙니다.
2. 배포·운영 스크립트 테스트를 실행합니다. 정확한 push 범위에서 테스트 자신과 선언된 입력이 모두 바뀌지
   않았으면 건너뜁니다. 범위를 모르거나, `PRE_PUSH_MODE=full`이거나, 선언된 입력이 저장소에 없으면 실행합니다.
   `deploy/quadlet/` 변경·범위 미상·`full`이면 중앙 Quadlet 원본도 `quadlet -dryrun`으로 생성합니다.
3. stack lint 규칙·주석 금지 검사(`verify-tools.sh scan`)와 형식 검증(`verify-tools.sh formal`)을 실행하고, Rust 입력(`Cargo.*`, lint 설정, `hololive/`, 게이트 스크립트)이 바뀌었으면 `rust-gate.sh`로 fmt·clippy·일회용 PostgreSQL·Valkey 시험을 실행합니다.
   이어 `scripts/ci/local-ci.sh`를 실행합니다. architecture gate, `hololive-scripttest`의 fmt·clippy, collector·hololive-api·alarm-worker production 빌드와 산출물 검사, X Spaces helper 시험과 PostgreSQL 용량 검사를 실행합니다. 배포·runtime 스크립트 시험은 `run-script-tests.sh`로 실행합니다.
   스크립트 시험 대상은 바뀐 경로로 고릅니다(`scripttest_packages_for`). 수동 실행은 staged·unstaged·untracked 입력도 포함하며, `full` 또는 미상 범위는 전체 시험을 선택합니다.
4. collector 또는 helper 설치기 변경·범위 미상·`full`이면 YouTube.js helper의 typecheck와
   테스트를 실행합니다.
5. 의존성 hygiene으로 `rust-gate.sh --audit`(`cargo audit`·`cargo deny`)을 실행합니다.

pre-push hook이 넘긴 정확한 push 범위(`BASE_SHA..HEAD_SHA`)가 있고 `full` 모드가 아니며, 그 범위의 변경이
문서와 `VERSION`·`hololive/hololive-api/VERSION`·`hololive/hololive-alarm-worker/VERSION`뿐이면
이 저장소 게이트는 Python을 준비하지 않고 2~5단계를 건너뜁니다. 상위 스택 훅의 비밀 게시 검사는 그대로 실행합니다.