# `hololive-api` Rust 전환 구현·패키징 및 리뷰 인계

## 1. 개요 및 현재 상태

- **브랜치 / 기준 커밋**: `feat/holo-api-config-admin-runtime` (`origin/main` `a014bdf7f` 기준)
- **누적 변경 규모**: 로컬 커밋 6건 (`65de76bd5`..`7c08fa65f`), 106개 파일 `+12,139/-465`, `Cargo.lock` 무변경
- **완료 범위**:
  - H12 적대적 리뷰 결함 보강 및 회귀 테스트 추가
  - H13a 설정·준비상태·Admin 런타임·`source-observation-replay-epoch` CLI 구현
  - H13b Bot Plane durable 런타임·웹훅·short-link·Prometheus 메트릭 구현
  - H14 통합 3-Plane 앱 조립(`app`) 및 `hololive-api` 메인 바이너리(`cmd`) 구현
  - H15 Rust 릴리스 빌드·산출물 검증 스크립트 및 multi-stage `Dockerfile` 전환
  - `rust-gate.sh` 전체 워크스페이스 통과 및 릴리스 산출물 바이너리 스모크 확인
- **미실행 범위**:
  - 전체 Rust 전환 코드 최종 리뷰: 수행했습니다. 결과와 개선 방향은 [리뷰 인계 문서](2026-12-08-hololive-rust-migration-review-handoff.md)에 있습니다.
  - 실제 Podman/Docker 컨테이너 이미지 빌드 및 컨테이너 기동 시험
  - 원격 `git push`, PR 생성, 릴리스(`VERSION`/태그), 운영 컷오버
  - 운영 컷오버 완료 후 기존 Go 코드·빌드 자산 삭제 및 현행 문서의 Go 병기 정리

## 2. 슬라이스별 로컬 커밋 요약

| 커밋 | 슬라이스 | 변경 요약 | 규모 |
|---|---|---|---|
| `65de76bd5` | H12 보강 | `fix(api): H12 적대적 리뷰 결함 수정 및 회귀 테스트를 보강함` | 31 files, `+1169/-213` |
| `8a8569bb9` | H13a | `feat(api): H13a 설정·준비상태·어드민 런타임 및 replay-epoch CLI를 구현함` | 33 files, `+3828/-77` |
| `1251c0db5` | H12/H13a 보강 | `fix(api): 일정 알림 lease fencing·달력 캐시 경쟁·오류 보존 및 준비상태 취소를 보강함` | 16 files, `+1335/-86` |
| `53097d87d` | H13b | `feat(api): H13b Bot Plane durable 런타임·웹훅·short-link 및 메트릭을 구현함` | 22 files, `+4162/-44` |
| `4be8b04f8` | H14 | `feat(api): H14 통합 3-Plane 앱 조립 및 hololive-api 메인 바이너리를 구현함` | 11 files, `+1112/-1` |
| `7c08fa65f` | H15 | `build(api): H15 hololive-api Rust 빌드 스크립트 및 Dockerfile로 전환함` | 4 files, `+574/-85` |

## 3. Rust 아키텍처 및 모듈 맵 (`hololive/hololive-api/`)

### 3.1 최상위 라이브러리 모듈 (`src/lib.rs`)

`acl`, `activity`, `admin`, `alarmhttp`, `app`, `bot`, `cmd`, `config`, `db_migrate`, `gemini`, `migration_runner`, `migrations`, `netguard`, `officialidentity`, `readiness`, `replay_epoch`, `scheduleposter`, `templateview`, `youtube`

### 3.2 바이너리 타깃 (`src/bin/`)

| 바이너리 | 용도 | 비고 |
|---|---|---|
| `hololive-api` | 통합 3-Plane 메인 서버 바이너리 | `--check-worker-profile`, `--check-config`, 3개 DB(`bot`/`admin`/`youtube_plane`) preflight, `hololive-api.log`, 멀티스레드 Tokio, 빌드·종료 각 30초 타임아웃 (`src/cmd.rs`) |
| `hololive-api-healthcheck` | 컨테이너 헬스/레디 프로브 | 이미지 내 `./bin/healthcheck` 경로로 설치 |
| `source-observation-replay-epoch` | replay epoch one-shot 활성화 CLI | 마이그레이션·컷오버 절차용 |
| `bot-durable-admin` | Bot SQLite durable 저장소 운영 CLI | inbox/outbox/command 점검·관리 |
| `db-migrate` | PostgreSQL 마이그레이션 러너 | `--features deployment-only` 빌드 전용 |

### 3.3 3-Plane 조립 및 수명 주기 (`src/app.rs`, `src/app/{infra,workers,planes}.rs`)

- **공유 인프라 (`infra.rs`)**: PostgreSQL 풀 3개(`bot`, `admin`, `youtube_plane`), 프로세스 단일 `Valkey`·`Acl`·`holodex::Provider`+공식 일정 서비스, `workercontract::Registry` 3개 워커 등록 및 봉인(`workers.rs`), 통합 Prometheus `Sources`, `OnCardDataChanged` 콜백을 조립합니다.
- **기동·종료 순서 (`planes.rs`)**: 기동은 `youtube` → `admin` → `bot` 순서로 시작하고, 종료 시 `30s` 예산 안에서 `bot` → `admin` → `youtube` 역순으로 중지·합류한 뒤 PostgreSQL 풀을 닫습니다.

### 3.4 Bot Plane durable 런타임 (`src/bot/runtime.rs`, `src/bot/runtime/`)

