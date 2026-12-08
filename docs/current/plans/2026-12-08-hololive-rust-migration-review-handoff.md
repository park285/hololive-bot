# Hololive Rust 이관 리뷰 결과와 개선 방향 인계

## 1. 목적과 기준 상태

이 문서는 Hololive Rust 이관분을 리뷰한 결과를 다음 작업자가 그대로 이어받을 수 있게 정리합니다. 무엇이 틀렸는지보다 어떤 방향으로 고쳐야 하는지를 먼저 적고, 지적 목록은 작업 묶음별로 뒤에 둡니다. 구현 내역 자체는 [구현·패키징 인계 문서](2026-12-08-hololive-api-rust-conversion.md)에 있습니다.

- **기준**: 브랜치 `feat/holo-api-config-admin-runtime`, HEAD `7c08fa65f`(`origin/main` `a014bdf7f` 위 로컬 커밋 6건), 2026-12-08.
- **리뷰 범위**: Rust 워크스페이스 8개 크레이트(`hololive-api`, `hololive-shared`, `hololive-alarm-worker`, `hololive-collector`, `hololive-render`, `hololive-po-broker`, `hololive-process`, `hololive-dbtest`), 공용 라이브러리 `shared-rs` 9개 크레이트, `iris-client-rs` 0.3.0의 웹훅·전송 경로, 빌드 스크립트·Dockerfile·quadlet 유닛.
- **방식**: 읽기 전용 탐색 에이전트를 1차 8개, 2차 14개 돌리고, 보고된 근거 줄을 리뷰어가 직접 대조했습니다. 코드는 수정하지 않았습니다.
- **표기**: "확인"은 리뷰어가 해당 줄을 직접 읽은 것, "추론"은 재현 테스트가 있어야 확정되는 것, "에이전트"는 대조하지 않은 에이전트 보고입니다.
- **경로 약어**: `api/` = `hololive/hololive-api/src/`, `shared/` = `hololive/hololive-shared/src/`, `aw/` = `hololive/hololive-alarm-worker/src/`, `col/` = `hololive/hololive-collector/src/`. 그 밖의 경로는 저장소 루트 기준입니다.

요약하면 Rust 코드는 게이트를 모두 통과하지만 지금 상태로는 운영 전환(컷오버)을 할 수 없습니다. 현재 배포 유닛으로는 기동이 실패하고(4.1절), 운영 계약 여러 개가 Go와 다르며(4.2절), 이관 규칙이 걷어내라고 한 Go 흉내 코드와 Go 소스 트리 의존이 많이 남아 있습니다(4.4절, 4.5절).

## 2. 판단 기준

기준은 메타 저장소 `.agents/workflows.md`의 Rust 절입니다. 2026-12-06부로 Go 내부 동작의 바이트 단위 동등성 목표를 폐기했고, 외부 프로토콜 계약만 지키며 Go 흉내 내부 심과 오라클은 걷어내고 Rust 네이티브 표준으로 전환합니다. 실패 경로는 하나만 두며, 재시도·대체 경로·오류 시 기본값은 계약과 독립된 근거가 있을 때만 허용합니다.

리뷰에서 어떤 코드를 남기고 어떤 코드를 걷어낼지는 아래 구분으로 판단했습니다.

| 구분 | 해당하는 것 | 처리 |
|---|---|---|
| 외부 계약 | 서비스 간 JSON, 해시되는 정규형, DB 스키마와 저장된 행, HTTP 상태·경로·헤더, 웹훅, 메트릭 이름·타입·라벨, 환경변수 이름과 허용 값, CLI 플래그와 종료 코드 | 유지하고 테스트로 고정 |
| Go 내부 동작 | 오류 문구, 로그 문장, Go 표준 라이브러리의 파싱·포맷 특이점, Go 영시각 같은 내부 표현 | 제거하고 테스트·픽스처도 함께 삭제 |
| 미정 | 카카오 응답 문구, 전환 기간에 Go와 공유하는 Valkey 캐시 키 | 7절의 결정이 난 뒤 처리 |

## 3. 구현 방향성

개별 지적은 대부분 아래 여덟 가지 방향 가운데 하나로 묶입니다. 수정할 때는 지적 한 건씩 고치기보다 방향 단위로 소유 지점을 고치는 편이 맞습니다.

### 3.1 실패 경로는 하나로 두고 보이게 합니다

현재는 실패가 기본값으로 바뀌는 곳이 많습니다. `unwrap_or_default()`, `.ok()`, `let _ =`, 문자열 비교로 고른 대체 경로가 그 형태입니다. 목표는 실패를 호출자에게 그대로 돌려주고, 결과를 알 수 없으면 알 수 없다고 남기는 것입니다.

- 직렬화·난수·시각 변환처럼 실패할 수 없다고 본 호출은 기본값 대신 오류로 올립니다. 대표 위치는 `api/bot/runtime/durable.rs:66`, `api/admin/scheduleposter/vertex/request.rs:174`, `api/youtube/canonicalwrite/validate.rs:66`입니다.
- 외부 입력의 일부가 유효하지 않을 때 조용히 버리지 않습니다. 버려야 한다면 개수를 세어 메트릭과 로그에 남기고, 완전하지 않은 결과를 완전하다고 표시하지 않습니다(`col/officialcollector/mapper.rs:96-103`).
- 저하 모드는 계약이 있을 때만 둡니다. 번역 실패 시 자리표시 제목으로 발행하는 경로(`api/admin/scheduleposter/changes/translate.rs:145-160`)는 계약이 없으므로 실패로 처리하고 재시도 대상으로 남깁니다.

### 3.2 장수 태스크는 한 곳에서 감독하고 종료 순서를 실제로 지킵니다

현재는 `JoinSet::join_next()`의 `JoinError`를 버리는 곳이 여섯 군데 있어, 루프 하나가 패닉하면 나머지만 조용히 계속 돕니다. 종료 순서도 문서와 다릅니다. 수명 주기가 종료 콜백보다 먼저 루트 토큰을 취소하고(`shared/lifecycle.rs:124`), youtube plane이 그 자식 토큰을 쓰기 때문에(`api/app/planes.rs:71`) youtube가 가장 먼저 멈춥니다.

- 감독 지점을 하나 둡니다. 패닉과 예상 밖 조기 종료를 치명 오류로 올려 프로세스 종료를 시작하게 합니다. 자동 재기동은 계약과 근거가 생기기 전에는 넣지 않습니다.
- 루트 취소와 plane 중지를 분리합니다. 종료 콜백이 bot, admin, youtube 순으로 각 plane의 토큰을 취소하고 합류합니다. youtube plane은 루트의 자식 토큰을 쓰지 않습니다.
- 종료와 기동 롤백에서 난 오류는 모아서 반환합니다(`api/app/planes.rs:153-157,174-176,291-294`).
- 순서 테스트는 테스트 전용 함수(`api/app/planes.rs:392`)가 아니라 실제 실행 경로에서 관찰합니다.

### 3.3 설정은 한 번 읽고, 잘못된 값은 기동 전에 거부합니다

`--check-config`가 통과해도 bind 단계에서 실패하는 값이 있고(`HOLOLIVE_PPROF_ADDR`), 같은 환경변수를 두 로더가 다르게 해석하며(`CHECK_INTERVAL_SECONDS`), 읽기만 하고 쓰지 않는 값도 있습니다(`HOLODEX_MAX_CONNS_PER_HOST`).

