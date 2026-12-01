# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

## r1.2.35 - 2026-12-01

- **그룹 응답 묶음 발송:** r1.2.34의 그룹 `!스케쥴`·`!일정`은 멤버마다 응답을 따로 보냈습니다. 이제 `!스케쥴 <그룹>`은 카드를 모두 그린 뒤 멤버 ID 순으로 한 앨범에 담아 보내고, 앨범 한도(8장·합계 30 MiB)를 넘을 때만 멤버 단위로 앨범을 나눕니다. 텍스트 파일로 대신하는 멤버의 일정은 `schedule.txt` 하나로 모아 앨범 뒤에 보냅니다. 카드 하나라도 그리지 못하면 아무것도 보내지 않습니다. `!일정 <그룹>`은 기존 `CMD_CHANNEL_SCHEDULE` 템플릿으로 멤버별 구간을 만들어 한 메시지로 보내고, Iris 한 메시지 한도(16,000자)를 넘을 때만 멤버 구간 단위로 나눕니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.35, hololive-api 1.2.27. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.34 - 2026-12-01

- **그룹 일괄 조회:** `!스케쥴`·`!라이브`·`!예정`·`!일정`·`!방송이력`·`!방송시간`이 멤버 이름 자리에 그룹 이름(`members.units` 값이나 `아소비`·`리글로스`·`holox`·`3기생` 같은 별칭)을 받아 그 그룹의 졸업하지 않은 멤버 전체를 조회합니다. `!라이브`·`!예정`·`!방송이력`·`!방송시간`은 한 응답으로 보내고, `!방송시간`은 줄마다 멤버 이름을 붙입니다. `!스케쥴`·`!일정`은 결과가 있는 멤버마다 한 응답씩 보냅니다. 유닛 이름을 이름이나 별칭으로 가진 유닛 공식 채널도 그룹에 들어갑니다. 그룹 이름을 멤버 이름보다 먼저 해석하므로 이 명령들에서 `아소비`·`리글로스`·`플로우글로우`·`플글`은 유닛 공식 채널 하나가 아니라 공식 채널과 멤버 전체를 가리킵니다. `!알람`과 멤버 정보는 바뀌지 않습니다. 도움말(`CMD_HELP`)은 migration이 필요해 아직 그룹 사용법을 담지 않습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.34, hololive-api 1.2.26. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.33 - 2026-12-01

- **주석 금지 검사와 formal 게이트 정본 동기화:** ast-grep에 `no-hidden-comments-kotlin` 규칙을 더했습니다. Kotlin 파서가 구문 노드로 만들지 않는 블록 주석과 KDoc(앞에 다른 코드가 있을 때 `enum`·`annotation`·`expect`·`actual`·`external`·`abstract`로 시작하는 선언 바로 앞)도 이제 검사에 걸리며, 여러 줄 문자열 안의 `/*`는 걸리지 않습니다. `scripts/ci/verify-tools.sh formal`은 `verification/tla/<Model>/`의 `<Model>.cfg`만이 아니라 그 폴더의 모든 `.cfg`로 TLC를 실행합니다.
- **형식 검증:** 답장 outbox의 발송·handoff 정산 펜싱, 같은 방의 순서, 자동 재발송 한도와 기한을 검사하는 TLA+ 모델 `ReplyOutbox`를 더했습니다. `AlarmDispatchClaim`·`CollectionJobLease`·`JSONNameOrder`의 동기화 커밋도 옮겼습니다.
- **반복 관측 압축:** 직전 관측과 payload·`schedule_observed_at`·completeness·continuity·`source_event_at`·contract generation·결정 집합이 모두 같은 관측을 반복 관측으로 판정합니다(직전 값은 `source_observation_repeat_heads`). 반복 관측은 `source_observation_applications`에 `community_window` 결정만 남깁니다. 커뮤니티·영상·쇼츠·라이브 스냅샷·live check의 반복 관측은 `source_observation_repeats`에 표시되고, 보존 tick의 마지막 단계가 `YOUTUBE_PLANE_RETENTION_REPEAT_OBSERVATION_DAYS`(기본 1일, `hololive-api.container`가 `compose.env` 값을 넘기며 값이 없으면 기본값) 뒤에 지우고, 삭제량은 `hololive_youtube_plane_retention_deleted_total{table="source_observation_repeats"}`로 봅니다. schedule·채널 프로필·사진의 반복 관측, 변화 시점, subject별 최신 관측, 기존 보존 보호 대상과 커뮤니티 subject head는 kind별 기간(live check 2일, 그 밖 7~30일)을 유지합니다. 반복 관측이 지워지면 `SET NULL` FK를 가진 audit 행의 observation id도 그만큼 일찍 비워집니다. 정본 상태와 알림 판단은 바뀌지 않습니다. 반복 판정은 처리 완료 순서를 따르므로, 재시도로 늦게 처리된 관측이 있으면 그 subject의 관측 하나가 반복으로 잘못 기록될 수 있습니다. 2026-11-30 운영 표본에서 관측의 약 84%, applications 행의 약 80%가 반복이었으므로 행 수가 크게 줄 것으로 예상하지만 이는 추정입니다. payload는 변화 시점 관측과 최신 관측이 같은 행을 계속 참조하므로 거의 줄지 않습니다. 효과는 배포 뒤 기존 관측이 kind별 기간을 지나는 약 7일에 걸쳐 나타나며, 비운 공간은 표 안에서 재사용될 뿐이어서 디스크 파일은 그 뒤 `source_observations`·applications를 REPACK해야 줄어듭니다. migration 017이 표 3개와 `delete_source_observation_repeat_window` 함수를 추가하며, migration은 승인된 정비 창에서 hololive-api 배포보다 먼저 적용합니다. 기존 관측은 반복으로 소급 표시하지 않습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.33, hololive-api 1.2.25, hololive-alarm-worker 1.0.19. migration 017이 있어 「대기 migration 적용 창」으로 API와 alarm-worker를 함께 교체합니다. alarm-worker 코드는 바뀌지 않았지만 창의 `--quiesce`·`--resume`이 배포 트리와 같은 revision의 후보를 요구하므로 다시 빌드합니다. collector와 PO issuer는 다시 배포하지 않고 창 동안 멈췄다가 실행 중이던 release 그대로 다시 띄웁니다.