- **SQLite durable 워커 루프 (`durable.rs`, `durable/{inbox,outbox,handoff,maintenance,worker_loop}.rs`)**: `bot_webhook_inbox` 적재·실행, `bot_reply_outbox` Iris `202` admission 및 `ObservedReplyOutbox` 관찰, `handoff.rs` 기반 `/reply-status` 조정, `maintenance.rs` 주기 정리·스냅샷 갱신을 수행합니다.
- **웹훅·short-link·메트릭 (`webhook.rs`, `shortlink.rs`, `server.rs`, `metrics.rs`)**: Iris 웹훅 서명(v3)·nonce 검증, `hololive-shared` `httpserver`의 `Surface::Public` / `Router::extra_only` / `Bound::bind_with_short_link` 기반 short-link 제공, `:30091/metrics` 평문 Prometheus 노출을 담당합니다.

### 3.5 주요 안정성 보강 (`1251c0db5`)

- **일정 알림 Outbox 결정적 멱등성 및 Lease Fencing**: `OrdinalTracker` 기반 증가 카운터를 제거해 재시도·부분 실패 뒤에도 동일한 Outbox 키를 유지하고, `scheduleposter/queries/claim_notice.sql`·`settle_notice.sql` 및 `notices.rs`에 lease 소유·세대 검증을 추가했습니다.
- **달력 캐시·멤버 오류·Iris 준비상태 취소**: `bot/orchestration/cached_calendar.rs` singleflight 경쟁을 수정했고, `hololive-shared/src/member.rs`에서 PostgreSQL·타임아웃·패닉 복구·취소 오류를 `Aliases` JSON 오류로 뭉개지 않도록 typed 오류를 보존했으며, `bot/orchestration/lifecycle.rs`의 Iris ping에 `CancellationToken`과 전체 대기 deadline 상한을 적용했습니다.

## 4. 빌드·산출물·컨테이너 패키징 (H15)

- [build-hololive-api.sh](../../../scripts/build/build-hololive-api.sh): `cargo auditable build --locked --release` 기반으로 기본 기능 바이너리 4종(`hololive-api`, `hololive-api-healthcheck` → `./bin/healthcheck`, `source-observation-replay-epoch`, `bot-durable-admin`)과 `--features deployment-only --bin db-migrate`를 빌드합니다. `.hololive.cargo-lock`·`.hololive.bin` ELF 섹션을 추가하고 GLIBC `<= 2.39` 상한을 강제하며 `manifest.json`(schema v2)과 `sha256sums.txt`를 생성합니다.
- [check-hololive-api-artifact.sh](../../../scripts/build/check-hololive-api-artifact.sh): 5개 실행 파일 존재, ELF 머신·커스텀 섹션, GLIBC `<= --glibc-max`, `manifest.json`, `sha256sums.txt` 무결성을 검증합니다.
- [Dockerfile](../../../hololive/hololive-api/Dockerfile) 및 [Dockerfile.dockerignore](../../../hololive/hololive-api/Dockerfile.dockerignore): `rust:1.100.1-slim-trixie` 빌더와 `gcr.io/distroless/cc-debian13` 런타임 루트를 조합한 `FROM scratch` 최종 이미지(`USER 1000:1000`, `io.hololive-bot.outbox-schema="text-file-v1"`, `io.hololive-bot.notification-template="minijinja-v1"`, `HEALTHCHECK`, `ENTRYPOINT ["./bin/hololive-api"]`)로 전환했습니다.

## 5. 검증 결과 및 남은 작업 체크리스트

### 5.1 완료된 검증 (H15 최종 편집 이후)

- `cargo fmt --all -- --check`: 통과
- `bash scripts/ci/verify-tools.sh scan`: 통과 (주석 전면 금지 스캔)
- `cargo deny --locked check -D warnings`: 통과 (`advisories ok, bans ok, licenses ok, sources ok`)
- `shellcheck` / `sh -n` (`build-hololive-api.sh`, `check-hololive-api-artifact.sh`): 통과
- `RUST_TEST_THREADS=4 bash scripts/ci/rust-gate.sh`: 종료 코드 `0` (Clippy default + `--all-features`, 일회용 PostgreSQL 19 + TLS Valkey 포함 전체 워크스페이스 8개 크레이트 통과, 실패·무시 `0`건)
  - `hololive-api`: `1213` 통과 (바이너리 타깃 5종 각 `0`)
  - `hololive-shared`: `437` 통과
  - `hololive-alarm-worker`: `364 + 7 + 8` 통과
  - `hololive-collector`: `286 + 1 + 1` 통과
  - `hololive-render`: `109` 통과
  - `hololive-po-broker`: `66` 통과
  - `hololive-dbtest`: `23` 통과
  - `hololive-process`: `4` 통과
- 릴리스 산출물 검증 (`build-hololive-api.sh` + `check-hololive-api-artifact.sh --glibc-max 2.39`): 통과 및 `hololive-api --check-config` / `--check-worker-profile` 스모크 실행 확인
- `git diff --stat origin/main -- Cargo.lock`: 변경 없음

### 5.2 남은 작업 체크리스트

- [x] 전환된 `hololive-api` Rust 코드 전체 리뷰 수행: [리뷰 인계 문서](2026-12-08-hololive-rust-migration-review-handoff.md). 전환 차단 3건(4.1절)을 고친 뒤에 아래 컨테이너 검증으로 넘어갑니다. 미정독 영역은 그 문서 9절에 있습니다.
- [ ] `hololive/hololive-api/Dockerfile` 기반 실제 컨테이너 이미지 빌드·기동·healthcheck 검증
- [ ] 승인 후 원격 `git push`, PR 생성, 릴리스(`VERSION`/태그) 및 운영 컷오버
- [ ] 컷오버 안정화 후 기존 Go 레거시 코드·Go Dockerfile 잔재 제거 및 현행 문서의 Go 병기 정리
