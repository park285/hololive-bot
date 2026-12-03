# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

## r1.2.42 - 2026-12-03

- **`!달력`·`!스케쥴` 카드 JPEG(Q90) 전환 및 캐시 버전 갱신:** 불투명 카드 이미지인 `!달력`(캐시 `v8`)과 `!스케쥴`(캐시 `v5`) 출력을 PNG에서 `JPEG(Q90)`로 전환하고 단일 이미지 발송 MIME 타입을 `image/jpeg`로 맞춰, Valkey 캐시·Iris 전송 용량과 Waydroid KakaoTalk 이미지 디코딩·업로드 부하를 줄였습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.42, hololive-api 1.2.34. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.41 - 2026-12-03

- **일정 변경 감지 오탐·누락 수정:** `hololive_official` 공식 일정이 라이브 시작 시 `scheduled_at`을 실제 시작 시각으로 덮어쓰면서 지연 시작 방송이 일정 변경으로 오판되던 문제를 막도록 `official_streams.sql`에서 이미 시작·종료된 방송(`is_live`·`ended_at`·`youtube_live_sessions` 시작/종료)을 제외하고 `youtube_live_sessions.scheduled_start_time`·`holodex` 예정 시각을 우선 사용합니다. 콜라보 게스트 전파(`mentions`)는 원글 저장 성공 뒤 스테이징하고 작성자 글이 `relevant`(또는 기 `matched`)로 판별된 경우에만 승격해 `not_relevant` 시작 안내 트윗의 연쇄 전파를 차단합니다. 이미 예정 시각이 지난 칸을 인용 글·공식 일정 블록만으로 시각 변경하는 항목도 `past_time`으로 거절하고, Decisions API `kind` 질문의 `announce`·`other` 경계를 보강해 구체적 예정 시각이 있는 공지 오분류를 줄였으며, `Schedule poster post matched` 로그에 `kinds`·`reasons` 세부 개수를 기록합니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.41, hololive-api 1.2.33. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.40 - 2026-12-03

- **`!팩콘` 이모티콘 명령 이전 제거:** `!팩콘` 이모티콘 명령·런타임 스토어·레이트 리미트 및 `EMOTICON_DIR` 설정을 `chat-bot-go-kakao`로 이전하면서 `hololive-api`에서 제거했습니다. migration이 없습니다. Fallback delta: none.
- **`!달력`·`!스케쥴` 변경 시 사전 렌더 및 Valkey 캐시 최적화:** `CalendarCardRenderer.PrewarmCalendarImages`(이번·다음·저번 달 7개 테마)와 `ScheduleCardRenderer.PrewarmScheduleCards`(멤버별 전체 variant, 메모리 캐시 상한 64)를 추가해 미캐시 항목만 사진 1회 다운로드로 사전 렌더해 Valkey에 저장합니다. 포스터 주간 수정·거절·행 추출·주중 변경·슬롯 보정·템플릿 변경·멤버 정보 변경·프로필 사진 동기화 직후 `MemberCache`와 달력 엔트리 캐시를 갱신하고 `CardPrerenderer`를 즉시 깨워 Valkey를 갱신합니다(안전망 30분 주기). migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.40, hololive-api 1.2.32. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

