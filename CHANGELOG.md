# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- **주석 금지 검사와 formal 게이트 정본 동기화:** ast-grep에 `no-hidden-comments-kotlin` 규칙을 더했습니다. Kotlin 파서가 구문 노드로 만들지 않는 블록 주석과 KDoc(앞에 다른 코드가 있을 때 `enum`·`annotation`·`expect`·`actual`·`external`·`abstract`로 시작하는 선언 바로 앞)도 이제 검사에 걸리며, 여러 줄 문자열 안의 `/*`는 걸리지 않습니다. `scripts/ci/verify-tools.sh formal`은 `verification/tla/<Model>/`의 `<Model>.cfg`만이 아니라 그 폴더의 모든 `.cfg`로 TLC를 실행합니다.
- **형식 검증:** 답장 outbox의 발송·handoff 정산 펜싱, 같은 방의 순서, 자동 재발송 한도와 기한을 검사하는 TLA+ 모델 `ReplyOutbox`를 더했습니다. `AlarmDispatchClaim`·`CollectionJobLease`·`JSONNameOrder`의 동기화 커밋도 옮겼습니다.
- **반복 관측 압축:** 직전 관측과 payload·`schedule_observed_at`·completeness·continuity·`source_event_at`·contract generation·결정 집합이 모두 같은 관측을 반복 관측으로 판정합니다(직전 값은 `source_observation_repeat_heads`). 반복 관측은 `source_observation_applications`에 `community_window` 결정만 남깁니다. 커뮤니티·영상·쇼츠·라이브 스냅샷·live check의 반복 관측은 `source_observation_repeats`에 표시되고, 보존 tick의 마지막 단계가 `YOUTUBE_PLANE_RETENTION_REPEAT_OBSERVATION_DAYS`(기본 1일, `hololive-api.container`가 `compose.env` 값을 넘기며 값이 없으면 기본값) 뒤에 지우고, 삭제량은 `hololive_youtube_plane_retention_deleted_total{table="source_observation_repeats"}`로 봅니다. schedule·채널 프로필·사진의 반복 관측, 변화 시점, subject별 최신 관측, 기존 보존 보호 대상과 커뮤니티 subject head는 kind별 기간(live check 2일, 그 밖 7~30일)을 유지합니다. 반복 관측이 지워지면 `SET NULL` FK를 가진 audit 행의 observation id도 그만큼 일찍 비워집니다. 정본 상태와 알림 판단은 바뀌지 않습니다. 반복 판정은 처리 완료 순서를 따르므로, 재시도로 늦게 처리된 관측이 있으면 그 subject의 관측 하나가 반복으로 잘못 기록될 수 있습니다. 2026-11-30 운영 표본에서 관측의 약 84%, applications 행의 약 80%가 반복이었으므로 행 수가 크게 줄 것으로 예상하지만 이는 추정입니다. payload는 변화 시점 관측과 최신 관측이 같은 행을 계속 참조하므로 거의 줄지 않습니다. 효과는 배포 뒤 기존 관측이 kind별 기간을 지나는 약 7일에 걸쳐 나타나며, 비운 공간은 표 안에서 재사용될 뿐이어서 디스크 파일은 그 뒤 `source_observations`·applications를 REPACK해야 줄어듭니다. migration 017이 표 3개와 `delete_source_observation_repeat_window` 함수를 추가하며, migration은 승인된 정비 창에서 hololive-api 배포보다 먼저 적용합니다. 기존 관측은 반복으로 소급 표시하지 않습니다. Fallback delta: none.

## r1.2.32 - 2026-12-01

