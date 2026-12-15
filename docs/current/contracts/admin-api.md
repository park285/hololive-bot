# Contract: admin.api

## Summary

hololive-api admin plane의 `/api/holo/*` 관리 HTTP API 요청·응답 schema는 생산자인 hololive-api가 소유합니다.
정본은 [admin-api.openapi.json](admin-api.openapi.json)(OpenAPI 3.1)이고, 이 파일에는 생산자 시험이 실제 handler
요청·응답으로 검증한 operation만 둡니다. 현재 범위는 방·ACL 관리(`GET/POST/DELETE /api/holo/rooms`,
`GET /api/holo/rooms/joined`, `POST /api/holo/rooms/acl`, `GET /api/holo/rooms/delivery-pauses`, `DELETE /api/holo/rooms/delivery-pauses/{roomId}`)와 주간 일정 포스터 검토(`/api/holo/schedule-posters*` 18개)입니다. iris-console은 이 범위의 schema를 고정한
hololive-bot revision에서 가져와 gateway 검증용 생성 사본을 만들고, 자기 공개 경로(`/admin/api/holo/*`)와
gateway 고유 header·오류 envelope를 소유합니다. 범위 밖 `/api/holo/*` operation의 schema는 생산자 시험이 붙기 전까지
iris-console `contracts/hololive/openapi.json`이 소유합니다.

- 인증: 모든 operation은 `X-API-Key` header를 요구합니다(없으면 401, 틀리면 403).
- 응답 형식: 저장한 포스터 그림(`GET /api/holo/schedule-posters/{id}/image`)만 그림 바이트(`image/jpeg`·`image/png`·`image/webp`)이고
  나머지 성공 응답과 모든 오류 응답은 JSON입니다.
- 오류: 성공이 아닌 응답은 `{"error": "<message>"}`이고, 호출자가 분기해야 하는 거절은 안정 `code`를 함께 둡니다
  (예: 방 변경의 `409 acl_mode_changed`). 생산자 오류 문구는 계약이 아닙니다.
- 기존 `rooms`·`alarms`·`members` 목록은 전체를 반환합니다. 알람 목록은 워커에서 API로 전달되는 본문이 4 MiB를 넘으면 실패합니다.
  큰 목록은 `GET /api/holo/alarms/page`로 읽습니다. `limit`은 1~200이며 기본값은 100입니다.
  응답은 `status`, `alarms`, `next`를 담습니다. `next`가 객체이면 그 안의 `roomId`와 `channelId`를 각각
  `afterRoomId`, `afterChannelId`로 URL 인코딩해 함께 전달합니다. 마지막 응답은 `next: null`입니다.
  키는 방·채널 조합이며 조회 도중 앞쪽에 추가된 키는 다음 순회에 반영됩니다.
- `GET /api/holo/alarms/room?roomId=…`의 `subscriptions`는 채널 구독과 진행자 구독을 구분합니다. 각 항목에는
  `channelId`, `memberName`, `alarmTypes`가 있고 진행자 구독에만 `hostId`가 있습니다. 해지할 때는 대상에 따라
  채널 전체 구독은 `DELETE /api/holo/alarms`에 `roomId`, `channelId`를, 진행자 구독은 `DELETE /api/holo/alarms/host`에
  세 번째 필드 `hostId`까지 JSON으로 보냅니다. 두 경로 모두 추가 필드와 쿼리를 거부합니다. 이미 없으면 `removed: false`입니다.
  진행자 경로가 404여도 채널 해지로 재시도하면 안 됩니다. 다른 구독을 해지할 수 있습니다.
  신규 경로는 [알람 계약](alarm.md)에 따라 워커, API, 콘솔 순으로 적용합니다. 되돌릴 때는 콘솔의 신규 경로 사용부터 중지합니다.
- 방 변경(`POST/DELETE /api/holo/rooms`)은 필수 `mode`를 받고, 이미 원하는 상태면 `200 changed:false`입니다.
  상세 의미는 [settings 계약](settings.md)을 따릅니다.
