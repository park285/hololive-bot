# Scripts

루트 `scripts/`는 현재 11개 영역을 운영합니다: `ci/`, `architecture/`, `build/`, `deploy/`, `experiments/`, `logs/`, `review/`, `runtime/`, `maintenance/`, `systemd/`, `verify/`. 스크립트 동작 시험은 Rust 시험 크레이트 `hololive/hololive-scripttest`가 소유합니다.

GitHub Release 게시·본문 수정: `bash scripts/publish-release.sh <tag> <previous-tag> [preview|create|edit]`. 기본은 미리보기이며 [릴리즈 runbook](../docs/current/runbooks/release.md)의 승인·검증 절차를 따릅니다.

## 1. ci/
로컬 CI gate 진입점입니다. `build-all.sh`는 image build(`podman build`) 전에 이 gate를 실행합니다.

- `./scripts/ci/local-ci.sh`

기본 게이트는 architecture gates, Rust 워크스페이스 게이트(`scripts/ci/rust-gate.sh`: `cargo fmt --check`, clippy 게이트, 일회용 PostgreSQL·Valkey에 대한 `cargo test --workspace --locked`, 스크립트 시험 크레이트 제외), 스크립트 시험 크레이트의 fmt·clippy, collector·hololive-api·alarm-worker production 빌드와 산출물 검사, X Spaces helper 시험, PostgreSQL 용량 검사를 포함합니다. 스크립트 동작 시험은 `bash scripts/ci/run-script-tests.sh`로 제품 시험과 분리해 실행하며 시험 병렬도 4를 적용합니다. 비경쟁 전용 시험과 게시 전 범위 판정은 [CI 게이트](../docs/current/architecture/ci-gates.md)와 [게시 절차](../docs/current/architecture/self-hosted-ci.md#차단-게이트)를 따릅니다.

`pre-push-gate.sh`는 변경 범위를 확인할 수 있으면 버전 파일이나 검사 스크립트가 바뀔 때 릴리스 버전을 검사합니다. 문서·버전만 바뀌면 Python 준비와 제품 검사를 생략합니다. 전체 모드(`FULL_PRE_PUSH=true`)에서는 전체 Rust 검사와 배포 스크립트 검사, 로컬 CI, 의존성 감사를 실행합니다.

토폴로지, PostgreSQL 용량, Rust 산출물 검사는 기존 `.sh` 명령으로 실행합니다. 각 명령은 저장소에 고정한 Python으로 같은 이름의 `.py` 파일을 실행합니다. `verify-epoch4-lineage.sh`가 임시 DB에서 사용하는 합성 마이그레이션과 초기화 SQL은 [testdata/epoch4](ci/testdata/epoch4)에 있습니다.

## 2. architecture/
PR/릴리스 전 제품 결함 게이트와 운영 검증 기록 렌더링 도구입니다. 공개 GitHub Release 본문은 [릴리즈 runbook](../docs/current/runbooks/release.md)의 GitHub 자동 생성 절차를 따릅니다. `render-release-notes.sh`는 별도 운영 기록용입니다.

- 표준 진입점: `./scripts/architecture/ci-boundary-gate.sh`
- 검사별 유지 근거: [CI gates](../docs/current/architecture/ci-gates.md)

## 3. deploy/
중앙 Quadlet 설치와 AP 배포 스크립트입니다.

중앙 호스트에서 `postgres-endpoint.sh`와 `quadlet-environment.py`는 함께 설치됩니다. 이 변경을 처음 반영할 때는 전체 동기화가 필요합니다. 기존 설치와 파일이 다르면 애플리케이션 전용 및 Valkey 전용 동기화는 중단됩니다. 오사카 배포는 승인된 도구 리비전의 `ap-host-native-window.py`를 원격 Bash에 함께 전송합니다.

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
두 형식의 리뷰 번들은 저장소에 고정한 Python으로 `review-bundle.py`를 실행합니다. 파일 목록과 해시 계산은 내보내기와 검증에서 같은 규칙을 사용합니다.

- `./scripts/review/export-source-bundle.sh [output_dir] [allowlist_file]`
- `./scripts/review/export-full-bundle.sh [output_dir]`
- `INCLUDE_UNTRACKED=true ./scripts/review/export-full-bundle.sh [output_dir]`
- `./scripts/review/verify-full-bundle.sh <bundle.tar.gz> [trusted_manifest_or_checksum_file]`

full exporter는 현재도 `mode: full`과 합산 `content_sha256` manifest를 만듭니다.
verifier의 `legacy` 명칭 분기는 이 현행 생산 형식이며 제거하지 않습니다.
source exporter의 `hololive-review-bundle-v1`도 같은 verifier로 검증합니다.

## 6. runtime/
운영 중 런타임 상태 조회와 보정 작업에 사용하는 스크립트입니다. 알림 상태 조회와 requeue는 `sql/alarm-dispatch/`를, retention은 알림 워커의 삭제 쿼리를 읽습니다. PostgreSQL 진단은 `sql/pg-hotpath/`와 알림 워커의 실제 쿼리를 읽습니다. 워커 쿼리를 상대 경로로 찾으므로 저장소 구조를 유지해야 합니다.

- `./scripts/runtime/pg-hotpath-explain-snapshot.sh --print-sql`로 DB에 연결하지 않고 실행할 SQL을 확인합니다. [실행 절차](../docs/current/runbooks/release.md#postgresql-hot-path-plan-gate)를 따릅니다.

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