- **탭 수집의 중복 파싱 제거:** YouTube.js helper는 요청한 탭 페이지를 받으면 파서 진단을 위해 페이지 전체를 파싱하고, 이어서 선택된 탭 본문만 다시 파싱했습니다. 이제 진단용 파싱에서 선택된 탭 본문을 빼므로 그 본문은 투영 파싱에서 한 번만 파싱됩니다. 성공한 수집의 결과와 진단이 닿는 노드는 같습니다. 선택된 탭 본문과 페이지의 다른 부분이 동시에 깨진 드문 경우에는 먼저 보고되는 오류가 달라질 수 있습니다. 실제 채널 응답을 재생한 측정에서 streams·videos 수집 한 건의 helper CPU가 약 6~7% 줄었고 community는 차이가 없었습니다. collector를 다시 배포하면 적용되며 migration은 없습니다. Fallback delta: none.
- **채널 홈 본문 파싱 생략:** YouTube.js helper는 채널·커뮤니티·콘텐츠 수집마다 채널 홈 응답(실측 0.8~1.9 MB)을 받아 전체를 파싱했습니다. 이제 선택된 Home(`featured`) 탭 본문은 수집 대상이 아니므로 파싱하지 않습니다. 홈 응답의 header·metadata·탭 목록·alerts와, about처럼 다른 탭이 선택된 응답의 본문은 그대로 파싱합니다. 이에 따라 Home 본문의 파서 오류로 수집 전체가 `parser_drift`로 실패하던 경우가 없어지고, 그 영역의 파서 변화도 더 이상 보고되지 않습니다. Home 본문의 파서 오류와 ERROR alert가 함께 있으면 보고되는 오류가 `collection_failed`로 바뀝니다. 실제 채널 응답을 운영 RPC 비율로 재생한 측정에서 helper CPU가 약 16% 줄었고 RPC 결과는 같았습니다. collector를 다시 배포하면 적용되며 migration은 없습니다. Fallback delta: none.
- **빌드 context 격리:** `build-all.sh`가 checkout 디렉터리 대신, Git이 추적하거나 무시하지 않는 파일만 담은 임시 디렉터리를 podman build context로 넘깁니다. checkout 아래에 호스트 bind mount(빌드 캐시 등)가 있으면 rootless podman이 context overlay를 만들지 못해(`overlayfs: failed to clone lowerpath`) 빌드가 시작 전에 멈췄습니다. Git 무시 대상 파일은 더 이상 context에 들어가지 않습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.32, hololive-api 1.2.24. migration이 없습니다. YouTube.js helper가 바뀌어 collector c와 PO issuer는 `po-central-cutover.sh c`로, 그 뒤 iris-seoul collector b는 `po-central-cutover.sh b`로 다시 배포합니다. r1.2.20에 머물러 있던 kapu collector d는 `kapu-d-cutover.py`로, Osaka collector a는 `ap-host-native-deploy.sh osaka --apply`로 함께 올립니다. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.31 - 2026-11-30

- **의존성 갱신:** hololive-api의 `shared-go/sqlite`를 v1.0.3으로 올렸습니다(적체 중 inbox claim이 head마다 pending 인덱스를 훑지 않게 한 수정). 간접 의존성 `gorilla/websocket`은 v1.5.3의 GO-2026-6278(WebSocket mask key를 약한 난수로 만듦)이 고쳐진 커밋 `v1.5.4-0.20240701034025-d67f41855da4`로 고정했습니다. 정식 수정 tag는 아직 없고, `google.golang.org/genai`를 거쳐 들어오며 코드가 취약 함수를 호출하지는 않습니다. po-sandbox npm lockfile의 전이 의존성(`lru-cache` 11.5.4, `tldts` 7.6.3)을 갱신했습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.31, hololive-api 1.2.23. migration이 없습니다. hololive-api는 다시 빌드해 단일 서비스 배포 helper로 교체합니다. po-sandbox lockfile이 바뀌어 collector c와 PO issuer는 `po-central-cutover.sh c`로, 그 뒤 iris-seoul collector b는 `po-central-cutover.sh b`로 다시 배포합니다. hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.30 - 2026-11-30

- **확정 일정 포스터 주별 목록:** 관리 API `GET /api/holo/schedule-posters`가 `status=confirmed`와 함께 선택 query `weekStart`(JST 날짜)를 받습니다. 주 범위가 그 날짜부터 7일과 겹치는 확정본을 주 시작일, 채널 ID, id 순으로 100건까지 돌려주며(`queries/list_week.sql`), `weekStart`가 없으면 지금처럼 상태별 최근 50건입니다. 관리 API 계약에 query가 추가되고 `SchedulePosterList.posters`의 `maxItems`가 100으로 늘었습니다. 옛 hololive-api는 `weekStart`가 든 요청을 400으로 거절하므로 hololive-api를 먼저 배포한 뒤 iris-console gateway와 Android 앱을 배포합니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.30, hololive-api 1.2.22. migration이 없어 hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector, PO issuer는 바뀌지 않아 다시 배포하지 않습니다.