- 일정 포스터 operation은 목록·요약·상세 읽기, 저장한 그림 읽기(`GET /{id}/image`), 수집 예약(`POST /collect`), 관리자 그림 업로드(`POST /uploads`), 확정·주 범위 수정·거절
  (`POST /{id}/confirm|week|reject`), 일정표 행만 다시 뽑기(`POST /{id}/rows`), 일정표 칸 읽기(`GET /{id}/rows`), 글·변경 목록
  (`GET /{id}/changes`), 글 단위 변경 철회와 되살리기(`POST /{id}/changes/revoke|restore`), 칸의 한국어 고치기
  (`POST /{id}/rows/polish`, 글이 더한 칸은 `POST /{id}/changes/polish`), 번역 메모 읽기와 저장(`GET|POST /memo`)입니다. 성공 응답은 모두
  200이고 경로 변수는 포스터 `{id}` 하나뿐이라 철회하거나 되살릴 글 ID와 고칠 칸은 본문에 둡니다. 칸을 고치는 요청은 읽은
  일정표 응답의 `updatedAt`을 `expectedUpdatedAt`으로 돌려보내고, 그 뒤에 일정이 바뀌었으면 409 `revision_conflict`입니다.
  번역 메모는 한 건이며 저장한 뒤의 번역 지시문에 참고 절로 붙습니다. 포스터 응답의
  `rowsStatus`·`rowsError`·`rowsExtractedAt`·`rowsCount`는 확정본에서만 뜻이 있습니다. 행 재추출은 revision을 올리지
  않습니다. 저장한 그림은 수집·자동 검토·행 추출 때 원본을 받은 그대로(관리자 업로드는 올린 그대로)이고, 한 번 저장하면 바뀌지 않으며 revision도 올리지
  않습니다. 그림을 저장하지 않은 포스터(거절·만료본, 저장 전에 확정한 포스터)와 없는 포스터는 모두 404입니다. 일정표 칸 읽기는 행 묶음에 반영 변경을 적용한 `!스케쥴` 카드와 같은 칸과, 오늘(JST) `!스케쥴`이 이 포스터를
  보여 주는지(`publishedToday`)와 대신 게시 중인 확정본(`todayPosterId`)을 돌려줍니다. 오늘을 덮는 게시 대상이 없으면 게시
  시작일이 7일 안에 오는 다가오는 주 확정본이 게시 대상입니다. 글·변경 목록, 철회, 되살리기는 같은 글 범위(같은 멤버, 포스터 게시 뒤, 주 첫날 00:00 JST부터 주 마지막 날
  다음 날 00:00 JST 전까지)를 다루고, 범위 밖 글의 철회·되살리기는 404입니다. 목록은 조치할 수 있는 상태의 글 최근
  200건과 나머지 상태의 글 최근 50건이라 최대 250건입니다. 관리자 그림 업로드는 원본 주소가 없는 포스터를 검토 대기로
  만들고 `{"id","created"}`를 돌려줍니다. 같은 멤버의 같은 그림은 같은 id라 `created:false`이며, 형식이 아닌 그림은 409
  `unsupported_image`, 멤버 목록에 없는 채널은 409 `unknown_member`입니다. 업로드한 포스터의 `imageUrl`은 빈 문자열이고
  `postUrl`은 올릴 때 적은 출처 글(2048자 이하, 앞뒤 공백과 제어 문자 없음)이라 주소가 아닐 수 있으며, 이 두 필드의 응답 pattern이 넓어졌습니다. 이 revision은 gateway와 Android 앱을 먼저 배포한 뒤
  hololive-api를 배포합니다. 옛 gateway는 업로드한 포스터가 든 목록을 502로 거절합니다. 철회와 되살리기는 확정본 포스터에만 되고(아니면 409
  `invalid_state`), 되살린 글은 다음 변경 감지 주기에 다시 대응합니다. 상태 조건과 409 `code`는 [admin-api.openapi.json](admin-api.openapi.json)의 schema 설명을 따릅니다.
- 글 목록의 `postUrl`은 X 글이면 `https://x.com/i/status/<글 ID>`, 공식 일정 출연 글이면 출연하는 방송의
  `https://www.youtube.com/watch?v=<영상 ID>`입니다. 영상 주소를 받는 gateway와 Android 앱을 먼저 배포한 뒤 이 revision의
  hololive-api를 배포합니다. 옛 gateway는 공식 일정 출연 글이 든 글 목록을 502로 거절합니다.
- 포스터 목록(`GET /api/holo/schedule-posters`)은 `status` 하나만 주면 그 상태의 포스터를 만든 시각 내림차순으로 50건까지 돌려줍니다.
  `status=confirmed`에 `weekStart`(JST 날짜)를 더하면 주 범위가 그 날짜부터 7일과 겹치는 확정본을 주 시작일, 채널 ID, id 순으로
  100건까지 돌려줍니다. 다른 상태와 함께 오거나 날짜가 아니거나 다른 query가 있으면 400입니다. `weekStart`를 보내는 gateway와
  Android 앱은 이 revision의 hololive-api를 배포한 뒤 배포합니다. 옛 hololive-api는 `weekStart`가 든 요청을 400으로 거절합니다.

