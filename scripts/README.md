# Scripts

루트 `scripts/`는 현재 12개 영역을 운영합니다: `ci/`, `architecture/`, `build/`, `deploy/`, `experiments/`, `logs/`, `review/`, `runtime/`, `maintenance/`, `scripttest/`, `systemd/`, `verify/`.

GitHub Release 게시·본문 수정: `bash scripts/publish-release.sh <tag> <previous-tag> [preview|create|edit]`. 기본은 미리보기이며 [릴리즈 runbook](../docs/current/runbooks/release.md)의 승인·검증 절차를 따릅니다.

## 1. ci/
로컬 CI gate 진입점입니다. `build-all.sh`는 image build(`podman build`) 전에 이 gate를 실행합니다.

- `./scripts/ci/local-ci.sh`

기본 게이트는 architecture gates, Rust 워크스페이스 게이트(`scripts/ci/rust-gate.sh`: `cargo fmt --check`, clippy 게이트, 일회용 PostgreSQL·Valkey에 대한 `cargo test --workspace --locked`), `scripts/scripttest`의 `GOWORK=off` tidy·vet·golangci-lint, collector·hololive-api·alarm-worker production 빌드와 산출물 검사, X Spaces helper 시험, PostgreSQL 용량 검사를 포함합니다. `GOTOOLCHAIN` 기본값은 `auto`이며 명시한 값은 유지합니다. 스크립트 동작 시험은 `bash scripts/ci/run-script-tests.sh`로 제품 시험과 분리해 실행하며 패키지 병렬도 1, 시험 병렬도 4를 적용합니다. 비경쟁 전용 시험과 게시 전 범위 판정은 [CI 게이트](../docs/current/architecture/ci-gates.md)와 [게시 절차](../docs/current/architecture/self-hosted-ci.md#차단-게이트)를 따릅니다.

`pre-push-gate.sh`는 변경 입력에 맞춰 릴리스 판본·배포 스크립트를 검사하고, 전체 모드(`FULL_PRE_PUSH=true`)에서는 Rust 입력이 바뀌었을 때 `rust-gate.sh`를, 끝에 의존성 감사 `rust-gate.sh --audit`(`cargo audit`·`cargo deny`)를 실행합니다. 정확히 문서·버전만 바뀌면 Python 준비와 제품 검사를 생략합니다.

## 2. architecture/
PR/릴리스 전 제품 결함 게이트와 운영 검증 기록 렌더링 도구입니다. 공개 GitHub Release 본문은 [릴리즈 runbook](../docs/current/runbooks/release.md)의 GitHub 자동 생성 절차를 따릅니다. `render-release-notes.sh`는 별도 운영 기록용입니다.

- 표준 진입점: `./scripts/architecture/ci-boundary-gate.sh`
- 검사별 유지 근거: [CI gates](../docs/current/architecture/ci-gates.md)

## 3. deploy/
중앙 Quadlet 설치와 AP 배포 스크립트입니다.

- `sudo ./scripts/deploy/sync-opt-current.sh` - 중앙 배포 트리·Quadlet unit·prestart 설치(`deploy/quadlet/README.md`)
- `scripts/deploy/quadlet-prestart.sh` - 중앙 unit의 ExecStartPre/ExecCondition helper
- `sudo /opt/hololive-bot/compose/current/scripts/deploy/quadlet-redeploy-service.sh <hololive-api|hololive-alarm-worker> <image> [<api-image>]` - 중앙 API·worker image를 교체합니다. 활성화 전에 migration을 실행하고 이전 pair를 보존하며 자동 복구하지 않습니다.
- `sudo /opt/hololive-bot/compose/current/scripts/deploy/quadlet-rollback-service.sh <release> [--check|--apply]` - 보존한 이전 pair를 검사합니다. `--apply`에는 별도 승인이 필요합니다.
- 원격 AP(`collector` fleet) 호스트 운영: `scripts/deploy/ap-hosts/<host>.conf` 기반
  - Osaka native: `./scripts/deploy/ap-host-native-deploy.sh osaka [--dry-run|--apply]`
  - `./scripts/deploy/ap-completion-check.sh <host>`
  - Osaka native rollback: `./scripts/deploy/ap-host-native-rollback.sh osaka [--dry-run|--apply]`
- Quadlet collector b(iris-seoul)·c(중앙): `PO_<B|C>_SSH_TARGET=<host> APPROVE_PO_<B|C>_DEPLOY=true ./scripts/deploy/po-central-cutover.sh <b|c> deploy`, `check|rollback <backup>`

## 4. logs/
Compose 로그 조회/테일/보조 미러링 단일 진입점입니다.

- `./scripts/logs/logs.sh query <service>`
- `./scripts/logs/logs.sh tail <service>`
- `ENABLE_LOG_AUX_FILES=1 ./scripts/logs/logs.sh backfill <service>`
- `ENABLE_LOG_MIRROR=1 ./scripts/logs/logs.sh stream start`
- `ENABLE_LOG_MIRROR=1 ./scripts/logs/logs.sh dump`
- `./scripts/logs/logs.sh prune`
- `./scripts/logs/logs.sh canary`
- `ENABLE_LOG_AUX_FILES=1 ./scripts/logs/logs.sh canary-cron`
- `./scripts/logs/ap-logs.sh <host> [collector|all]`

## 5. review/
리뷰 전달용 source/full bundle export와 사후 검증 스크립트입니다.

- `./scripts/review/export-source-bundle.sh [output_dir]`
- `./scripts/review/export-full-bundle.sh [output_dir]`
- `INCLUDE_UNTRACKED=true ./scripts/review/export-full-bundle.sh [output_dir]`
- `./scripts/review/verify-full-bundle.sh <bundle.tar.gz>`

full exporter는 현재도 `mode: full`과 합산 `content_sha256` manifest를 만듭니다.
verifier의 `legacy` 명칭 분기는 이 현행 생산 형식이며 제거하지 않습니다.
source exporter의 `hololive-review-bundle-v1`도 같은 verifier로 검증합니다.

## 6. runtime/
운영 중 런타임 상태 조회와 안전한 보정 작업용 스크립트입니다.

- `./scripts/runtime/alarm-dispatch-outbox-status.sh`
- `./scripts/runtime/alarm-dispatch-outbox-requeue.sh`
- `./scripts/runtime/alarm-dispatch-outbox-retention.sh`
- `./scripts/runtime/set-iris-base-url.sh`

## 7. maintenance/
수동 적용용 PostgreSQL 유지보수 SQL과 정리 도구입니다.

- `hololive_msa_hot_path_observability.sql`
- `prune-ap-artifacts.sh` - `ap-host-native-deploy.sh`가 남긴 빌드 페이로드를 최신 N개만 남기는 수동 정리(기본 dry-run)

## 8. systemd/
호스트 배포용 systemd unit 정본입니다.

- 중앙 container unit은 `deploy/quadlet/hololive-bot/`(Quadlet)이 소유합니다. `admin-dashboard-ingress-firewall.service`는 여기 있습니다.
- `hololive-daily-log-rollup.service`/`.timer`
- `hololive-main-log-mirror@.service`/`.timer`
- `admin-dashboard-ingress`는 중앙 Quadlet의 host-networked Nginx 컨테이너로 중앙 단축 링크 `100.100.1.8:30192`만 제공합니다. 관리 앱은 iris-seoul의 Iris Console(`iris-console.service`)이 소유합니다.

정리 원칙:
- retired/no-op 스크립트는 유지하지 않습니다.
- 운영 표준 진입점은 README와 runbook에 문서화된 것만 남깁니다.
