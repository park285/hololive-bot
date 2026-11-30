# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- **확정 일정 포스터 주별 목록:** 관리 API `GET /api/holo/schedule-posters`가 `status=confirmed`와 함께 선택 query `weekStart`(JST 날짜)를 받습니다. 주 범위가 그 날짜부터 7일과 겹치는 확정본을 주 시작일, 채널 ID, id 순으로 100건까지 돌려주며(`queries/list_week.sql`), `weekStart`가 없으면 지금처럼 상태별 최근 50건입니다. 관리 API 계약에 query가 추가되고 `SchedulePosterList.posters`의 `maxItems`가 100으로 늘었습니다. 옛 hololive-api는 `weekStart`가 든 요청을 400으로 거절하므로 hololive-api를 먼저 배포한 뒤 iris-console gateway와 Android 앱을 배포합니다. Fallback delta: none.

## r1.2.29 - 2026-11-30

- **일정 포스터 업로드 출처를 글로 받음:** 관리자 업로드의 `postUrl`은 이제 https 주소가 아니어도 됩니다. 2048자(문자 수) 이하이고 앞뒤 공백과 제어 문자가 없는 글(예: "소피아 방송 2:20:10")이면 받습니다. 길이는 바이트가 아니라 문자 수로 셉니다. epoch 4 migration 016이 `chk_schedule_posters_source`의 `manual` 조건을 같은 규칙으로 바꾸고, `contracts/016`이 그 head를 검사합니다. 관리 API 계약의 업로드 요청과 `SchedulePoster.postUrl` 응답 pattern이 넓어졌으므로 iris-console gateway와 Android 앱을 먼저 배포한 뒤 hololive-api를 배포합니다. 주소가 아닌 출처가 하나라도 저장되면 이전 gateway generation은 그 포스터가 든 목록을 502로 거절합니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.29, hololive-api 1.2.21, hololive-alarm-worker 1.0.18. migration 016이 있어 「대기 migration 적용 창」으로 API와 alarm-worker를 함께 교체합니다. alarm-worker 코드는 바뀌지 않았지만 창의 `--quiesce`·`--resume`이 배포 트리와 같은 revision의 후보를 요구하므로 다시 빌드합니다. collector와 PO issuer는 다시 배포하지 않고 창 동안 멈췄다가 실행 중이던 release 그대로 다시 띄웁니다.

## r1.2.28 - 2026-11-30

- **일정 포스터 관리자 업로드:** 수집기가 받지 못한 주간 일정 포스터(방송 화면에만 나온 일정표 등)를 관리 API `POST /api/holo/schedule-posters/uploads`로 올립니다. 본문은 채널 ID, 출처 https 주소, 원본 750,000바이트 이하 그림의 base64입니다(공용 서버의 요청 본문 한도 1MiB 안). 그림 형식은 수집과 같은 내용 판정(JPEG·PNG·WebP)을 쓰고, 후보는 자동 검토 없이 바로 관리자 검토 대기가 됩니다. 같은 멤버의 같은 그림은 같은 id로 합쳐 `created:false`를 돌려줍니다. 새 출처 `manual`을 받도록 epoch 4 migration 015가 `chk_schedule_posters_source`를 바꾸고, `contracts/015`가 그 head를 검사합니다. 관리 API 계약의 `SchedulePoster.postUrl`·`imageUrl` pattern이 넓어졌으므로 iris-console gateway와 Android 앱을 먼저 배포한 뒤 hololive-api를 배포합니다. migration 015는 정비 창에서 적용합니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.28, hololive-api 1.2.20, hololive-alarm-worker 1.0.17. migration 015가 있어 「대기 migration 적용 창」으로 API와 alarm-worker를 함께 교체합니다. alarm-worker 코드는 바뀌지 않았지만 창의 `--quiesce`·`--resume`이 배포 트리와 같은 revision의 후보를 요구하므로 다시 빌드합니다. collector와 PO issuer는 다시 배포하지 않고 창 동안 멈췄다가 실행 중이던 release 그대로 다시 띄웁니다.

## r1.2.27 - 2026-11-29

- **Valkey 9.2.1:** `valkey-cache` 이미지(이미지 태그, Quadlet `VALKEY_IMAGE`, `build-all.sh` upstream digest `3ad5a213…`)와 시험 fixture를 `valkey:9.2.1-alpine3.24`로 올렸습니다. 9.2.1은 9.2.0의 TLS 인증서 로딩 회귀와 IO thread·forkless save 충돌을 고칩니다. 9.2부터 `ZRANGEBYSCORE`·`ZCOUNT`는 `(`만 있는 점수 경계를 거부하지만, 명령 허용 스크립트는 항상 숫자를 붙인 `(<cutoff>`를 씁니다. `valkey-cache`는 `appendonly no`·`save ""`인 휘발 캐시라 컨테이너를 다시 만들면 메모리 상태가 비워집니다. 같은 알림의 재발송은 PostgreSQL `alarm_dispatch_deliveries`의 `UNIQUE (dedupe_key)`가 막습니다.
- **릴리스:** 루트 VERSION 1.2.27. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 빌드하지 않고, host `compose.env`의 `VALKEY_IMAGE`와 `valkey-cache` unit만 교체합니다.