- 기동을 실패시키는 모든 검증을 설정 로드 단계로 옮겨 `--check-config`에서 드러나게 합니다.
- Rust가 지원하지 않는 키는 배포 유닛에서 지웁니다. 유닛을 바꾸지 않고 코드에서 무시하는 쪽은 택하지 않습니다.
- 환경변수 하나에 로더 하나를 둡니다. 잘못된 값을 기본값으로 바꾸지 않습니다.

### 3.4 메트릭은 프로세스 하나의 수집원 묶음으로 내보냅니다

Go는 기본 레지스트리 하나를 썼기 때문에 어느 plane이 등록한 지표든 `:30091`에 나왔습니다. Rust는 plane마다 수집원 묶음을 따로 만들어, 어드민 지표가 H3 어드민 라우터에만 붙고 Prometheus가 긁는 포트에서는 빠졌습니다.

- 프로세스에 수집원 묶음을 하나만 만들고 bot·admin·youtube 수집원을 모두 넣습니다. 어드민 라우터의 별도 묶음은 없앱니다.
- 값이 항상 0인 계열은 실제 계수기에 연결하거나 지웁니다.
- 실제 조립 경로로 만든 노출 결과에 계약 문서의 계열이 들어 있는지 확인하는 테스트를 둡니다. 지금의 골든 파일은 공통 13개 계열만 다룹니다.

### 3.5 H3 신뢰와 웹훅 경계는 라이브러리 계약에 맞춥니다

`iris-shared-h3` 0.3.0부터 기본 로더는 CA 인증서만 받습니다. Hololive 호출부와 배포 설정은 서버 인증서 파일을 CA 파일로 넘기던 Go 시절 방식을 그대로 쓰고 있습니다. 웹훅은 본문을 공용 서버가 먼저 읽고 봇이 가짜 본문을 만들어 라이브러리에 넘기는 구조여서, 읽기 타임아웃이 408이 아닌 400으로 나갑니다.

- 신뢰 설정은 표준 검증을 택합니다. 배포 값이 내부 CA 번들을 가리키게 하고, 서버 인증서가 그 CA에 연결되는지 먼저 확인합니다. 이것이 이관 규칙의 "`rustls` 표준 검증"과 맞습니다. 고정 리프 로더(`load_pinned_trust_anchors`)로 바꾸는 방법은 배포를 건드리지 않지만 비표준 검증을 남깁니다.
- 웹훅은 살아 있는 요청 본문을 라이브러리 핸들러에 그대로 넘기거나, 라이브러리에 "본문 읽기 결과"를 타입으로 전달하는 경로를 추가합니다. 후자는 `iris-client-rs` 변경이 필요합니다.

### 3.6 Go 흉내와 Go 소스 트리 의존을 걷어냅니다

Go 표준 라이브러리를 옮겨 쓴 코드가 남아 있고, 같은 기능이 여러 벌입니다. Rust 크레이트가 Go 트리의 SQL·폰트·테스트 데이터를 직접 읽기 때문에 Go를 지우면 빌드와 테스트가 깨집니다.

- 심 하나를 지울 때 그것을 고정하는 테스트와 픽스처를 같은 변경에서 지웁니다.
- 중복은 한 벌로 합칩니다. 미디어 타입은 기본 타입만 비교하므로 작은 함수 하나로 네 벌을 대체할 수 있습니다. 플래그 파서는 `hololive-process`의 한 벌만 남기고 `bot-durable-admin`이 그것을 쓰게 합니다.
- 새 의존성이 필요한 대체(`clap`, `httpdate` 등)는 승인 대상입니다. 승인 전에는 이미 쓰는 크레이트(`time` 등)로 해결합니다.
- Go 삭제 전에 Rust가 읽는 자산을 Rust 쪽으로 옮깁니다. 적용된 마이그레이션 SQL은 바이트가 바뀌면 안 되므로 내용 변경 없이 위치만 옮깁니다.

### 3.7 오류와 비밀은 타입으로 표현합니다

- 수동 `Display`·`Error` 구현을 `thiserror`로 바꿉니다. 타임아웃과 취소는 `"context deadline exceeded"` 같은 문자열이 아니라 오류 변형으로 표현합니다.
- 문자열 비교로 분기하지 않습니다(`aw/youtube/engine/classify.rs:145-171`).
- API 키와 세션 토큰은 `Debug`에 드러나지 않고 해제 시 지워지는 타입에 담습니다. `shared/secret.rs`의 `Secret`(`Zeroizing<String>`, 수동 `Debug`)과 `iris-shared-envutil`의 `SecretString`이 이미 그 형태입니다.
- 인자 수 제한을 튜플로 우회하지 않고 이름 있는 타입을 둡니다.

### 3.8 테스트는 행동을 검증합니다

- 버그는 실패하는 테스트로 먼저 재현한 뒤 고칩니다. 이 문서의 "추론" 항목은 모두 그 순서가 필요합니다.
- `sleep`으로 순서를 맞추는 테스트는 멈춘 시계나 명시적 신호로 바꿉니다.
- "Go와 같다"를 이름과 기대값으로 삼는 테스트는 2절의 구분에 따라 계약 테스트로 이름을 바꾸거나 삭제합니다.
- 구현이 하나뿐인 트레이트를 테스트 이음매로 두지 않습니다. 실제 저장소·가짜 서버를 쓰는 기존 통합 테스트 방식으로 대체합니다.

## 4. 작업 묶음

순서는 4.1 → 컨테이너 검증 → 4.2의 전환 전 필수 항목 → 전환입니다. 4.3 이후는 전환과 독립적으로 진행할 수 있지만, 4.4는 7절의 결정에 의존합니다.

### 4.1 전환 차단 (전환 전 필수)

| 항목 | 위치 | 상태 | 수정 방향 |
|---|---|---|---|
| 배포 유닛이 `HOLOLIVE_PPROF_ADDR`을 넘기는데 Rust가 bind 때 거부합니다 | `deploy/quadlet/hololive-bot/hololive-api.container:97,187`, `shared/httpserver/serve.rs:62-66`, `api/bot/runtime/server.rs:66`. 알람 워커도 같습니다(`hololive-alarm-worker.container:89,149`) | 확인 | 유닛에서 키와 `GOGC`·`GOMEMLIMIT`·`GIN_MODE`(`:136-138`)를 지웁니다. `api/config/listeners.rs:57`의 pprof 리스너와 Dockerfile `:70`의 `EXPOSE 30061`도 지웁니다. 거부 검증을 설정 로드로 옮깁니다 |
| H3 신뢰 로더가 CA만 받는데 배포 값은 서버 인증서를 가리킵니다 | `api/alarmhttp.rs:216`, `shared-rs/healthprobe/src/probe/http3.rs:18`, `shared-rs/iris-h3/src/roots.rs:131-141`, `hololive-api.container:78,172`, `hololive-alarm-worker.container:69` | 코드 경로 확인, 인증서 속성은 추론 | 호스트에서 `openssl x509 -noout -ext basicConstraints`로 확정한 뒤 3.5절의 방향으로 고칩니다 |
| short-link 리다이렉트 호스트가 계약과 다릅니다 | `api/bot/runtime/shortlink.rs:55`(`www.youtube.com`), 계약 `docs/current/contracts/shortlink.md:29`, `scripts/deploy/shortlink-smoke.sh:9` | 확인 | 계약 값 `https://youtube.com/watch?v=`로 고치고 `api/bot/runtime/tests.rs:265`의 기대값을 바로잡습니다 |
| 컨테이너 이미지 빌드·기동·healthcheck를 한 번도 하지 않았습니다 | `hololive/hololive-api/Dockerfile` | 미실시 | 위 세 건을 고친 뒤 `./build-all.sh --build-only --no-bump`로 검증합니다. 로컬 이미지 태그를 덮어쓰므로 승인이 필요합니다 |

