# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- **일정 포스터 업로드 출처를 글로 받음:** 관리자 업로드의 `postUrl`은 이제 https 주소가 아니어도 됩니다. 2048자(문자 수) 이하이고 앞뒤 공백과 제어 문자가 없는 글(예: "소피아 방송 2:20:10")이면 받습니다. 길이는 바이트가 아니라 문자 수로 셉니다. epoch 4 migration 016이 `chk_schedule_posters_source`의 `manual` 조건을 같은 규칙으로 바꾸고, `contracts/016`이 그 head를 검사합니다. 관리 API 계약의 업로드 요청과 `SchedulePoster.postUrl` 응답 pattern이 넓어졌으므로 iris-console gateway와 Android 앱을 먼저 배포한 뒤 hololive-api를 배포합니다. 주소가 아닌 출처가 하나라도 저장되면 이전 gateway generation은 그 포스터가 든 목록을 502로 거절합니다. Fallback delta: none.

## r1.2.28 - 2026-11-30

- **일정 포스터 관리자 업로드:** 수집기가 받지 못한 주간 일정 포스터(방송 화면에만 나온 일정표 등)를 관리 API `POST /api/holo/schedule-posters/uploads`로 올립니다. 본문은 채널 ID, 출처 https 주소, 원본 750,000바이트 이하 그림의 base64입니다(공용 서버의 요청 본문 한도 1MiB 안). 그림 형식은 수집과 같은 내용 판정(JPEG·PNG·WebP)을 쓰고, 후보는 자동 검토 없이 바로 관리자 검토 대기가 됩니다. 같은 멤버의 같은 그림은 같은 id로 합쳐 `created:false`를 돌려줍니다. 새 출처 `manual`을 받도록 epoch 4 migration 015가 `chk_schedule_posters_source`를 바꾸고, `contracts/015`가 그 head를 검사합니다. 관리 API 계약의 `SchedulePoster.postUrl`·`imageUrl` pattern이 넓어졌으므로 iris-console gateway와 Android 앱을 먼저 배포한 뒤 hololive-api를 배포합니다. migration 015는 정비 창에서 적용합니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.28, hololive-api 1.2.20, hololive-alarm-worker 1.0.17. migration 015가 있어 「대기 migration 적용 창」으로 API와 alarm-worker를 함께 교체합니다. alarm-worker 코드는 바뀌지 않았지만 창의 `--quiesce`·`--resume`이 배포 트리와 같은 revision의 후보를 요구하므로 다시 빌드합니다. collector와 PO issuer는 다시 배포하지 않고 창 동안 멈췄다가 실행 중이던 release 그대로 다시 띄웁니다.

## r1.2.27 - 2026-11-29

- **Valkey 9.2.1:** `valkey-cache` 이미지(이미지 태그, Quadlet `VALKEY_IMAGE`, `build-all.sh` upstream digest `3ad5a213…`)와 시험 fixture를 `valkey:9.2.1-alpine3.24`로 올렸습니다. 9.2.1은 9.2.0의 TLS 인증서 로딩 회귀와 IO thread·forkless save 충돌을 고칩니다. 9.2부터 `ZRANGEBYSCORE`·`ZCOUNT`는 `(`만 있는 점수 경계를 거부하지만, 명령 허용 스크립트는 항상 숫자를 붙인 `(<cutoff>`를 씁니다. `valkey-cache`는 `appendonly no`·`save ""`인 휘발 캐시라 컨테이너를 다시 만들면 메모리 상태가 비워집니다. 같은 알림의 재발송은 PostgreSQL `alarm_dispatch_deliveries`의 `UNIQUE (dedupe_key)`가 막습니다.
- **릴리스:** 루트 VERSION 1.2.27. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 빌드하지 않고, host `compose.env`의 `VALKEY_IMAGE`와 `valkey-cache` unit만 교체합니다.

## r1.2.26 - 2026-11-28

- **응답 outbox 정리의 writer 점유 상한:** `durable_prune_outbox.sql`은 종료 상태와 수동 검토 상태를 OR로 묶은 뒤 만료 행 전체를 정렬하고 나서 batch만큼 지웠습니다. 그래서 쓰기 transaction 안의 정렬 비용이 만료 backlog에 비례했고, 통계상 만료 행이 많으면 planner가 retention index 대신 표 전체 SCAN을 골랐습니다. 이제 두 상태를 각자의 partial index 순서로 batch만큼만 읽어 합친 뒤 오래된 순서로 batch를 지우므로, 정렬 입력이 batch의 두 배를 넘지 않습니다. 지우는 행과 순서(`updated_at`, `id`)는 같습니다. 만료 행이 대부분인 경우의 계획 시험과 두 상태에 걸친 정리 순서 시험을 더했습니다. Fallback delta: none.
- **SQLite 통계 갱신:** hololive-api의 `shared-go/sqlite`를 v1.0.2(`36a1225`)로 올렸습니다. bot plane 상태 DB를 열 때, 마이그레이션 뒤, 그리고 한 시간마다 `PRAGMA optimize`가 통계를 만들고 갱신합니다. 대표 행을 넣은 시험 DB에서 durability 쿼리의 계획은 바뀌지 않았습니다. pending 행이 없을 때 분석한 통계로 계획해도 durability 쿼리 53개는 적체 상태에서 새로 분석한 통계와 계획이 같습니다. security workflow가 받는 shared-go 고정 commit도 `sqlite/v1.0.2`(`36a1225`)로 올렸습니다. 검사 내용은 바뀌지 않습니다. Fallback delta: none.
- **의존성 최신화:** Go 5개 모듈의 `quic-go` v0.66.0, `miniredis/v2` v2.41.0, `moby/sys/user` v0.5.1, `cloud.google.com/go/auth` v0.24.5, `google.golang.org/api` v0.317.0과 간접 의존성, youtubejs의 `@types/node` 26.6.11과 eventgrade·po-sandbox·youtubejs lockfile을 올렸습니다. ingress nginx는 1.31.10(이미지 태그, Quadlet `NGINX_IMAGE`, `build-all.sh` upstream digest)입니다. distroless `static-debian13` 기반 이미지와 PostgreSQL 19.0-alpine(운영 `holo-postgres` upstream 포함) digest는 같은 태그의 현재 index로 바꿨습니다. CI의 `actions/setup-python`은 v7.1.0 커밋으로 맞췄습니다. Valkey 9.1.3과 PostgreSQL 19.0 버전은 계약 고정값이라 그대로 둡니다. Go 모듈과 distroless 기반 이미지는 이번 hololive-api·alarm-worker image에 들어갑니다. nginx·PostgreSQL 실행 image는 host `compose.env`의 identity가 정하므로 이번 배포로 바뀌지 않습니다.
- **릴리스:** 루트 VERSION 1.2.26, hololive-api 1.2.19, hololive-alarm-worker 1.0.16. 두 image 모두 의존성과 기반 이미지가 바뀌어 다시 빌드합니다. collector와 PO issuer는 이번에 다시 배포하지 않습니다.
