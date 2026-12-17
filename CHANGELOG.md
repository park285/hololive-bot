# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- 일정표와 달력의 그림자 블러에서 가운데의 반복 열도 행처럼 계산에서 빼고, 누적합을 16비트로 줄였습니다. ARM에서 47개 사례를 돌려 가며 렌더한 시간이 3.99초에서 3.76초로 줄었고 출력 픽셀은 같습니다.
- 수집 일정을 별도 읽기 전용 `bot/collectedschedule` 계층 대신 `schedule_posters`(`source='collected'`, epoch 4 migration 022)와 `schedule_poster_rows`로 통합했습니다. `schedule-poster-collected` 백그라운드 루프가 지정 5멤버(아소비대 4명·코요리)의 수집 방송을 공식 포스터와 같은 번역 파이프라인(`rows.translate`, 이름표, `glossary`, `week_terms`, `translation_memo`, `RowChecker`)으로 증분 번역해 저장하고, 공식 포스터 행 추출 시 자동 만료합니다. 변경 감지·알림·타 멤버 역참조·`week_terms`에서는 격리되며, `!스케쥴` 조회·렌더링·캐시·사전 렌더링은 `PublishedSchedule` 단일 경로를 공유합니다.


## r1.2.82 - 2026-12-17

- 하쿠이 코요리(`UC6eWCld0KwmyHFbAqK3V-Rw`) 주간 일정표 디자인 6종(`original`, `asakoyo-morning`, `editorial-pink`, `dream-spark`, `labcoat-editorial`, `lab-chalkboard`)을 추가했습니다. 고정 배경 캐시 한도는 21개 테마 실측(43.08MiB)에 맞춰 16개·48MiB에서 24개·56MiB로 올렸습니다.
- 확정 주간 일정표가 없는 주에도 지정 5멤버(아소비대 4명·코요리)는 `!스케쥴` 조회 시 수집된 방송 일정과 타 멤버 확정 일정표의 소규모 합방(8명 이하) 언급을 읽기 전용으로 조합해 임시 주간 카드(`수집 일정 · YYYY.MM.DD HH:MM`)를 렌더링하도록 추가했습니다. Free Chat·Shorts·프리미어 공개·시작 전 비공개·취소·소실 종료·유령 대기방·초단기 테스트 방송을 걸러내고, 전용 Valkey 캐시(`bot:schedule:collected:v1:…`, TTL 10분)로 분리해 사전 렌더링과 변경 알림에는 영향을 주지 않습니다.

## r1.2.81 - 2026-12-17

- 일정표에 게스트가 여러 명 나와도 한 채널에서 송출하는지 따로 판정합니다. 게시일과 인쇄된 첫날의 연도가 맞지 않으면 자동 확정을 보류합니다. 변경 글에 첨부된 일정표에도 같은 기준을 적용합니다.
- 예정대로 진행하는 공지와 실제 변경·취소를 구분하고, 방송 이력에서 시청 제한과 채팅 제한, 같은 장소에서 진행하는 합방과 원격 출연을 구분합니다.
- `sync-opt-current.sh --source-only`로 앱을 갱신할 때 기존 Quadlet 안내서의 내용 변경도 함께 반영합니다. 유닛 변경은 계속 거부합니다.
- `sync-opt-current.sh --valkey-only`가 Vault 관문 drop-in(`50-iris-vault-gate.conf`)이 설치된 중앙 Valkey unit을 늘 거부하던 문제를 고쳤습니다. 관문 정의와 바이트 단위로 같은 root 소유 0644 파일 하나만 허용하고, 다른 drop-in은 계속 거부합니다.

## r1.2.80 - 2026-12-16

- 달력과 일정표의 사전 렌더링은 메모리에 없는 카드를 Valkey에서 읽어 오지 않고, 해시만 비교해 만료 시간을 갱신합니다. 4K 전환 뒤 30분마다 달력 약 88MB를 다시 읽고 버리던 비용이 없어집니다. 달력 메모리 캐시 한도를 32MiB에서 96MiB로 올렸습니다.
- 멤버 사진 원본을 24시간 동안 메모리에 보관해(최대 256장, 32MiB) 같은 사진을 다시 내려받지 않습니다. 디코딩은 렌더마다 합니다.
- arm64 이미지를 `-C target-cpu=neoverse-n1`로 빌드합니다. Neoverse-N1이 아닌 arm64 호스트에 배포하려면 `--build-arg TARGET_CPU=generic`으로 다시 빌드합니다.
- `valkey-cache` 컨테이너 메모리 한도를 512MiB에서 1GiB로 올렸습니다. iris-stack에서 Valkey `maxmemory`를 320MB로 올리기 전에 이 한도를 먼저 적용해야 합니다.