### 4.2 운영 계약 위반

앞의 여섯 건은 전환 전에 고쳐야 합니다. 경보와 재시도가 조용히 사라지거나 종료 중 데이터 경로가 끊기기 때문입니다.

| 항목 | 위치 | 상태 | 수정 방향 |
|---|---|---|---|
| 어드민 지표가 `:30091`에 없습니다 | `api/app/planes.rs:239`, `api/admin/runtime/server.rs:70-96`, 계약 `docs/current/services/hololive-api.md:398` | 확인 | 3.4절 |
| `hololive_delivery_wakeup_signals_total`이 노출되지 않습니다 | `shared/valkey/signal.rs:108`(호출처가 테스트뿐), 계약 `docs/current/QUEUE_AND_PUBSUB_CONTRACTS.md:66` | 확인 | youtube 수집원에서 `export`를 호출합니다 |
| 상수 0 지표와 내보내지 않는 지표가 있습니다 | `aw/dispatch/runner/metrics.rs:179`, `aw/ledger/publisher.rs:163-165`, `aw/ledger/publish.rs:507` | 확인 | 실제 계수기에 연결하거나 계열을 지우고 문서를 맞춥니다 |
| 웹훅 본문 읽기 타임아웃이 408이 아니라 400입니다 | `shared/httpserver.rs:51`, `api/bot/runtime/webhook.rs:197-200`, 계약 `iris-client-go/README.md:297` | 확인 | 3.5절. Iris는 400을 재시도하지 않습니다 |
| 종료 순서가 bot → admin → youtube가 아닙니다 | `shared/lifecycle.rs:124`, `api/app/planes.rs:71,321` | 확인 | 3.2절 |
| 봇 수신 판정이 Go와 다릅니다 | `api/bot/orchestration/ingress.rs:120,134-144` | 확인. Iris가 빈 값을 보내는지는 미확인 | `user_id`가 비면 표시 이름으로 대체하지 않고 불안정 식별자로 거부합니다. 빈 `type`의 처리는 Iris 계약을 확인해 정합니다 |
| `HOLODEX_MAX_CONNS_PER_HOST`를 읽고 쓰지 않습니다 | `shared/settings/holodex.rs:167`, `api/app/infra.rs:161` | 확인 | 클라이언트에 적용하거나 키를 퇴역시킵니다 |
| 알람 워커가 잘못된 주기를 조용히 1분으로 바꿉니다 | `aw/config/scheduler.rs:41-44,71-76` | 확인 | 3.3절. API 쪽 로더처럼 거부합니다 |
| 운영자 CLI의 정수 해석이 Go와 다릅니다 | `api/bot/durableadmin/flags.rs:15,44` | 확인 | `hololive-process`의 파서를 쓰고 `-h`는 사용법을 출력합니다 |
| 운영 문서가 없는 지표를 조회합니다 | `docs/current/runbooks/hololive-api.md:193`(`go_*`). member cache·messagestrings·알람 캐시 계열 약 13개가 없다는 것은 에이전트 보고 | 확인 / 에이전트 | 문서를 Rust 지표로 고치고, 없어진 계열을 경보·대시보드에서 뺍니다 |
| 잘못된 UTF-8 필터가 400 대신 200입니다 | `api/admin/api/request.rs:115` | 확인 | 손실 변환 대신 거부합니다 |
| 공식 일정 클라이언트에 리다이렉트 정책이 없습니다 | `shared/holodex/official.rs:136-143`(비교: `shared/holodex/client.rs:113-115`) | 확인 | Holodex 클라이언트와 같은 정책을 적용합니다 |
| 산출물 검사 스크립트가 어디서도 호출되지 않고, GLIBC 검사가 빈 입력을 통과시킵니다 | `scripts/build/check-hololive-api-artifact.sh:66,198`, `scripts/ci/local-ci-packages.sh:84-92` | 확인 | 빌드 경로에 연결하고 빈 스캔을 실패로 처리합니다 |

### 4.3 버그

