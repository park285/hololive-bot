# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

## r1.2.40 - 2026-12-03

- **`!팩콘` 이모티콘 명령 이전 제거:** `!팩콘` 이모티콘 명령·런타임 스토어·레이트 리미트 및 `EMOTICON_DIR` 설정을 `chat-bot-go-kakao`로 이전하면서 `hololive-api`에서 제거했습니다. migration이 없습니다. Fallback delta: none.
- **`!달력`·`!스케쥴` 변경 시 사전 렌더 및 Valkey 캐시 최적화:** `CalendarCardRenderer.PrewarmCalendarImages`(이번·다음·저번 달 7개 테마)와 `ScheduleCardRenderer.PrewarmScheduleCards`(멤버별 전체 variant, 메모리 캐시 상한 64)를 추가해 미캐시 항목만 사진 1회 다운로드로 사전 렌더해 Valkey에 저장합니다. 포스터 주간 수정·거절·행 추출·주중 변경·슬롯 보정·템플릿 변경·멤버 정보 변경·프로필 사진 동기화 직후 `MemberCache`와 달력 엔트리 캐시를 갱신하고 `CardPrerenderer`를 즉시 깨워 Valkey를 갱신합니다(안전망 30분 주기). migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.40, hololive-api 1.2.32. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.39 - 2026-12-02

- **`!팩콘` 사용자별 레이트 리미트 추가:** 이모티콘 이미지 발송에 인당 1분 2장 슬라이딩 윈도우 제한(`UserRateLimiter`)을 적용했습니다. `!팩콘 목록`·카테고리 목록 조회와 미등록 키 오타는 횟수를 차감하지 않으며, 한도를 넘기면 이미지를 보내지 않고 남은 대기 초를 안내합니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.39, hololive-api 1.2.31. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.38 - 2026-12-02

- **`!팩콘` 이모티콘 명령 추가:** bot plane에 런타임 데이터 디렉터리(`/app/data/emoticons`, `EMOTICON_DIR`로 변경 가능) 기반 이모티콘 스토어와 `!팩콘` 명령을 추가했습니다. `!팩콘`은 전체 랜덤 1장, `!팩콘 <카테고리|키>`는 해당 카테고리 또는 키에서 랜덤 1장(방·범위별 직전 중복 회피), `!팩콘 목록`과 `!팩콘 <카테고리> 목록`은 카테고리·키 목록을 안내합니다. 이미지는 Git에 추적하지 않고(`data/emoticons/` 무시), `os.OpenRoot`로 경로 탈출을 차단하며, `!도움말`에는 노출하지 않습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.38, hololive-api 1.2.30. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

