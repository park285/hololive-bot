# Hololive Bot

홀로라이브(Hololive) 버튜버 방송 알림 및 종합 운영 관리 플랫폼입니다.

카카오톡(KakaoTalk) 챗봇으로 실시간 방송 알림, 방송 스트리밍 상태 조회, 멤버 소식 제공, 시스템 원격 관리 기능을 처리합니다.

본 문서는 저장소의 메인 가이드라인입니다. 시스템 설계 및 모듈 간 아키텍처 상세 사양은 [PROJECT_MAP.md](docs/current/PROJECT_MAP.md)를, 서비스별 배포·복구 절차는 [Current Runbooks](docs/current/runbooks/README.md)를 최우선 사양(SSOT)으로 삼습니다.

---

## 주간 일정 포스터

`!스케쥴 미코`처럼 멤버 이름으로 이번 주 포스터를 조회합니다. 카드 디자인은 채팅에서 고르지 않습니다. 관리자는 Iris Console의 **홀로라이브 → 멤버 관리**에서 멤버별로 **기존** 또는 **궤도**를 저장합니다. 다음 조회부터 적용되며 다른 멤버에게 영향을 주지 않습니다. 최초 설정은 소피아만 궤도이고 나머지는 기존입니다.

궤도 카드는 하루 방송을 시간순으로 묶고 1~8장의 PNG를 한 앨범으로 보냅니다. 이미지 예산(8장·개별 20 MiB·합계 30 MiB·공유 작업 12초)을 넘거나 명령의 남은 시간 중 ¾ 안에 이미지를 준비하지 못한 경우, 또는 참가자·태그를 생략해야 하는 편성은 전체 일정을 `schedule.txt` 하나로 보냅니다. `!일정`은 별도의 일정 조회 명령입니다.