| 영역 | 내용 | 위치 | 상태 | 수정 방향 |
|---|---|---|---|---|
| API 조립 | 풀 닫기 예산이 `.max`라 상한이 아니라 하한이 됩니다 | `api/app/infra.rs:69-71` | 확인 | `.min` |
| API 조립 | 기동 롤백이 오류를 버리고 youtube 런타임을 닫지 않습니다 | `api/app/planes.rs:58,102,153-157,174-176` | 확인 | 3.2절 |
| 전 영역 | `JoinError`를 버립니다 | `api/bot/runtime/durable.rs:347,402,438`, `api/bot/runtime/durable/worker_loop.rs:20-44`, `api/bot/runtime/durable/handoff.rs:170`, `api/bot/runtime.rs:620`, `api/admin/runtime.rs:150`, `api/admin/scheduleposter/service.rs:208` | 확인 | 3.2절 |
| 봇 | 난수 실패를 무시하고 0으로 채운 토큰을 씁니다 | `api/bot/runtime/durable.rs:66`, `api/bot/runtime/durable/outbox.rs:283` | 확인 | 오류로 올립니다 |
| 봇 | 달력 갱신 경로에 타임아웃이 없습니다 | `api/bot/orchestration/cached_calendar.rs:221-224`(비교 `:359-364`) | 확인 | 조회 경로와 같은 기한을 겁니다 |
| 봇 | 일정 알림 재시도에서 본문이 달라지면 계속 실패하다 6시간 뒤 건너뜀으로 끝납니다. 일부 방 실패에 더해 날짜나 일정이 바뀌어야 발생합니다 | `api/bot/handlers/schedule_poster_notice.rs:140,182`, `api/bot/orchestration/transport/outbox_sink.rs:231` | 추론 | 렌더 입력 날짜를 선점 시각이 아니라 알림 생성 시각에 고정합니다 |
| 봇 | 이벤트 등급 명령이 오류 원인을 로그 없이 버립니다 | `api/bot/handlers/event_grade.rs:60` | 확인 | 원인을 기록합니다 |
| 봇 | 응답 순번 추적기가 512개에서 전체를 비웁니다 | `api/bot/orchestration/transport/outbox_sink.rs:255` | 확인, 가능성 낮음 | 오래된 항목부터 내보냅니다 |
| 봇 | 사전 렌더가 조회 실패 시 대상 표시를 버립니다 | `api/bot/render/prerender.rs:277-282` | 확인 | 실패한 대상을 다시 넣습니다 |
| YouTube | 식별자 변환 실패를 빈 문자열로 저장합니다 | `api/youtube/canonicalwrite/validate.rs:66`, `api/youtube/reconcile/content.rs:261` | 확인 | 오류로 올립니다 |
| 알람 워커 | Valkey 선점(24시간) 뒤 원장 기록 전에 취소·타임아웃되면 선점이 남아 알림이 유실됩니다 | `aw/checker/scheduler.rs:194-199`, `aw/checker/notifier.rs:227,291` | 확인(구조) | 선점 해제를 취소와 무관하게 끝까지 실행합니다. Go는 그렇게 했습니다 |
| 알람 워커 | 알 수 없는 상태 문자열을 "이미 처리 중"으로 받아들입니다 | `aw/ledger/publish.rs:65,533` | 확인 | 오류로 올립니다 |
| 수집기 | 공식 일정에서 파싱 실패 행을 버리고 `Complete`로 발행합니다 | `col/officialcollector/mapper.rs:96-103`, `col/officialcollector.rs:91` | 확인. 하류 삭제 영향은 미확인 | 3.1절 |
| 수집기 | Holodex `/live` 요청에 `limit`·`type`이 없고 페이지네이션이 없습니다 | `col/holodexcollector.rs:67-68` | 추론 | 실제 응답 건수로 확인한 뒤 매개변수를 명시합니다 |
| 일정 포스터 | 번역 실패 시 자리표시 제목으로 `Matched`가 기록되고 알림이 나갑니다 | `api/admin/scheduleposter/changes/translate.rs:145-160` | 확인 | 3.1절 |
| 일정 포스터 | 판정 점수에 범위 검사가 없어 범위 밖 값이 자동 승인됩니다 | `api/admin/scheduleposter/judge.rs:273-283`(비교 `:344`) | 확인 | 0~1 범위를 검사합니다 |
| 일정 포스터 | Vertex 장애가 영구 `failed`로 기록됩니다 | `api/admin/scheduleposter/rows.rs:307,441-446` | 부분 확인 | 서비스 장애는 변경 감지 경로처럼 멈추고 다음 주기에 다시 시도합니다 |
| 일정 포스터 | `9999-12-31`과 24시 이상 시각이 저장되면 날짜 덧셈이 패닉합니다 | `api/scheduleposter/apply.rs:64` | 추론 | 주 범위를 벗어난 날짜를 경고가 아니라 거부로 처리합니다 |
| 어드민 | rate limit이 본문을 읽은 뒤에 적용됩니다 | `api/admin/api.rs:163` | 확인 | 본문 읽기 전에 적용합니다 |
| po-broker | 소켓을 bind한 뒤에 권한을 바꿉니다 | `hololive/hololive-po-broker/src/listener.rs:34-35` | 확인 | bind 전에 umask를 좁힙니다 |
| 공용 | `CelebrationKind`가 두 벌이고 알 수 없는 값이 생일로 처리됩니다 | `shared/member/calendar.rs:19`, `shared/contracts/alarm/kind.rs:61` | 확인 | 한 벌로 합치고 알 수 없는 값을 거부합니다 |
| 공용 | 비밀이 `String`이고 `Debug`가 파생됩니다 | `shared/settings/holodex.rs:56-59`, `api/alarmhttp.rs:118-125`, `api/admin/settings/applier.rs:127` | 확인 | 3.7절 |

대조하지 않은 에이전트 보고는 다음과 같습니다. 고치기 전에 줄을 직접 확인해야 합니다.

- 방 목록 DB 오류가 "오픈채팅 아님"으로 바뀌어 메시지 형식이 달라집니다(`shared/kakaoroom.rs:152-155`).
- 템플릿 검증이 연료 소진·출력 초과를 통과시킵니다(`shared/template/engine.rs:107-111`).
- 어드민의 커밋 후 처리(캐시 무효화, 워커 반영)가 연결 끊김으로 생략됩니다(`api/admin/api/members.rs:271-285`, `api/admin/api/settings.rs:123-128`).
- 수집기 이벤트 등급이 lease 세 개를 한꺼번에 잡고 갱신하지 않으며, 중간 파싱 오류에서 나머지를 해제하지 않습니다(`col/eventgrade/runner.rs:23-24,269`).
- 수집기가 헬퍼 프로토콜 불일치를 성공한 UNKNOWN 관측으로 발행합니다(`col/youtubejscollector/livecheck.rs:35-46`).
- po-broker 기동 실패 원인이 출력되지 않습니다(`hololive/hololive-po-broker/src/lib.rs:84-93,229-241`).
- `bot-durable-admin`이 신호나 타임아웃에서 결과를 알리지 않고 종료합니다(`api/bin/bot-durable-admin.rs:31-35`).
- 알람 워커의 묶음 전송 대체 경로가 라벨 문자열 비교로 결정됩니다(`aw/youtube/engine/classify.rs:145-171`).
- 방 식별자 길이를 API는 문자 수로, 알림기는 바이트 수로 셉니다(`aw/subscription.rs:68`, `aw/checker/notifier.rs:107`).

### 4.4 이관 규칙 정리

**남아 있는 Go 흉내 코드**

| 대상 | 위치 | 처리 |
|---|---|---|
| Go 템플릿 변환기 약 1,600줄. 호출처가 테스트뿐입니다 | `shared/template/convert.rs`, `shared/template/convert/`, 공개 지점 `shared/template.rs:20` | 삭제. 이관 검증이 끝난 일회성 도구입니다 |
| 미디어 타입 파서 네 벌 | `shared/holodex/official/mediatype.rs`, `api/admin/api/request.rs:127-199`, `col/providerhttp/media.rs:20`, `hololive/hololive-render/src/decode/mime.rs` | 한 벌로 합칩니다 |
| Go `flag` 흉내와 그 사본 | `hololive/hololive-process/src/goflag.rs`, `api/bot/durableadmin/flags.rs` | 플래그 이름과 종료 코드만 계약입니다. 유닛이 실제로 넘기는 형식만 남깁니다 |
| Go 파싱 흉내 | `shared/holodex/official/goparse.rs`, `col/yttimestamp.rs:7-168`, `col/collecterr/retry.rs:67-140`, `api/bot/weburl.rs`, `shared/strictjson.rs:8`(정규형 해시 호출부는 유지) | 삭제하거나 표준 파서로 대체 |
| Go 포맷 흉내 | `api/bot/formatter/text.rs:100-136`, `shared/httpserver/reply.rs:176-189`, `shared/exposition.rs:364`, `api/admin/scheduleposter/vertex/request.rs:177-185`, `api/db_migrate/logging.rs`, `api/bot/durableadmin/table.rs:39-72`, `api/bot/render/schedule/key.rs:147` | 삭제. `api/bot/render/schedule/key.rs`는 캐시 키 공유 결정에 따릅니다 |
| Go 내부 표현 | `api/youtube/sourceobservation/consumer.rs:24-44`, `aw/checker/scheduler.rs:31,89`, `shared/postgres/statement.rs:58`, `api/admin/api/redirect.rs:105-130` | 삭제. 리다이렉트는 상태와 `Location`만 계약입니다 |
| Go 오류·로그 문구 | `shared/panicguard.rs:15`, `shared/httpserver/serve.rs:30`, `shared/holodex/client.rs:517-535`, `"deadline exceeded"` 문자열 약 30곳 | 3.7절. DB에 저장되는 문자열인지 먼저 확인합니다 |
| 상태 응답의 `goroutines` 필드 | `api/readiness.rs:115,142`, `shared/health.rs:24,69` | 소비자가 읽는지 확인한 뒤 이름을 정합니다 |

