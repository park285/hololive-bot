# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

## r1.2.37 - 2026-12-02

- **주중 주간 일정 포스터 변경분 반영:** 이미 이번 주 확정 포스터가 있는 상태에서 주중에 멤버가 X에 같은 주 주간 일정표 이미지를 다시 올리면(수동 업로드 뒤 정식판·수정판 게시 포함), 변경 감지 파이프라인이 `Attached photo`로 사진 주소를 보존해 `judge`·`readPeriod`로 같은 주 주간 포스터 여부를 확인한 뒤 3회 투표 행 추출(`rows_extract`)과 포스터 대조 프롬프트(`posterMatchPromptTemplate`)로 현재 일정과 달라지거나 추가된 칸만 `schedule_poster_changes`로 반영합니다. 다른 주 포스터는 행 추출 없이 빈 변경으로 닫고, 주간 포스터가 아닌 일반 사진 글은 기존 텍스트 대응으로 이어 갑니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.37, hololive-api 1.2.29. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.36 - 2026-12-02

- **그룹 `!일정` 머리말:** r1.2.35의 `!일정 <그룹>`은 멤버마다 `📅 <멤버> 일정` 머리말을 이어 붙여, 일정이 있는 멤버가 한 명이면 그 멤버의 일정처럼 보였습니다. 이제 첫 줄은 `📅 <그룹> 그룹 일정 · N개 · D일 이내`이고, 일정이 있는 멤버마다 `<멤버> · N개` 소제목 아래에 방송을 싣고, 일정이 없는 멤버는 마지막 줄 `예정 없음:`에 모읍니다. 형식은 코드가 만들므로 migration이 없습니다. 멤버 하나의 `!일정`은 그대로입니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.36, hololive-api 1.2.28. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.35 - 2026-12-01

- **그룹 응답 묶음 발송:** r1.2.34의 그룹 `!스케쥴`·`!일정`은 멤버마다 응답을 따로 보냈습니다. 이제 `!스케쥴 <그룹>`은 카드를 모두 그린 뒤 멤버 ID 순으로 한 앨범에 담아 보내고, 앨범 한도(8장·합계 30 MiB)를 넘을 때만 멤버 단위로 앨범을 나눕니다. 텍스트 파일로 대신하는 멤버의 일정은 `schedule.txt` 하나로 모아 앨범 뒤에 보냅니다. 카드 하나라도 그리지 못하면 아무것도 보내지 않습니다. `!일정 <그룹>`은 기존 `CMD_CHANNEL_SCHEDULE` 템플릿으로 멤버별 구간을 만들어 한 메시지로 보내고, Iris 한 메시지 한도(16,000자)를 넘을 때만 멤버 구간 단위로 나눕니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.35, hololive-api 1.2.27. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