## Contract ID

- `admin.api`

## Provider

- Service: `hololive-api` admin plane (`hololive/hololive-api/src/admin`)

## Consumers

- `iris-console` Rust gateway(`gateway/src/hololive.rs`, `gateway/src/server/hololive.rs`)와 Android 앱

## Producer verification

- `hololive/hololive-api/src/admin/api/tests/contract.rs`·`contract_changes.rs`·`contract_rows.rs`(`cargo test -p hololive-api --lib -- admin::api::tests::contract`)가 `harness.rs`의 `router`, 곧 process 조립과 같은 `Mount`의 router로 실제
  handler를 호출하고 `openapi.rs`가 응답과 요청을 이 파일의 schema로 검사합니다. 응답 본문은 그 status의 응답 schema를 지켜야 하고(그림 응답은 Content-Type이 계약의 그림 형식 가운데 하나여야 하고), 요청 본문은 생산자가 받아들였으면
  requestBody schema를 지키고 400으로 거절했으면 schema도 거절해야 합니다.
- operation을 이 파일에 추가할 때는 같은 커밋에서 생산자 원본 응답(정규화 전)으로 이 시험을 넓힙니다.

## Generated copy (iris-console)

console은 고정한 hololive-bot revision의 `docs/current/contracts/admin-api.openapi.json`을 위 범위 operation의
입력으로 gateway 시험 `contracts::tests::generated_contracts_follow_openapi_and_producer`를 `IRIS_CONSOLE_CONTRACTS_UPDATE=1`과 `IRIS_CONSOLE_CONTRACTS_PRODUCER_REPO=<hololive-bot checkout>`으로 실행해 `contracts/hololive/generated/` 생성물을 만듭니다. 생산자 경로 `/api/holo/X`는 console 공개 경로
`/admin/api/holo/X`에 대응합니다. 생산자 schema를 바꾸는 변경은 이 파일과 생산자 시험을 같은 커밋에서 고치고,
console은 다음 생성에서 그 revision을 고정합니다.
응답 schema에 `required` 필드를 더한 revision은 hololive-api를 먼저 배포한 뒤 gateway와 Android 앱을 함께 배포합니다.
새 필드를 요구하는 gateway는 옛 hololive-api 응답을 502로 거절합니다.
반대로 응답 schema에서 `required` 필드를 뺀 revision은 gateway와 Android 앱을 먼저 배포한 뒤 hololive-api를 배포합니다.
옛 gateway는 그 필드가 빠진 새 hololive-api 응답을 502로 거절하고, 새 gateway는 옛 응답의 남는 필드를 지우고 통과시킵니다.

## 요청 실행

어드민 요청은 본문을 다 읽은 뒤 클라이언트 연결과 분리된 작업으로 끝까지 실행합니다. 응답을 기다리던 클라이언트가 연결을 끊어도 시작된 변경은 커밋, 캐시 무효화, 워커 반영까지 마칩니다. 연결을 끊은 클라이언트는 결과를 받지 못하므로 다시 조회해 상태를 확인합니다.

## 멤버 변경

`POST /api/holo/members`의 `aliases.ko`·`aliases.ja`는 `POST /api/holo/members/{id}/aliases`와 같은 규칙으로 저장합니다. 연속 공백을 하나로 줄이고 앞뒤 공백을 지우며, 같은 언어의 중복은 한 번만 남깁니다. 정리한 별칭이 비었거나 100자를 넘으면 400입니다. 그래서 생성 때 넣은 별칭도 같은 문자열로 삭제할 수 있습니다.

졸업·이름·채널·별칭 변경(`/api/holo/members/{id}/…`)은 멤버가 없으면(저장 범위를 넘는 id 포함) 404 `{"error":"member not found"}`입니다.

## 멤버별 일정 카드 양식

`GET /api/holo/members/{id}/schedule-card-template`는 `{"template":"classic"}` 또는 `{"template":"orbit"}`를 반환합니다. 같은 경로의 `PATCH`는 `expectedTemplate`과 `template`을 필수로 받아 현재값과 일치할 때만 저장합니다. 값이 잘못됐으면 400, 멤버가 없으면 404, 읽은 뒤 다른 관리자가 바꿨으면 409입니다. 카드 응답은 매번 해당 멤버의 저장값을 읽으며 조회 명령으로 수정할 수 없습니다.