위 표에서 `goflag.rs`, `goparse.rs`, `shared/holodex/official/mediatype.rs`, `weburl.rs`, `formatter/text.rs`, `reply.rs`, `exposition.rs`, `statement.rs`, `strictjson.rs`, `consumer.rs`, `redirect.rs`, `request.rs`, `panicguard.rs`, `vertex/request.rs`와 템플릿 변환기의 호출처는 직접 확인했습니다. 나머지 행은 에이전트 보고입니다.

**구조와 관용**

- 수동 `Error` 구현이 남아 있습니다. 직접 센 것은 16곳(api 13, collector 2, shared 1)이고, `api/replay_epoch.rs:51-64`는 이번 브랜치에서 새로 생겼습니다. 에이전트는 `api/bot/render.rs:32,38`과 알람 워커의 `Display`만 수동인 오류 타입 6곳을 추가로 보고했습니다.
- 구현이 하나뿐인 트레이트가 테스트 이음매로 쓰입니다. `api/bot/handlers/ports.rs` 약 15개, `col/youtubejscollector/client.rs:13-55`, `aw/eventgrade.rs:40-42`, `aw/kv.rs`, `shared/holodex/coordination.rs:7-42`가 해당합니다(에이전트).
- 운영 코드에 테스트 전용 이음매가 있습니다(`api/bot/thumbnails.rs:126-129,320-325`, `api/admin/photosync.rs:192`, `api/admin/photosync/retry.rs:27,68`, `hololive/hololive-render/src/schedulecard.rs:417`)(확인).
- 같은 기능이 여러 벌입니다. Iris 핸드오프 판정 두 벌(`shared/iris/handoff.rs:130`, `api/bot/runtime/durable/handoff.rs:60`), single-flight 네 벌, 시각 검증 두 벌(`api/scheduleposter/apply.rs:55`, `api/admin/scheduleposter/check.rs:75`)이 있습니다(에이전트).
- 린트 한도를 피하려는 구조가 있습니다. 튜플로 묶은 인자(`api/admin/scheduleposter/rows.rs:368`, `api/admin/scheduleposter/vertex.rs:77,133` 등 7곳, 에이전트), 한 번만 쓰는 입력 구조체(`api/bot/runtime.rs:219,346,387,450`, 확인), `unreachable!`로 끝나는 하위 분배 함수(`api/bot/orchestration/router.rs`, 에이전트)입니다.
- `#[expect]`의 사유가 Go 기준으로 적혀 있습니다(`hololive/hololive-render/src/draw/num.rs:3,24,40`, `api/bot/render/metrics.rs:181`, `api/youtube/runtime/metrics.rs:311`)(에이전트).

**테스트**

- Go 출력 픽스처 약 45종과 Go 이름 테스트 256개를 유지·삭제·미정으로 분류했습니다(에이전트 분류, 건별 대조는 하지 않았습니다). 유지는 서비스 간 JSON, 해시되는 정규형, DB 행, 메트릭, CLI이고, 삭제는 오류 문구와 Go 포맷 특이점입니다. 미정 약 12종은 7절의 두 결정에 달려 있습니다.
- `sleep`으로 순서를 맞추는 테스트가 여러 크레이트에 있습니다. 대표 위치는 `api/bot/render/tests/schedule.rs:345`, `api/admin/api/tests/gate.rs:162`, `api/bot/broadcasttypedecision/tests/cancel.rs:62`, `col/runtime/tests/executor.rs:504`입니다(위치는 에이전트 보고).
- 렌더의 다중 페이지 경로는 운영 코드가 아니라 테스트 전용 사본만 골든 테스트로 검증합니다.
- 플레인별 메트릭 노출, 종료 순서, 취소 중 선점 해제에는 테스트가 없습니다.

### 4.5 이관 완결

- **알람 워커 이미지가 여전히 Go를 빌드합니다.** `hololive/hololive-alarm-worker/Dockerfile:34,71,112`와 `build-all.sh:42`가 Go 바이너리를 만듭니다. Rust 알람 워커 크레이트는 어떤 이미지에도 들어가지 않습니다. API의 H15에 해당하는 빌드 스크립트와 Dockerfile 전환이 필요합니다.
- **Rust가 Go 트리를 읽습니다.** SQL은 `shared/migration/lock.rs:6-11`, `shared/migration/source.rs:17-23`, `api/migration_runner/lineage.rs:7-13`과 수집기 joblease가, 테스트 데이터는 `api/admin/scheduleposter/tests/harness.rs:17-21`과 `api/config/tests.rs:25`가, 폰트는 `hololive/hololive-render/src/fonts.rs:4`가 Go 경로를 가리킵니다. `Dockerfile.dockerignore`의 `internal/**` 허용도 이 때문에 남아 있습니다.
- **Go 삭제 순서**는 자산 이동, 전환, 안정화 확인, Go 코드와 Go 빌드 자산 삭제, 문서의 Go 병기 정리입니다.

## 5. Go와 같은 기존 결함

아래는 Go에도 있던 동작이라 이관이 만든 결함은 아닙니다. 다만 외부 계약이 요구하는 동작도 아니므로, 지금 고칠지 그대로 넘길지 결정이 필요합니다.

| 내용 | 위치 | 상태 |
|---|---|---|
| 평가 창이 75초인데 45분 밖 채널은 3~15분마다 확인해, 45분을 넘는 사전 알림이 일부 누락됩니다 | `aw/checker/tier.rs:12-18`, `aw/checker/scheduler.rs:76-82` | 추론 |
| 묶음 전송 요청에서 멤버 하나가 PENDING을 벗어나면 나머지가 다시 선점되지 않습니다 | `aw/youtube/queries/delivery_ready_predicate.sql:5-12`, `aw/youtube/engine/dispatch/task.rs:175-178` | 추론 |
| 일시 중지된 방이 선점·부활 단계에서 걸러지지 않습니다. 계약은 `docs/current/contracts/alarm.md:128`입니다 | `aw/youtube/queries/transition_revive_candidates.sql`, `transition_claim_pending.sql` | 에이전트 |
| X 스페이스 폴링 주기가 신선도 창(15분)보다 길 수 있습니다 | `aw/xspaces/config.rs:20`, `aw/xspaces/runner.rs:25,301` | 에이전트 |
| 기념일 실행이 실패하면 그날 재시도가 없고, 2월 29일 생일이 평년에 누락됩니다 | `aw/celebration.rs:270-275`, `aw/celebration/queries/birthdays.sql:8-9` | 에이전트 |
| ACL 초기화가 원자적이지 않습니다 | `api/acl.rs:322-328,349-354` | 확인 |
| 생성 시 넣은 별칭은 정규화되지 않아 삭제 요청으로 지워지지 않습니다 | `api/admin/api/members/view.rs:211`, `api/admin/api/members.rs:245-249` | 에이전트 |
| 없는 멤버 ID에 500을 반환합니다 | `api/admin/api/members.rs:271-273` | 에이전트 |

## 6. 다른 저장소의 항목

**`shared-rs`**

