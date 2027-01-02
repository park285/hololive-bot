# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- 명령 수신함이 아직 처리 중이면 보존 기간이 지나도 그 명령의 실행 기록을 지우지 않습니다. 전에는 오래 멈춘 명령의 기록이 먼저 지워져 같은 명령을 다시 실행할 수 있었습니다. Fallback delta: none.
- 명령 처리가 중간에 취소되면 임대 갱신도 함께 멈춥니다. 다른 작업자가 임대 만료 뒤 그 명령을 이어받을 수 있습니다.
- PO 발급기의 만료 타이머가 종료 처리 도중 자신을 취소하지 않습니다. 웹훅 처리기는 종료한 뒤 지표와 함께 해제됩니다.
- X 스페이스 조회가 429를 받으면 응답을 받은 시각부터 대기 시간을 셉니다. 전에는 조회를 시작한 시각부터 세어 일찍 다시 요청할 수 있었습니다.
- 수집기는 채널 정보만 읽을 때도 응답이 요청한 채널의 것인지 확인합니다.
- epoch-5 마이그레이션 002의 되돌리기 스크립트는 적용 기록과 참석 판정 자료를 확인하지 못하면 아무것도 지우지 않습니다. 적용 스크립트는 바꾸지 않았습니다.
- 발송함 보존 스크립트는 0으로 시작하는 숫자를 10진수로 읽습니다. 전에는 `020000`이 상한 10000을 통과했습니다.
- 모듈의 소유 관계를 정리해 서로 참조하던 모듈을 나눴습니다. 게시된 메시지 문구와 렌더링 결과, DB 스키마는 같습니다.

## r1.2.112 - 2027-01-01

- 이번 배포는 X 타임라인을 읽는 수집기 c·a와 같은 슬롯의 PO 발급기만 1.2.100으로 교체합니다. 중앙 API와 알림 워커, b·d 슬롯, DB 스키마와 게시된 메시지 문구는 바뀌지 않습니다.
- collector가 대상 X 계정을 다시 읽는 간격을 7~11분에서 3~5분으로 줄입니다. 대상 5개를 계정 하나로 읽을 때 평소 요청 수는 1시간에 약 30번에서 약 70번으로 늘며, 계정당 1시간 120번 상한은 그대로입니다. 기준은 [요청 간격](docs/current/services/collector.md#요청-간격)에 있습니다.

## r1.2.111 - 2027-01-01

- 중앙 API만 1.2.99로 교체합니다. 알림 워커와 수집기, PO 발급기, DB 스키마와 게시된 메시지 문구는 바뀌지 않습니다.
- 일정표 처리 중 Vertex AI의 SSE 이벤트가 크기 상한과 일치할 때 줄 구분자가 나뉘어 도착해도 응답을 정상적으로 처리합니다.

## r1.2.110 - 2027-01-01

- 이번 배포는 중앙 API 1.2.98, 알림 워커 1.0.44, 수집기 a~d와 PO 발급기(1.2.98)를 교체하고 epoch-5 마이그레이션 004를 적용합니다. 게시된 메시지 문구는 바뀌지 않습니다.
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