`!스케쥴 아소비`처럼 그룹 이름을 쓰면 그 그룹의 졸업하지 않은 멤버 카드를 한 앨범으로 묶어 보냅니다. `!라이브`·`!예정`·`!일정`·`!방송이력`·`!방송시간`도 그룹 이름을 받습니다. 받는 이름과 응답 모양은 [그룹 조회](docs/current/services/hololive-api.md#그룹-조회)에 있습니다.

## 시스템 아키텍처 (Architecture Overview)

본 플랫폼은 Go 기반으로 구현된 **3개의 독립된 애플리케이션 런타임 서비스**(`hololive-api`, `alarm-worker`, `collector`)로 구성됩니다. 중앙 호스트의 `hololive-api`, `alarm-worker`, collector `c`는 rootful Podman Quadlet([deploy/quadlet](deploy/quadlet/README.md))으로, Seoul collector `b`는 iris-seoul rootful Podman Quadlet([deploy/podman/iris-seoul](deploy/podman/iris-seoul/README.md))으로 실행합니다. Osaka collector `a`와 Osaka2 collector `d`는 host-native systemd로 실행합니다. `hololive-api`는 bot/admin plane과 YouTube consume plane을 단일 프로세스에서 호스팅합니다.

현재 배포 대상과 실행 방식은 [PROJECT_MAP](docs/current/PROJECT_MAP.md)과 [Deployment Baseline](docs/current/DEPLOYMENT_BASELINE.md), 작업 절차는 [Current Runbooks](docs/current/runbooks/README.md)를 따릅니다. 과거 기록과 설계 문서의 전환 절차를 현재 배포 작업으로 실행하지 않습니다.

### 런타임 컴포넌트 일람 (Runtime Services)

| 런타임 모듈명 | 소스 디렉토리 | 중앙 컨테이너명 | 가동 포트 | 주요 역할 |
|---|---|---|---:|---|
| hololive-api | hololive-api | hololive-api | 30001/30006 | bot/admin/YouTube plane 통합 런타임: Kakao/Iris 웹훅 라우팅·챗 명령어 파싱(bot), 관리자 API 컨트롤 플레인(admin), YouTube observation 소비·정본 저장(YouTube) |
| alarm-worker | hololive-alarm-worker | hololive-alarm-worker | 30007 | 방송 정보 주기적 분석, 발송 대기열 소비 및 Iris outbound 호출 |
| collector | hololive-collector | hololive-collector-c | 30005/15/25/35 | 유튜브 수집 AP fleet: fetch/normalize/lease/Publish. PostgreSQL만 소비하며 Valkey를 요구하지 않습니다. |

### 공유 라이브러리 (Shared Libraries)

* **hololive-shared:** 홀로라이브 도메인 도큐먼트, 데이터 스키마 및 공통 비즈니스 로직 정의
* **shared-go:** 중립 logging·runtime·보안 계약은 `/v2`, 환경·문자열은 `/core`, PostgreSQL은 `/postgres`, H3·probe는 `/transport`가 소유합니다. 각 업무 모듈은 필요한 경계만 요구합니다.

### 핵심 데이터 흐름 (Core Flow)

* 인바운드 메시지 처리: `Iris Core -> hololive-api (bot plane) -> Command/Service -> PostgreSQL & Valkey`
* 실시간 알림 발송: `alarm-worker -> PostgreSQL dispatch outbox (Valkey wakeup) -> alarm-worker egress -> Iris Core -> 카카오톡`
* 유튜브 신작 감지: `collector -> source_observations -> hololive-api YouTube plane -> alarm-worker`

Iris 연결은 `iris-client-go/v6`(판본은 각 module `go.mod`)를 사용하며 기동 epoch 인증을 지원하는 Iris가 필수입니다.
SDK는 보호 호출 전 같은 H3/TLS 대상의 공개 `GET /auth/epoch`를 조회·검증·캐시하고
bootstrap 실패 시 보호 요청을 보내지 않으며 구형 인증으로 대체하지 않습니다.
`401`과 검증된 `AUTH_EPOCH_MISMATCH`가 함께 온 경우만 원래 deadline·본문·`ClientRequestID`를 유지해
논리 호출당 최대 한 번 epoch를 갱신하고 재서명합니다. 일반 401·5xx·전송 오류는 이 인증 복구 경로로
재시도하지 않으며 기존 owner 재시도·handoff·결과 불명·webhook v3·inbox 계약은 그대로입니다.
새 Iris와 소비자를 같은 배포 창에서 교체하고 롤백도 인증 호환 조합으로 수행해야 합니다. 일정표 파일 응답(`text_file`)을 기록하기 전에 모든 봇 outbox 발송기를 해당 형식을 읽는 버전으로 전환하세요. 구버전으로 되돌릴 때는 새 명령 수신을 멈추고 미발송 파일 응답을 먼저 정산하세요.
`hololive-api`는 PostgreSQL에 서명 nonce를 예약합니다. Valkey가 비워져도 아직 유효한 서명의 재사용을 허용하지 않으며, DB 오류는 admission 전에 요청을 거절합니다.

---

## 모듈 경로 계약 (Module Path Contract)

`hololive/*`의 다섯 `go.mod`가 쓰는 `github.com/kapu/*` 모듈 경로는 go.work 전용 계약이다. 이 경로는 루트 `go.work`와 각 `go.mod`의 `replace ../…` 지시문으로만 해석되며 `go get`으로 받을 수 없다. 다섯 업무 모듈 분리는 루트 `go.work`의 `use` 목록이 소유하며 이 목록에서 빠진 모듈은 아래 `go build`/`go test` 명령에서 바로 해석 실패한다. 외부 소비자가 없으므로 원격 경로와 맞추지 않는다. 이 계약은 2026-12-01 이후 재검토한다. 계기는 `hololive-shared`가 contracts·domain·다중 소비자 패키지만 남아 모듈 수 축소가 가능해지거나 외부 소비자가 hololive 모듈을 `go get`으로 가져와야 하는 경우다.

다섯 업무 모듈은 shared-go의 `/v2 v2.25.0`과 `/postgres v1.0.3`을 고정합니다. `hololive-dbtest`를 제외한 네 모듈은 `/core v1.0.0`과 `/transport v1.0.1`도 사용합니다. 개발용 `go.work`에서 형제 소스를 읽더라도 운영 이미지와 격리 CI는 각 모듈의 정식 tag와 `go.sum`으로 빌드합니다. [릴리스 수용 기준](docs/current/runbooks/release.md#1921-의존성-수용-기준)은 Hololive inbox와 공용 pgstore의 전환 조건을 구분합니다.

세 runtime의 `--check-worker-profile`은 같은 runtime 환경과 로컬 CA를 받아 profile 관계·DB 옵션·제어 예약을 무접속으로 검증합니다. 출력은 기존 식별 형식을 유지하며 성공이 원격 TLS·권한의 증거는 아닙니다. 로그는 임의 map/slice 대신 승인된 최소 필드와 count를 같은 키 아래 typed group으로 투영합니다.

## 개발 및 검증 (Development & Test)

### 사전 요구 사양 (Prerequisites)

* Go 1.27 계열
* PostgreSQL (영속 저장소)
* Valkey (세션 및 큐)
* Podman (image build, 통합 검증, 중앙 Quadlet 운영)

### 1. 전체 소스 코드 컴파일 (Build)

```bash
go work sync
make -C ../shared-go build
go build \
  ./hololive/hololive-shared/... \
  ./hololive/hololive-api/... \
  ./hololive/hololive-alarm-worker/... \
  ./hololive/hololive-collector/... \
  ./hololive/hololive-dbtest/...
```

### 2. 전체 단위 테스트 실행 (Test)

```bash
go test ../shared-go/... \
  ./hololive/hololive-shared/... \
  ./hololive/hololive-api/... \
  ./hololive/hololive-alarm-worker/... \
  ./hololive/hololive-collector/...
```

* 아키텍처 가드레일 정적 검사:
  ```bash
  ./scripts/architecture/ci-boundary-gate.sh
  ```
* 로컬 통합 품질 게이트: `./scripts/ci/local-ci.sh`

`scripts/architecture/check-sql-ownership.sh`는 SQL 소유권과 함께 지정 경로의 시계 선택을 검사합니다.
Collector `joblease/queries/repository_lease_*`와 alarm의 member fence·sending·실패 전이는
`clock_timestamp()`를, collector 후보·target·현재 projection 및 API의 collection/live-check/time-finalization
조회는 `statement_timestamp()`를 사용합니다. 정확한 경로 규칙은 검사기의 `CLOCK_QUERY_POLICIES`가 소유합니다.
주석·문자열은 제외하며 그 밖의 기록용 `NOW()`나 기존 migration을 일괄 금지하지 않습니다.
이 검사는 DB 경합 시험이 다루는 잠금 완료·시각 채취 순서나 호출자 트랜잭션을 증명하지 않습니다.

트리거 집계와 원본의 운영 정합 확인은 [API runbook](docs/current/runbooks/hololive-api.md#동기-집계-정합-확인)을 따릅니다.
dbtest와 진단은 `scripts/maintenance/queries/*_drift.sql`의 독립 오라클을 공유합니다.

`hololive-dbtest`와 로컬 CI가 생성하는 임시 PostgreSQL은 `/var/lib/postgresql`을 tmpfs에 두고
`fsync`·`synchronous_commit`·`full_page_writes`를 끕니다. 빌드 호스트의 디스크 쓰기를 줄이는
테스트 전용 설정이며 컨테이너 중지 시 데이터가 사라지고 crash durability 검증에는 사용할 수 없습니다.
외부 `TEST_DATABASE_URL`과 운영 PostgreSQL 설정은 변경하지 않습니다.

DB 기준선은 epoch-3입니다. 기존 epoch-2 DB는 372 head의 233개 파일명·checksum 원장이 모두 일치할 때만 전환합니다.
부분 적용 백업은 이전 릴리스로 먼저 올려야 하며 신규 migrator 실행 후의 롤백은 전환 전 백업의 별도 복원이 필요합니다.
[적용·복구 규약](hololive/hololive-api/scripts/migrations/CONVENTIONS.md)을 먼저 확인합니다.

```bash
go test ./hololive/hololive-dbtest/... \
  ./hololive/hololive-api/internal/migrationrunner/... \
  ./hololive/hololive-api/cmd/db-migrate/...
```

`./build-all.sh`는 이미지 빌드 전에 `local-ci.sh`를 실행합니다. 아키텍처 게이트도 그 안에 있으므로 두 명령을 사전 단계로 연달아 실행할 필요가 없습니다. 배포·로그·빌드 스크립트 동작 시험(`scripts/scripttest`)은 `local-ci.sh`에서 제품 race 시험과 별도로 실행합니다. `bash scripts/ci/run-script-tests.sh`로 직접 실행할 수 있으며 패키지 병렬도는 1, 시험 병렬도는 4로 제한합니다. 게시 전에는 스택 훅이 `scripts/ci/pre-push-gate.sh`를 호출해 해당 로컬 검사에 Python 스크립트 시험, 운영 이미지 스캔 목록 검사와 `govulncheck`를 더합니다. 개발 중에는 변경한 경로의 검사를 선택하고 릴리스에서는 [전체 검증 절차](docs/current/runbooks/release.md#버전-관리)를 따릅니다.

---

## 운영 배포 절차 (Deployment)

운영계 배포 및 롤아웃은 아래 배포 스크립트로 모듈별로 안전하게 진행됩니다.

11.0.0 worker/DB 전환은 구 프로필 호환 10.2.0의 실제 수용 뒤에만 진행합니다.
[단일 settings schema·pairing·DB 정책 순서](deploy/compose/README.md#worker-settings-cutover-1100)를
따르며 source 통합을 운영 수용으로 간주하지 않습니다. epoch-3 전환은 위 migration 규약을 따르며
구 manifest로 되돌리지 않습니다. Role limit은 네 collector의 max 7 수용 뒤
rollout 소유자만 활성화합니다.

```bash
# 전체 production image를 podman build (clean tree면 revision label을 검증)
./build-all.sh --no-bump --build-only

# 개별 image만 빌드
./build-all.sh --no-bump hololive-api
```

중앙 배포(image 전송·Quadlet 기동)는 [릴리즈 runbook](docs/current/runbooks/release.md)을 `hololive-bot-ops`로 라우팅하십시오.

원격 인프라 노드(`collector-b`) 작업은 [collector runbook](docs/current/runbooks/collector.md)을 `hololive-bot-ops`로 라우팅하십시오.

---

## 서비스 상태 진단 (Logs & Health Check)

* 로그 분석 표준(SSOT): 개발 및 문제 원인 추적 시 각 서비스의 표준 출력/표준 에러(stdout/stderr)를 1순위 데이터로 다룹니다. 중앙과 iris-seoul collector b는 journald(`journalctl -u <unit>`), host-native a와 kapu Quadlet d도 journald입니다.
* 로컬 파일 로그: 디버깅 시 참고용 보조 미러 정보로만 취급합니다.

### 서비스별 상태 진단 엔드포인트

| 런타임 모듈 | 상태 검증 URI (Health Check) |
|---|---|
| hololive-api (bot) | `https://127.0.0.1:30001/health` via container `./bin/healthcheck` |
| hololive-api (admin) | `https://127.0.0.1:30006/health` via container `./bin/healthcheck` |
| alarm-worker | `https://127.0.0.1:30007/health` via container `./bin/healthcheck` |
| collector | `https://127.0.0.1:30025/ready` via container `./bin/healthcheck` (Main 노드) |

```bash
# 중앙 unit 상태 점검
sudo systemctl status hololive-api.service hololive-alarm-worker.service hololive-collector-c.service

# 실시간 로그
sudo journalctl -u <unit>.service -f

# 특정 시점 범위의 로그 필터링 쿼리
./scripts/logs/logs.sh query <service_name> --since 1h --limit 1000
```

---

## 연관 기술 문서 (Related Documentation)

* [**docs/README.md**](docs/README.md) - 전체 기술 문서 보관용 인덱스
* [**docs/current/PROJECT_MAP.md**](docs/current/PROJECT_MAP.md) - 현 시점의 전체 런타임 및 아키텍처 인벤토리 맵 (SSOT)
* [**docs/current/SERVICE_OWNERSHIP.md**](docs/current/SERVICE_OWNERSHIP.md) - 서비스 모듈별 관리 소유권 명세
* [**docs/current/CONTRACT_MAP.md**](docs/current/CONTRACT_MAP.md) - 각 컴포넌트 간 통신 규격 프로토콜 계약 지도