- healthprobe가 Go보다 좁습니다. CA 파일이 필수이고(`healthprobe/src/probe/http3.rs:15`), 3xx를 실패로 보며(`healthprobe/src/probe.rs:269`), 클라이언트 인증서를 지원하지 않습니다(`healthprobe/src/probe/http3.rs:12`). README에 이 차이가 없습니다(확인).
- 고정 리프 검증기가 자체 구현입니다(`iris-h3/src/verifier.rs:110`). 4.1절을 CA 번들로 해결하면 Hololive는 이 경로를 쓰지 않습니다.
- 로깅 콘솔 경로가 호출 스레드에서 동기 기록하고 오류를 버립니다(`logging/src/layer.rs:57-59`). 파일 경로는 열기 실패를 모두 새 파일 회전으로 처리합니다(`logging/src/file.rs:258`)(확인).
- 에이전트 보고로는 `Client::send`에 응답 타임아웃이 없고(`iris-h3/src/connection.rs:36,436-444`), `select!` 취소 안전성이 불확실하며(`iris-h3/src/connection.rs:478-488`), workercontract에 Prometheus 렌더러가 두 벌 있고, `Env::get`이 잘못된 UTF-8을 미설정으로 처리합니다(`envutil/src/env.rs:58-62`).

**`iris-client-rs` 0.3.0**

- 서명, nonce, 재전송 창, 상수 시간 비교에서는 결함 보고가 없습니다(에이전트 정독).
- 본문 없이 413·400·408을 돌려줄 공개 경로가 없어 호출자가 가짜 본문을 만듭니다(확인).
- 토큰이 `String`이고 해제 시 지워지지 않습니다(`src/webhook/handler.rs:101`, `src/client.rs:92`). 수동 오류 구현과 `Error::Message(String)`이 있습니다(`src/hmac.rs:41-52`, `src/error.rs:93-94`)(에이전트).
- 요청 서명 대상에 base URL의 경로가 빠집니다(`src/client/exchange.rs:171`). 경로가 있는 base URL을 쓸 때만 문제이며 Hololive는 해당하지 않습니다(추론).

## 7. 결정이 필요한 사항

1. **카카오 응답 문구가 외부 계약인지.** 계약이면 포매터·메시지 파싱·알림 렌더 픽스처를 유지하고, 아니면 Go 포맷 흉내와 함께 삭제합니다.
2. **전환 기간에 Go와 Rust가 Valkey 캐시 키를 공유하는지.** 공유하면 `go_quote`와 캐시 키 테스트를 전환 완료까지 유지합니다.
3. **H3 신뢰 방식.** CA 번들로 배포 값을 바꿀지, 고정 리프 로더로 코드를 바꿀지입니다. 이 문서의 권고는 CA 번들입니다.
4. **5절의 Go와 같은 결함을 이번에 고칠지.** 45분 초과 사전 알림 누락은 사용자에게 보이는 결함이라 우선 검토 대상입니다.
5. **프로세스 전체 PostgreSQL 연결 상한 16을 유지할지.** Go에 없던 새 제약입니다(`api/config.rs:37`, `api/config/validate.rs:65`). 배포 기본값 4+4+4는 통과합니다.
6. **빈 `type` 웹훅과 빈 `user_id`의 처리.** Iris 계약을 확인해야 합니다.

## 8. 검증 현황

리뷰 중 HEAD `7c08fa65f`에서 실행한 검사이며, 그 뒤로 코드 수정이 없습니다.

- `cargo fmt --all -- --check`: 통과
- `bash scripts/ci/verify-tools.sh scan`: 통과
- `RUST_TEST_THREADS=4 bash scripts/ci/rust-gate.sh`: 종료 코드 0, 실패·무시 0건. `hololive-api` 1213, `hololive-shared` 437, `hololive-alarm-worker` 364+7+8, `hololive-collector` 286+1+1, `hololive-render` 109, `hololive-po-broker` 66, `hololive-dbtest` 23, `hololive-process` 4
- `shellcheck`와 `sh -n`(빌드 스크립트 2개): 통과
- `cargo deny --locked check -D warnings`: 통과
- `Cargo.lock`: `origin/main` 대비 변경 없음

게이트가 모두 통과한다는 사실은 이 문서의 지적과 모순되지 않습니다. 4.1절은 배포 유닛과 인증서에서 드러나고, 4.2절은 테스트가 잘못된 값을 기대하거나(short-link) 해당 경로에 테스트가 없기 때문입니다.

실행하지 않은 검사는 다음과 같습니다.

- 컨테이너 이미지 빌드·기동·healthcheck
- "추론" 항목의 재현 테스트 전부
- `shared-rs`의 게이트
- `scripts/deploy/shortlink-smoke.sh`, `cargo audit`

## 9. 미정독 영역과 한계

- 테스트 본문은 이름, `sleep`, Go 픽스처 사용 여부 위주로 봤고 단언의 품질을 전수로 읽지 않았습니다.
- 줄 단위로 읽지 못한 코드가 있습니다. 렌더의 테마 페인터(`schedulecard`·`calendar` 하위), `aw/youtube/resolver.rs`와 `store` 일부, 수집기의 `joblease`·`publish`, `api/bot/durability`의 inbox·nonce, `api/gemini`의 클라이언트·인증입니다.
- 환경변수는 유닛의 `Environment=` 키만 Rust 리더와 대조했습니다. 비밀 환경 파일로 주입되는 키는 읽지 않았습니다.
- `hololive-h3.crt` 인증서 자체는 열어 보지 않았습니다.
- Go 코드의 품질, 운영 호스트, 다른 서브모듈은 범위 밖입니다.

## 10. 승인이 필요한 작업

- 컨테이너 이미지 빌드(로컬 이미지 태그 덮어쓰기)
- 배포 유닛과 인증서 경로 변경의 운영 반영, 운영 호스트의 인증서 확인
- 원격 `git push`, PR, `VERSION`·태그, 운영 전환
- 새 의존성 추가(`clap`, `httpdate` 등)
- Go 코드와 Go 빌드 자산 삭제
- `shared-rs`·`iris-client-rs` 변경과 재배포

## 11. 컷오버 준비 상태 (2026-12-08 적용)

아래 패치를 작업 트리에 적용했습니다. `manifest.txt`에 `018`·`019`가 등록되어 산출물의 `hololive-db-migrate`가 둘을 적용하고, `apply_unlisted`·`with_unlisted_migrations`는 지웠습니다. Go 런타임 코드와 Go 빌드 자산도 지웠으므로 등록을 막던 Go 테스트 실패(`--- FAIL` 88줄)는 더 이상 해당하지 않습니다.

컷오버 전에 남은 확인은 다음과 같습니다.

