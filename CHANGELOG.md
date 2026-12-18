# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

## r1.2.86 - 2026-12-18

- 주간 일정표에서 시각 표기가 길거나 제목이 여러 줄이어도 제목과 언어 배지가 한 열에 맞도록 고쳤습니다. 쿄코의 `polished` 시안에서는 휴방일의 언어 태그가 다른 날의 제목을 밀어내던 문제도 고쳤습니다. 수정한 카드가 바로 보이도록 캐시 키를 `v12`로 올렸습니다.
- 휴방 문구가 길어도 다른 날의 글자 크기는 유지합니다. 츠즈리 테마에서 같은 날에 휴방과 방송이 함께 있으면 달 아이콘을 `휴방` 뒤에 그려 제목 시작점을 맞춥니다.
- 일정표와 달력의 사진을 처리할 때 디코딩한 RGBA 버퍼를 재사용해 메모리 복사를 줄였습니다.
- 주간 일정표와 월간 달력의 그림자에서 블러를 제거하고, 일반 글자는 가로세로 2배로 그려 가장자리를 매끄럽게 했습니다. 출력은 기존 2880×3840 PNG를 유지합니다.
- `hololive-api`의 YouTube plane(`src/youtube`)을 새 워크스페이스 크레이트 `hololive/hololive-youtube`로 분리했습니다. 실행 동작, 바이너리와 이미지 구성은 같습니다. 1줄 수정 뒤 `hololive-api`의 `clippy --all-targets`는 17.3~18.1초에서 11.4~11.8초로 줄었고, YouTube plane만 고칠 때는 새 크레이트만 검증해 5.4~5.6초에 끝납니다. YouTube plane 시험은 `cargo test -p hololive-youtube`로 실행합니다.
- `hololive-api`의 admin plane(`src/admin`)을 새 크레이트 `hololive/hololive-admin`으로, admin·bot plane이 함께 쓰던 ACL·알람 HTTP client·Gemini 판정 client·외부 요청 차단·준비 상태 검사·일정 포스터 저장소를 `hololive/hololive-api-shared`로 분리했습니다. 실행 동작, 바이너리와 이미지 구성은 같습니다. admin plane 시험은 `cargo test -p hololive-admin`, 공용 코드 시험은 `cargo test -p hololive-api-shared`로 실행합니다.
- bot plane의 명령 처리·답장 문구·이미지 렌더링을 새 크레이트 `hololive/hololive-bot-commands`로, bot durable 저장소와 운영 명령을 `hololive/hololive-bot-durability`로, 알람 워커의 YouTube 발송을 `hololive/hololive-alarm-youtube`로 분리했습니다. 실행 동작, 바이너리와 이미지 구성은 같습니다. 각 시험은 `cargo test -p <크레이트 이름>`으로 실행합니다.
- admin plane의 일정 포스터 수집·행 추출·변경 감지를 새 크레이트 `hololive/hololive-schedule-poster`로 분리했습니다. 실행 동작, 바이너리와 이미지 구성은 같습니다. 이번 분리를 모두 마친 뒤 1줄 수정의 `clippy --workspace --all-targets`는 17.3~18.0초에서 7.2~8.3초로 줄었고, `hololive-api` 바이너리는 5.1% 커졌습니다.

## r1.2.85 - 2026-12-17

- 수집 일정에서 같은 시각에 시작한 다른 채널 방송을 주제가 달라도 같은 합방으로 합쳐, 그 방송 출연자가 본인 방송 행에 섞이던 문제를 고쳤습니다(예: 코요리의 마리오 카트 연습과 스우의 토츠마치). 두 방송의 Holodex 주제가 모두 있고 서로 다르면 따로 둡니다.
- 수집 일정 행이 실제 시작 시각(18:59, 21:34)으로 표시되던 것을, 예정 시각과 5분 이내이고 날짜가 같으면 예정 시각(19:00, 21:30)으로 표시합니다.
- 수집 방송 제목에 Holodex 주제가 로마자로 들어 있으면 번역 입력 배지로 넘겨, `ハイシン -Haishin-` 같은 게임 이름을 일반 단어로 번역하던 문제를 줄입니다.

## r1.2.84 - 2026-12-17

- X 포스터 후보 수집의 페이지 상한을 10에서 20으로 올려 같은 타임라인을 읽는 변경 감지와 한 상한(`MAX_TIMELINE_PAGES`)을 쓰게 했습니다. 답글을 포함해 하루 20건 안팎을 올리는 계정은 8일 수집 범위가 11쪽에 걸쳐, 매 수집 주기가 `collect target <X 사용자 ID>: schedule collection incomplete: max_pages` 오류로 끝났습니다. 운영 문서의 상한 도달 로그 설명도 실제 Error 로그로 바로잡았습니다.
