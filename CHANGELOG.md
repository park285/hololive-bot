# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- collector가 로그인된 X 계정으로 일정 포스터 대상 계정의 게시물을 직접 읽어 `x_timeline_posts`에 저장합니다. 쿠키 파일을 둔 collector만 동작하고 기본값은 꺼짐입니다(중앙 c는 `HOLOLIVE_X_TIMELINE_ENABLED=1`, Osaka a는 호스트 env의 `COLLECTOR_X_TIMELINE_SECRET_FILE`). 수집 방식과 실패 처리 기준은 [수집기 문서](docs/current/services/collector.md#x-타임라인-수집)에 있습니다.
  - collector 하나는 X 계정 하나(쿠키 파일 `{"auth_token":"…","ct0":"…"}`)만 씁니다. 계정을 둔 collector가 여럿이면 DB 임대로 대상을 나누고, 계정을 둔 collector끼리는 외부 IP가 달라야 합니다. 계정 하나는 1시간에 120번까지만 요청합니다.
  - 요청 간격은 매번 범위 안에서 무작위로 고릅니다(대상별 다음 수집 7~11분, 쪽 사이 2~6초, 대상 사이 6~25초). collector가 시작한 직후에는 읽지 않습니다.
  - 요청 헤더는 Windows Chrome 159가 x.com에서 보내는 값입니다.
  - 세션이 거부된 계정은 30분부터 두 배씩 늘려 최대 6시간까지 쉽니다.
  - Fallback delta: 대체 경로 1개 추가. 계정이 세션 거부나 요청 한도로 보류되면 실패한 대상이 1분 뒤 다시 기한이 되어 계정을 둔 다른 collector가 읽습니다. 조건은 수집기 문서의 [collector 간 분담과 요청 상한](docs/current/services/collector.md#collector-간-분담과-요청-상한)에 있습니다.
- 일정 포스터가 X 게시물을 FxTwitter 대신 collector가 저장한 `x_timeline_posts`에서 읽습니다. 수집 주기마다 대상 X 계정을 `x_timeline_targets`에 등록합니다. 수집된 적이 없거나, 30분보다 오래됐거나, 범위를 다 덮지 못한 타임라인은 불완전 수집으로 처리합니다. 기준은 [X 타임라인 읽기](docs/current/services/schedule-poster.md#x-타임라인-읽기)에 있습니다. 어느 collector에서도 X 타임라인 수집을 켜지 않으면 X 후보 수집과 X 변경 글 판별이 멈춥니다.
- 일정 포스터에서 FxTwitter 장애 대응 코드를 지웠습니다. 페이지 재조회, 계정 간 감속, 진행 중 조회 합류와 성공 페이지 재사용, 첫 페이지 비교, 변경 글의 `media` 보완과 90초 간격 재조회가 대상입니다. Fallback delta: 재시도 2개(페이지 재조회, 간격 재조회)와 대체 경로 1개(`media` 보완) 제거, 추가 없음.
- `hololive_schedule_poster_x_attempts_total`과 `hololive_schedule_poster_x_events_total` 지표를 없앴습니다. `x_pages_total`과 `x_page_episodes_total`은 이름을 유지하되 저장된 타임라인을 읽은 횟수로 뜻이 바뀌고 `result="cancelled"` 값이 없어집니다. `x_scans_total`과 `collection_total`의 `result`는 `completed`와 `source_error`만 남고, `x_scans_total`의 `task`는 `collect`와 `changes`만 남습니다.
- epoch-5 마이그레이션 004가 `x_timeline_targets`·`x_timeline_posts` 표와 collector slot 로그인 전용 함수 3개(`x_timeline_claim`·`x_timeline_publish`·`x_timeline_fail`)를 추가합니다.

## r1.2.109 - 2026-12-31

- 이번 배포는 중앙 API 1.2.97, 알림 워커 1.0.43, 수집기 a~d와 PO 발급기(1.2.97)를 교체하고 epoch-5 마이그레이션 003을 적용합니다. 게시된 메시지 문구는 바뀌지 않습니다.
- collector c가 Event Grade 자료를 Node 보조 프로세스 없이 직접 받아 옵니다. 수집 주기, 발행 내용, 인증 파일 형식은 같고, collector 이미지에서 `/app/eventgrade`가 빠집니다.
  - 시간 초과나 전송 오류가 난 연결은 다시 쓰지 않고 다음 호출에서 새로 연결합니다.
- 쓰지 않는 표 8종과 `notification_template_row_version()` 함수를 epoch-5 마이그레이션 003으로 지웁니다. 목록은 [서비스 소유권](docs/current/SERVICE_OWNERSHIP.md)에 있습니다.
- `hololive-api`와 `alarm-worker`는 모르는 인자를 받으면 사용법을 출력하고 종료 코드 2로 끝납니다. 전에는 인자를 무시하고 서비스를 시작했습니다.
- kapu의 collector d와 PO 발급기 d도 시작 점검(`HealthStartupCmd`, `Notify=healthy`)을 써서, 준비 상태가 확인된 뒤에 시작을 마친 것으로 봅니다.
- 제품 파일의 시험 전용 보조 함수·재수출을 시험 모듈로 옮기고, 쓰이지 않는 마이그레이션 시험 파일 1개를 지웠습니다. 동작은 같습니다.

## r1.2.108 - 2026-12-31

- 이번 배포는 중앙 API 1.2.96과 알림 워커 1.0.42를 교체합니다. 수집기와 PO 발급기는 기존 이미지를 그대로 씁니다. DB 스키마와 게시된 메시지 문구는 바뀌지 않습니다.
- 이미지를 빌드하는 Rust 공식 이미지를 1.101.0으로 올렸습니다. `rust-toolchain.toml`과 버전이 같아져 빌드할 때 컴파일러를 한 번 더 받지 않습니다. 실행 파일은 전에도 1.101.0으로 빌드했습니다.
- 알림 워커가 알림을 발행하기 전에 강제 종료되면 그 알림의 Valkey 점유가 최대 24시간 남아 사전 알림, 라이브 시작 알림, 일정 변경 안내가 빠지던 문제를 고쳤습니다. 다음 시작 뒤 발송 직전에 원장에 발행 기록이 없는 점유만 회수합니다. 점유 값은 `1` 대신 원장 delivery key를 기록합니다. 이전 버전이 남긴 `1` 값 점유는 회수하지 않고 만료를 기다립니다. Fallback delta: 시작 뒤 미발행 점유 회수를 추가했으며 조건은 `docs/current/services/alarm-worker.md`에 있습니다.
- 알림 워커는 정상 종료할 때 진행 중인 점유 해제를 최대 3초 기다립니다. 기한을 넘기면 WARN 로그를 남깁니다.
- event grade 등록, 응답 읽기, 비밀 파일 조회가 실패하면 WARN 로그에 원인을 남깁니다. Gemini 키와 일정 포스터 설정을 읽지 못했을 때도 오류에 원인이 이어집니다. Fallback delta: none.
- 인라인 시험을 별도 파일로 옮기고 Rust 1.101 표준 API로 내부 코드를 정리했습니다. 이 항목의 동작은 바뀌지 않습니다.

## r1.2.107 - 2026-12-30

- 이번 배포는 중앙 API 1.2.95와 알림 워커 1.0.41을 교체합니다. 수집기와 PO 발급기는 기존 이미지를 그대로 씁니다. DB 스키마와 게시된 메시지 문구는 바뀌지 않습니다.
- 일정 포스터 모델의 스트림에 데이터가 빈 이벤트가 섞여 있어도 건너뛰고 응답을 처리합니다. r1.2.105부터는 응답 전체를 오류로 처리했습니다.
- Iris로 보내는 요청을 헤더 단계에서 취소해도 스트림을 재설정합니다. Iris가 잘린 요청을 끝난 요청으로 받지 않습니다.
- H3 서버는 연결이 끊기면 보내던 응답을 바로 정리합니다. 종료할 때는 상대가 시간 초과까지 기다리지 않게 연결 종료를 먼저 알립니다.