1. 018은 운영 템플릿 본문이 출시된 Go 본문의 SHA-256과 다르거나 행이 남으면 예외로 전체를 롤백합니다. 운영 코드에는 `notification_templates`를 쓰는 경로가 없지만, 수동으로 고친 본문이 있으면 `hololive-db-migrate`가 여기서 멈춥니다. 2026-12-08 읽기 전용 대조(stack-platform-ops, `default_transaction_read_only=on`)에서 운영 `notification_templates` 52행이 018의 기대 해시 52개와 모두 일치했고 남는 행·빠진 행은 없었습니다. 원장 head는 `017_epoch4_source_observation_repeat_compaction.sql`(48행)이고 018·019는 아직 적용되지 않았습니다(`notification_templates_go_backup` 없음, `handoff_settled_*` 열 0개). 컷오버 직전에 같은 대조를 한 번 더 합니다.
2. H3 신뢰: `iris-ca.pem`(`CN=iris-stack internal CA`, CA:TRUE, 2036-08-05 만료)이 `hololive-h3.crt`(`CN=hololive-seoul`, CA:FALSE, SAN에 `127.0.0.1`·`::1`·hololive-api DNS 이름, 2031-10-06 만료)를 발급했고 `openssl verify -verify_ip 127.0.0.1`이 통과했습니다. 리프를 CA로 쓰면 `unable to get local issuer certificate`로 실패합니다. 호스트 `/etc/stack-secrets/hololive-bot/certs` 사본은 master와 sha256이 같았습니다.
3. 컷오버 뒤 Go 시절 Valkey 키 `coord:member-cache:v2:epoch`, `alarm:dispatch:wakeup*`, `alarm:channel_registry`, `alarm:channel_subscribers*`, `alarm:subscriber_cache_empty`는 읽거나 쓰는 코드가 없습니다. 지우는 일은 운영 쓰기라 별도 승인입니다.
4. 운영 env(`bot.env`, `alarm-worker.env`, `compose.env`, `quadlet-env/hololive-{api,alarm-worker,db-migrate}.env`)의 키 이름에는 Rust 로더가 거부하는 키(`PG*` 17종, `HOLODEX_MAX_CONNS_PER_HOST`, `HOLOLIVE_PPROF_ADDR`)와 Go 런타임 변수가 없습니다. 일정 포스터 drop-in(`41-schedule-poster.conf`·`42-schedule-poster-review.conf`)이 설치돼 있고, `vertex/adc.json`은 Rust가 받는 `service_account` 형식입니다.

적용한 패치(기록):

```diff
--- a/hololive/hololive-api/scripts/migrations/manifest.txt
+++ b/hololive/hololive-api/scripts/migrations/manifest.txt
@@ -15,3 +15,5 @@
 015 015_epoch4_schedule_poster_manual_source.sql
 016 016_epoch4_schedule_poster_manual_text_source.sql
 017 017_epoch4_source_observation_repeat_compaction.sql
+018 018_epoch4_notification_template_minijinja.sql
+019 019_epoch4_handoff_settlement_proof.sql
--- a/hololive/hololive-dbtest/src/migrations.rs
+++ b/hololive/hololive-dbtest/src/migrations.rs
@@ -1,5 +1,4 @@
 use std::path::{Path, PathBuf};
-use std::{fs, io};
 
 use hololive_shared::migration::{self, File, LoadError, load_dir, settle_constraints};
 use hololive_shared::postgres::{self, Pool, Querier, Statement, Tx};
@@ -35,12 +34,6 @@
     TemplateBusy(String),
     #[error("{0}")]
     Lock(String),
-    #[error("read unlisted migration {}: {source}", path.display())]
-    Unlisted {
-        path: PathBuf,
-        #[source]
-        source: io::Error,
-    },
     #[error("{error}; cleanup: {cleanup}")]
     Cleanup {
         #[source]
@@ -152,47 +145,3 @@
     }
     Ok(())
 }
-
-pub async fn apply_unlisted(pool: &Pool) -> Result<(), Error> {
-    let lease = pool
-        .acquire()
-        .await
-        .map_err(db("acquire unlisted migration connection"))?;
-    for sql in unlisted_migrations(&migrations_dir())? {
-        lease
-            .batch_execute(&sql)
-            .await
-            .map_err(db("apply unlisted migration"))?;
-    }
-    Ok(())
-}
-
-fn unlisted_migrations(dir: &Path) -> Result<Vec<String>, Error> {
-    let listed: Vec<String> = read_migrations(dir)?
-        .into_iter()
-        .map(|file| file.name)
-        .collect();
-    let unreadable = |source| Error::Unlisted {
-        path: dir.to_owned(),
-        source,
-    };
-    let mut names: Vec<String> = fs::read_dir(dir)
-        .map_err(unreadable)?
-        .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
-        .collect::<Result<_, _>>()
-        .map_err(unreadable)?;
-    names.retain(|name| {
-        Path::new(name)
-            .extension()
-            .is_some_and(|extension| extension == "sql")
-            && !listed.contains(name)
-    });
-    names.sort();
-    names
-        .into_iter()
-        .map(|name| {
-            let path = dir.join(&name);
-            fs::read_to_string(&path).map_err(|source| Error::Unlisted { path, source })
-        })
-        .collect()
-}
--- a/hololive/hololive-dbtest/src/database.rs
+++ b/hololive/hololive-dbtest/src/database.rs
@@ -5,7 +5,7 @@
 use hololive_shared::postgres::{self, Config, Lease, Pool, Querier, Quoted, Template};
 use hololive_shared::secret::Secret;
 
-use crate::migrations::{Error, apply_migrations, apply_unlisted, db};
+use crate::migrations::{Error, apply_migrations, db};
 use crate::{server, template};
 
 const TEST_CONNS: usize = 4;
@@ -36,14 +36,6 @@
         Self::create(Some(&template)).await
     }
 
-    pub async fn with_unlisted_migrations() -> Self {
-        let database = Self::new().await;
-        apply_unlisted(&database.pool)
-            .await
-            .unwrap_or_else(|error| panic!("dbtest: apply unlisted migrations: {error}"));
-        database
-    }
-
     pub async fn blank() -> Self {
         Self::create(None).await
     }
--- a/hololive/hololive-alarm-worker/src/youtube/store/tests.rs
+++ b/hololive/hololive-alarm-worker/src/youtube/store/tests.rs
@@ -76,7 +76,7 @@
 
 impl Fixture {
     async fn new() -> Self {
-        let db = TestDatabase::with_unlisted_migrations().await;
+        let db = TestDatabase::new().await;
         let store = Store::new(db.open_role_pool(ROLE).await, config()).expect("store");
         Self { db, store }
     }
--- a/hololive/hololive-alarm-worker/tests/template_store/tests.rs
+++ b/hololive/hololive-alarm-worker/tests/template_store/tests.rs
@@ -194,7 +194,7 @@
 
 #[tokio::test]
 async fn migration_stores_converted_bodies_and_backs_up_the_go_originals() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let lease = db.pool().acquire().await.expect("admin lease");
     let rows = lease.query(&DEFAULT_BODIES, &[]).await.expect("bodies");
     let mut seeds = seeds();
@@ -244,7 +244,7 @@
 
 #[tokio::test]
 async fn every_reading_role_renders_the_go_outputs_from_the_migrated_rows() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let (requests, outputs) = vector_batch();
     for role in ROLES {
         let renderer = reader(&db, role).await;
@@ -259,7 +259,7 @@
 
 #[tokio::test]
 async fn channel_rows_override_the_default_for_their_channel_and_format_only() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     write(db.pool(), &INSERT, Some(CHANNEL), "채널 {{ member_name }}").await;
     for role in ROLES {
         let renderer = reader(&db, role).await;
@@ -292,7 +292,7 @@
 
 #[tokio::test]
 async fn edits_and_deletions_are_seen_by_a_warm_renderer() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let renderer = reader(&db, ALARM_WORKER).await;
     let default = renderer
         .render(&not_found(CHANNEL, Format::Plain))
@@ -326,7 +326,7 @@
 
 #[tokio::test]
 async fn missing_and_invalid_templates_fail_per_request() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     write(db.pool(), &INSERT, Some(CHANNEL), "{% if member_name %}").await;
     delete(db.pool(), None).await;
     let renderer = reader(&db, ALARM_WORKER).await;
@@ -384,6 +384,15 @@
     outcome
 }
 
+async fn released_go_database() -> TestDatabase {
+    let db = TestDatabase::new().await;
+    apply(db.pool(), REVERT).await.expect("revert");
+    apply(db.pool(), "DROP TABLE notification_templates_go_backup")
+        .await
+        .expect("drop backup");
+    db
+}
+
 async fn backup_exists(pool: &Pool) -> bool {
     let lease = pool.acquire().await.expect("admin lease");
     lease
@@ -408,7 +417,7 @@
 
 #[tokio::test]
 async fn migration_refuses_unknown_bodies_and_extra_rows_atomically() {
-    let db = TestDatabase::new().await;
+    let db = released_go_database().await;
     let pool = db.pool();
     let seeds = seeds();
     let mut expected: Vec<(String, String)> = seeds
@@ -460,7 +469,7 @@
 
 #[tokio::test]
 async fn revert_refuses_bodies_edited_after_the_migration() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let pool = db.pool();
     write(pool, &UPDATE, None, "{{ member_name }}").await;
     let edited = bodies(pool).await;
@@ -474,7 +483,7 @@
 
 #[tokio::test]
 async fn revert_restores_the_backed_up_go_bodies() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let pool = db.pool();
     apply(pool, REVERT).await.expect("revert");
     let lease = pool.acquire().await.expect("admin lease");
--- a/hololive/hololive-alarm-worker/src/dispatch/runner/tests/support.rs
+++ b/hololive/hololive-alarm-worker/src/dispatch/runner/tests/support.rs
@@ -60,7 +60,7 @@
         replies: impl IntoIterator<Item = Reply>,
         policy: AlarmDispatchPolicy,
     ) -> Self {
-        let db = TestDatabase::with_unlisted_migrations().await;
+        let db = TestDatabase::new().await;
         let pool = db.open_role_pool(ROLE).await;
         let store = Store::new(pool.clone());
         let iris = FakeIris::start(replies).await;
--- a/hololive/hololive-alarm-worker/src/dispatch/render/tests.rs
+++ b/hololive/hololive-alarm-worker/src/dispatch/render/tests.rs
@@ -102,7 +102,7 @@
 #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
 async fn kakao_bodies_match_the_go_renderer_byte_for_byte() {
     let vectors = vectors();
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     seed(&db, &vectors.members).await;
     let pool = db.open_role_pool(ROLE).await;
     for case in &vectors.cases {
@@ -132,7 +132,7 @@
 
 #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
 async fn a_missing_message_string_refuses_to_load() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     db.pool()
         .acquire()
         .await
@@ -151,7 +151,7 @@
 
 #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
 async fn anniversaries_without_years_are_not_rendered() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let renderer = Renderer::load(db.open_role_pool(ROLE).await, None)
         .await
         .expect("renderer");
--- a/hololive/hololive-api/src/bot/orchestration/tests/transport.rs
+++ b/hololive/hololive-api/src/bot/orchestration/tests/transport.rs
@@ -424,7 +424,7 @@
 
 #[tokio::test]
 async fn send_error_rejects_empty_error_text_without_recording_outbox() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let pool = db.open_role_pool("hololive_runtime").await;
     let formatter = Formatter::new("!", Renderer::new(pool), MessageStrings::default(), true);
     let outbox = Arc::new(MemoryOutbox::default());
--- a/hololive/hololive-api/src/bot/orchestration/tests/support.rs
+++ b/hololive/hololive-api/src/bot/orchestration/tests/support.rs
@@ -39,7 +39,7 @@
 const ROLE: &str = "hololive_runtime";
 
 pub async fn seeded_formatter() -> (TestDatabase, Formatter) {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let pool = db.open_role_pool(ROLE).await;
     let strings = MessageStrings::load(&pool).await.expect("message strings");
     strings
--- a/hololive/hololive-api/src/bot/orchestration/tests/bot.rs
+++ b/hololive/hololive-api/src/bot/orchestration/tests/bot.rs
@@ -363,7 +363,7 @@
 }
 
 async fn prod_bot_harness() -> ProdHarness {
-    let db = hololive_dbtest::TestDatabase::with_unlisted_migrations().await;
+    let db = hololive_dbtest::TestDatabase::new().await;
     let pool = db.open_role_pool("hololive_runtime").await;
     let valkey = Arc::new(
         Valkey::connect(&testvalkey::config(5))
--- a/hololive/hololive-api/src/bot/handlers/tests/broadcast_history.rs
+++ b/hololive/hololive-api/src/bot/handlers/tests/broadcast_history.rs
@@ -137,7 +137,7 @@
 
 #[tokio::test]
 async fn pg_broadcast_history_store_pages_filters_and_gets_single() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let pool = db.open_role_pool("hololive_runtime").await;
     seed_pg_sessions(&pool).await;
     let store = PgBroadcastHistoryStore::new(pool.clone());
@@ -219,7 +219,7 @@
 
 #[tokio::test]
 async fn pg_broadcast_history_store_multi_channel_paging_and_dispatch_fallback() {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let pool = db.open_role_pool("hololive_runtime").await;
     seed_paging_and_fallback_rows(&pool).await;
     let store = PgBroadcastHistoryStore::new(pool);
--- a/hololive/hololive-api/src/bot/handlers/tests.rs
+++ b/hololive/hololive-api/src/bot/handlers/tests.rs
@@ -44,7 +44,7 @@
 }
 
 pub async fn test_formatter() -> (TestDatabase, Formatter) {
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let pool = db.open_role_pool(ROLE).await;
     let strings = MessageStrings::load(&pool).await.expect("message strings");
     strings
--- a/hololive/hololive-api/src/bot/formatter/tests.rs
+++ b/hololive/hololive-api/src/bot/formatter/tests.rs
@@ -590,7 +590,7 @@
     let fixture: Fixture =
         serde_json::from_str(include_str!("testdata/formatter.json")).expect("fixture");
     let clock = Clock(OffsetDateTime::parse(&fixture.now, &Rfc3339).expect("fixture now"));
-    let db = TestDatabase::with_unlisted_migrations().await;
+    let db = TestDatabase::new().await;
     let pool = db.open_role_pool(ROLE).await;
     let strings = MessageStrings::load(&pool).await.expect("message strings");
     strings
--- a/hololive/hololive-alarm-worker/src/youtube/engine/tests.rs
+++ b/hololive/hololive-alarm-worker/src/youtube/engine/tests.rs
@@ -119,7 +119,7 @@
     }
 
     async fn with(config: Config) -> Self {
-        let db = TestDatabase::with_unlisted_migrations().await;
+        let db = TestDatabase::new().await;
         let iris = FakeIris::start().await;
         let kv = Arc::new(MemoryKv::default());
         let instrumentation = Instrumentation::default();
```
