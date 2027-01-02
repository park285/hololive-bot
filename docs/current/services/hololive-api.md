# Service: hololive-api

주제별 규칙은 아래 문서에 나누어 둡니다. 필요한 문서만 읽으면 됩니다.

| 주제 | 문서 |
|---|---|
| 주간 일정 포스터의 수집·검토·행 추출·`!스케쥴` 카드 | [schedule-poster.md](schedule-poster.md) |
| 일정 변경 감지, 합방 연동, 일정 알림 | [schedule-poster-changes.md](schedule-poster-changes.md) |
| 달력과 일정표 이미지의 렌더링과 캐시 | [image-rendering.md](image-rendering.md) |
| 유튜브 영상·쇼츠·라이브 관측의 저장과 보존 | [youtube-observation.md](youtube-observation.md) |
| 미분류 방송의 유형 판정 | [broadcast-type.md](broadcast-type.md) |

## Runtime identity

| Field | Value |
|---|---|
| Module | `hololive-api` |
| Binary | `hololive-api` |
| Quadlet unit | `hololive-api.service` (container `hololive-api`) |
| Port | `30001` (bot) / `30006` (admin) |
| Health endpoint | `https://127.0.0.1:30001/health` through container `./bin/healthcheck` |
| Ready endpoint | `https://127.0.0.1:30001/internal/ready` through container `./bin/healthcheck --api-key-env API_SECRET_KEY` (bot plane PostgreSQL·Valkey) |

## Role

bot/admin plane과 YouTube Community consume plane을 한 프로세스에서 호스팅하는 통합 runtime입니다.

- Bot plane: Kakao/Iris webhook ingress, 카카오톡 공식 봇 gateway ingress(선택)와 사용자 명령 routing, reply orchestration.
- Admin plane: dashboard-facing admin HTTP control plane, worker alarm HTTP client.

`!이벤트등급 <점수> [jp|us|global]`은 JP가 기본입니다.
예: `!이벤트등급 1,234,567`, `!이벤트등급 500000 미국`.
점수는 양의 int64이며 쉼표는 세 자리마다만 허용합니다.
봇은 원래 방·사용자와 정규화한 서버·점수를 기존 인증을 거쳐 worker에 전달합니다.
활성 챕터가 없으면 등록하지 않습니다.
등록·점수 갱신과 결과 공개 조건은 [alarm-worker](alarm-worker.md#이벤트-등급-알림)를 참고하십시오.

## Owns

- Kakao/Iris webhook ingress, 카카오톡 공식 봇 gateway ingress와 callback 응답, user-facing command routing and reply orchestration (bot plane)
- Dashboard-facing admin HTTP API and the worker alarm client (admin plane)
- Bot-side alarm client
- Process-owned single ACL `Service` (bot pool, bot-plane `KAKAO_*` seed) shared by bot ingress and admin ACL routes
- Observation claim/finalize, canonical persist, notification intent, live-end finalizer, and retention (YouTube plane)
- `members.photo` Holodex PhotoSync product path (admin plane). YouTube channel photos are the `channel_photo` reducer.
- Gemini Decisions API broadcast type decisions for ended broadcasts the rules leave unclassified (`youtube_broadcast_type_decisions`, bot plane)
- Schedule poster card notices (`schedule_poster_notices`, admin plane records them, bot plane sends them through the bot reply outbox; see "일정 알림")

## Provides

| Contract | Type | Path/Event/Queue | Consumers |
|---|---|---|---|
| Iris webhook boundary | external HTTP/H3 | webhook/reply/send | Iris / Redroid |
| 카카오톡 공식 봇 이미지 | external HTTPS static image | short-link listener의 `GET`·`HEAD` `/i/<sha256>.<ext>` ([계약](../contracts/kakao-official-images.md)) | 카카오톡 공식 봇 이미지 스크래퍼 |
| Admin HTTP API | HTTP JSON(저장한 일정 포스터 그림만 그림 바이트) | `/api/holo/*` (Console 계약 `iris-console/contracts/hololive/openapi.json`에 있는 operation만) | `iris-console` |
| settings.update | HTTP JSON + `settings.json` | `POST /api/holo/settings` | `iris-console`, `alarm-worker` |

## Consumes

| Dependency | Purpose | Failure impact |
|---|---|---|
| PostgreSQL | command/domain/admin data, subscriptions | command/admin failures |
| Bot durable SQLite (`BOT_DURABLE_STORE_PATH`) | bot webhook inbox, command 기록, reply outbox, Iris webhook nonce | webhook admission·nonce 판정 실패 시 webhook 503, reply 발송 정지 |
| Valkey | cache, rate limit, outbox wakeup, member epoch Pub/Sub, coordination(job lock) | degraded command, admin, and cache behavior |
| Iris | KakaoTalk ingress/reply automation | webhook/reply delivery failure |
| 카카오톡 공식 봇 API (`KAKAO_BOT_TOKEN`, 선택) | gateway WebSocket 수신, callback 응답 | 공식 봇 방의 명령 수신·응답만 멈춥니다. Iris 경로는 영향이 없습니다 |
| Alarm API | alarm CRUD/query, LIVE 구독 방 목록(`GET /internal/alarm/channel/:id/live-rooms`) | alarm commands and admin operations fail; 일정 알림은 대기로 남음 |

API 설정은 `hololive/hololive-api/src/config`가 소유합니다. process 공유 자원(Valkey client, PostgreSQL pool 3개(`bot`·`admin`·`youtube_plane`),
ACL `Service`, 멤버 `Directory`, Holodex·공식 일정 Service)의 조립과 정리는 `hololive/hololive-api/src/app/infra.rs`의 `Infrastructure::open`·`Infrastructure::close`가 소유합니다.
Admin 조립·수명은 `crates/admin/src/runtime.rs`, router와 Stream handler는
`crates/admin/src/api/router.rs`·`crates/admin/src/api/streams.rs`에 있습니다. plane 사이 의존(admin→bot Iris 방 목록,
admin·bot ACL)은 `hololive/hololive-api/src/app/planes.rs`가 같은 프로세스 인스턴스를 주입하며 loopback HTTP를 쓰지 않습니다.
Observation consume·canonical/retention과 private reducer는 `crates/youtube/src/`가 소유합니다.
Bot·admin은 필수 `ALARM_INTERNAL_URL`의 worker provider를 사용하며 in-process alarm service를 생성하지 않습니다.

Rust 구현(`hololive/hololive-api/src/`)은 동일한 3-Plane 계약을 따릅니다.
설정 적재와 사전 검사는 `src/config`·`src/cmd.rs`, 3개 PG 풀(`bot`·`admin`·`youtube_plane`)과 공유 `Valkey`·`Acl`·`holodex::Provider`·`workercontract::Registry` 조립은 `src/app`(`infra.rs`, `workers.rs`, `planes.rs`), Admin API 라우터·PhotoSync는 `crates/admin` 크레이트, 일정 포스터 수집·행 추출·변경 감지는 `crates/schedule-poster` 크레이트, Bot durable 런타임·웹훅·short-link·Prometheus 메트릭은 `src/bot/runtime`, Bot durable 저장소는 `crates/bot-durability` 크레이트, 명령 handler·답장 문구·이미지 렌더링은 `crates/bot-commands` 크레이트, YouTube 관측 소비·보존은 `crates/youtube` 크레이트, 일정 포스터 저장소·알림은 `crates/api-shared/src/scheduleposter.rs`가 소유합니다.

### Iris webhook 재전송 판정

서명이 유효하면 bot plane은 로컬 SQLite 저장소의 `bot_webhook_nonces`에 식별자를 선점한 뒤에만 본문을 전달합니다.
기본 키는 SDK가 만든 식별자(메서드·대상·timestamp·nonce)의 SHA-256입니다.
원문이나 메시지 본문은 저장하지 않습니다.
단일 writer 트랜잭션 안에서 읽은 시각으로 10분 안에는 중복을 401로 거부하며 재전송이 만료를 연장하지 않습니다.
이 10분은 SDK가 서명 허용 오차(±5분)의 두 배로 넘기는 값이며, 저장소는 받은 TTL을 그대로 적용합니다.
동시 요청도 하나만 통과합니다.
만료된 동일 키는 다시 선점할 수 있고, 각 판정은 만료 행을 최대 64개씩 정리합니다.
유휴 중 정리가 밀려도 인증 시한은 변하지 않습니다.

저장 실패·timeout이면 SDK가 503을 반환하며 다른 저장소로 대체하지 않습니다. 이 원장은 서명 재사용만 막습니다. 새 서명으로 재전송한 같은 메시지는 같은 저장소의 inbox가 메시지 ID로 판정합니다.

### 카카오톡 공식 봇 ingress

`KAKAO_BOT_TOKEN`이 비어 있지 않으면 bot plane이 공식 봇 gateway에 접속합니다(`src/bot/official`).
비어 있으면 공식 봇 경로를 만들지 않습니다.
값이 봇 토큰 형식이 아니면 시작하지 않습니다.
웹훅을 등록한 봇은 gateway를 쓸 수 없으므로 이 경로는 웹훅 미등록 봇을 전제로 합니다.
연결이 끊기면 1초부터 30초까지 지수 백오프로 다시 접속합니다.

- **수신**: 봇을 멘션한 `MESSAGE_CREATE`만 받습니다. 멘션을 뺀 본문을 접두사 없이 명령으로 해석하고 `!라이브`처럼 접두사를 붙여도 받습니다. 본문이 비면 도움말입니다.
- **방·사용자**: 방은 `kakao:<botGroupKey>`, 사용자는 `kakao:<botUserKey>`입니다.
  Iris `chat_id`와 연결할 수 없어 Iris 방의 알림 구독은 넘어오지 않으며, 공식 봇 방에서 새로 등록합니다.
  ACL을 적용하지 않으며 봇을 초대한 방에서만 동작합니다.
  명령 횟수 제한은 Iris 방과 같습니다.
  멘션 메시지가 들어오면 그 방의 알림 일시정지(`kakao_room_delivery_pauses`)를 풉니다.
- **내구성**: 메시지는 `message:kakao:<id>`로 같은 SQLite `bot_webhook_inbox`에 commit한 뒤 처리합니다. 같은 ID는 한 번만 받습니다.
- **응답**: 한 명령의 응답을 `bot_reply_outbox` 행 하나(ordinal 0)에 SkillResponse로 담아 callback 한 번으로 보냅니다.
  말풍선은 최대 3개이고 텍스트는 1,000자씩 나눕니다.
  Iris에서 전체보기로 접는 응답(`BOT_SEE_MORE_FOLD`)은 첫 말풍선을 머리 줄 뒤에 zero-width space를 채워 500자로 만들고 그 뒤에 본문을 이어 붙입니다.
  `simpleText`는 500자를 넘는 부분을 `전체 보기` 뒤로 숨기므로 머리 줄만 보입니다.
  이 말풍선의 본문은 499자까지이고 나머지는 다음 말풍선으로 갑니다.
  넘치면 앞의 3개만 보내고 마지막 텍스트 끝에 `(이하 생략)`을 붙입니다.
  스테이징 전에 방 유형(`isChannelChatroom`)별 SDK 검증을 거칩니다.
  행에는 5분짜리 callback token이 들어 있고 종결(`handoff_completed`, `dead`) 때 payload를 비웁니다.
- **라이브**: 방송 중 결과가 있으면 `listCard` 한 장(최대 5개)으로 답합니다.
  시작한 지 72시간(`livequery::ALWAYS_ON_AFTER`)이 넘은 상시 방송은 Iris·공식 봇 응답과 `/live` 페이지 모두에서 뺍니다.
  헤더는 `방송 중 N명`(전체 채널 수, 조회가 표시 한도에서 잘렸으면 `N+`)이고, 항목 제목은 채널 이름만, 설명은 `경과 · 콜라보 멤버 · 방송 제목`(제목의 `【…】` 구간 제거), 오른쪽은 YouTube `mqdefault` 썸네일이며 누르면 방송 링크로 갑니다.
  5개를 넘으면 앞의 5개만 보이고 카드에 `KAKAO_BOT_IMAGE_BASE_URL/live`로 가는 `더보기` 버튼을 붙입니다.
  결과가 없으면 Iris와 같은 텍스트로 답합니다.
  마크다운·리치텍스트는 공식 API에 없어 텍스트는 항상 plain입니다.
- **예정·일정**: `예정`(24시간, 멤버·그룹 지정 포함)과 멤버 한 명의 `일정`도 결과가 있으면 같은 `listCard` 한 장(최대 5개)으로 답하고, 헤더에는 전체 개수를 씁니다.
  5개를 넘으면 `더보기` 버튼이 `예정`은 `/upcoming`(멤버·그룹 지정이면 `?ch=<채널>`을 채널마다 붙임, 최대 16개), `일정`은 `/schedule?ch=<채널>&days=<일수>`로 갑니다.
  `예정`은 헤더 `예정 방송 N개 · 24시간 이내`, 항목 제목 채널 이름, 설명 `시작 시각 · 콜라보 · 방송 제목`이고, `일정`은 헤더 `<멤버> 일정 N개`, 항목 제목 시작 시각(방송 중이면 `방송 중`), 설명 `콜라보 · 방송 제목`입니다.
  그룹 `일정`과 결과가 없는 경우는 텍스트입니다.
- **더보기 페이지**: 이미지 공개가 켜져 있으면 short-link listener가 `GET`·`HEAD`로 네 페이지를 반응형 서버 렌더링 HTML(라이트·다크)로 답합니다.
  `/live`는 방송 중 전체 목록(최대 100개), `/upcoming`은 24시간 안의 예정 방송(`ch`를 주면 그 채널만), `/schedule`은 roster에 있는 채널 하나의 `days`일(1–30, 없으면 7) 일정, `/streams?v=<영상>&…`는 공식 봇 방 묶음 알림 카드의 `더보기`가 가리키는 영상들(방송 중이거나 24시간 안 예정인 것만, 링크 순서대로)입니다.
  카드는 이름·`LIVE`/`예정` 배지·경과 시간 또는 시작 시각·남은 시간·제목·콜라보·썸네일·링크를 보여 줍니다.
  `ch`는 영숫자·`_`·`-` 64자 이하만 받고 형식이 틀리거나 16개를 넘거나 `/schedule`에 하나가 아니거나 roster에 없으면 `404`입니다.
  `v`는 11자 YouTube 영상 ID를 1–10개만 받고 그 밖은 `404`입니다.
  스크립트 없이 `Content-Security-Policy`로 이미지를 `i.ytimg.com`에만 허용하고 `Cache-Control: public, max-age=30`, `noindex`입니다.
  조회 실패는 `503`(`no-store`)입니다.
- **이미지**: `KAKAO_BOT_IMAGE_BASE_URL`을 설정하면 응답 이미지(도움말 앨범, 달력, 방송 썸네일, 일정 포스터)를 내용 해시 URL로 공개하고 그룹채팅은 `simpleImage`, 채널채팅의 여러 장은 `basicCard` carousel로 보냅니다.
  비어 있으면 도움말·달력은 텍스트로 답하고 이미지 대체 지표를 올리지 않습니다.
  저장·보관·route는 [kakao.official.images](../contracts/kakao-official-images.md)가 정합니다.
- **발송 결과**: 공식 API에는 status poll이 없어 callback·push 결과로 바로 종결합니다.
  전부 성공은 `handoff_completed`, 보내지 않았음이 확실한 실패는 `outbox_max_attempts`까지 `retryable_pre_dispatch`, 부분 성공·거절·token 만료는 `dead`, 결과 불명·dispatch 시한 초과·발송 중 종료·`submitting` 임차 만료·payload 또는 token 손상은 `manual_review`입니다.
  결과가 불명확하면 본문을 보존하고 자동 재발송을 막습니다.
  운영자가 재발송을 허가한 뒤 다시 임차가 만료되어도 새 판단을 기다립니다.
- **알림**: 알람 명령과 `!이벤트등급`은 Iris 방과 같이 동작하고, 방송 알림·기념일·X Spaces·이벤트 등급 알림은 alarm-worker가 공식 봇 API로 보냅니다([alarm-worker](alarm-worker.md#카카오톡-공식-봇-방)).
  일정 포스터 알림은 bot outbox에 push 응답(`PushReply`, callback 없음)으로 쌓아 `send_message`로 보내며, 머리 줄·포스터 이미지·텍스트 대체가 Iris와 같은 순서의 말풍선이 됩니다.
- **미지원**: 이미지 공개가 꺼져 있을 때의 방송 썸네일은 "이 기능은 공식 카카오톡 봇에서 아직 지원하지 않습니다."로 안내합니다.

## Must not own

- Alarm checker/scheduler loops owned by `alarm-worker`
- Claim and consumption of the PostgreSQL proactive delivery outboxes (`alarm_dispatch_deliveries`, `youtube_notification_outbox`) owned by `alarm-worker`
- Proactive Iris/Kakao notification egress owned by `alarm-worker`, except the schedule poster card notices in "일정 알림"

## 관리자 멤버 쓰기

- 멤버 생성은 `CreateMemberRequest`로 저장 가능한 선택 입력을 유지하면서 이름·채널 식별자의 앞뒤 공백을 정리합니다.
  이름은 필수이며 slug의 100자 한도와 각 저장 열의 문자 수 한도를 검증합니다.
  Unicode 문자 수 기준이며 선택 필드를 필수로 바꾸지 않습니다.
- `MemberAdminService`가 생성·졸업·이름·채널·별명 추가/삭제의 정본 저장 → 활동 기록 → 캐시 동기화를 소유합니다. 도메인 HTTP 핸들러는 필요한 의존성만 보유하며, 멤버 핸들러는 ACL·Iris 없이 구성됩니다.
- 생성은 HTTP 201, 나머지 변경은 HTTP 200과 기존 `status`·`message`를 유지합니다.
  응답의 `persisted`, `cacheSynced`, `memberId`, `replayed`가 저장·전파·동일 요청 복구를 구분합니다.
  저장 후 캐시 오류는 저장 실패 500으로 바꾸지 않고 `persisted=true`, `cacheSynced=false`와 경고 문구를 반환합니다.
- 생성 재요청은 slug 유일성 충돌 뒤 **모든 저장 입력과 현재 정본이 같은 경우만** 기존 ID로 캐시 동기화를 수행합니다.
  새 행과 생성 활동 기록을 중복 추가하지 않습니다.
  한 필드라도 다르면 HTTP 409 `Member already exists with different values`이며 기존 행을 덮어쓰지 않습니다.
  자동 재시도·새 원천 fallback·마이그레이션은 없습니다.
- 동시 변경이 다른 요청의 snapshot warmup을 무효화한 경우에도 `cacheSynced=false`를 보존합니다. 오류를 성공으로 숨기거나 반복 갱신하지 않습니다. 요청 유실 뒤에도 동일 생성 요청으로 현재 정본 일치를 확인할 수 있습니다.
- Iris Console의 실제 응답 projection은 기존 201/200·`status`·`message`로 위 응답을 수락합니다. 추가 필드는 현재 projection에서 제거되므로 Console 화면이 캐시 동기화 상태를 표시한다는 보장은 없습니다.
- 활동 기록은 기존 logger sink를 사용합니다. 캐시 실패 때문에 이미 저장된 변경의 기록을 건너뛰지는 않지만, DB commit과 로그 저장 사이의 프로세스 종료까지 원자적으로 보장하는 감사 outbox는 아닙니다.

## 관리자 알람 구독 조회와 해지

| 경로 | 동작 |
|---|---|
| `GET /api/holo/alarms` | 기존 `status`와 `alarms`를 그대로 돌려줍니다. 방과 채널이 같으면 진행자 구독이 여러 개여도 한 행입니다. |
| `GET /api/holo/alarms/page` | 같은 순서와 항목을 페이지로 읽습니다. `limit`의 기본값은 100이고 1~200을 허용합니다. 첫 요청에는 커서를 생략합니다. 다음 요청은 응답 `next`의 `roomId`와 `channelId`를 각각 `afterRoomId`, `afterChannelId`로 URL 인코딩해 보냅니다. `next`가 `null`이면 마지막입니다. 페이지 사이의 구독 변경은 다음 조회에 반영됩니다. |
| `GET /api/holo/alarms/room?roomId=...` | 한 방의 `subscriptions`를 읽습니다. 각 항목은 `channelId`, `memberName`, `alarmTypes`를 포함하고 진행자 구독에는 `hostId`가 있습니다. |
| `DELETE /api/holo/alarms` | JSON에 `roomId`와 `channelId`만 보냅니다. 채널 전체 구독만 해지합니다. 진행자별 구독은 유지합니다. |
| `DELETE /api/holo/alarms/host` | JSON에 `roomId`, `channelId`, 방 상세에서 얻은 `hostId`를 보냅니다. 지정한 진행자 구독만 해지합니다. `hostId`가 없거나 채널과 맞지 않으면 400입니다. |

두 해지 경로 모두 등록된 구독이 없으면 `removed: false`를 반환합니다.
쿼리 매개변수와 알 수 없는 본문 필드는 거부합니다.
진행자 해지 요청에 404가 돌아오면 API 버전을 확인합니다.
이전 API는 알 수 없는 필드를 무시하므로 채널 해지 경로로 재시도하면 채널 전체 구독이 해지될 수 있습니다.

전체 목록은 워커 응답 크기 상한(4 MiB)을 적용받습니다. 큰 목록은 페이지 경로로 조회합니다. 새 페이지 경로는 워커의 `POST /internal/alarm/keys/page`가 필요합니다.

## Admin 사용자 인증

- admin plane은 사용자 계정·세션을 소유하지 않습니다. Iris Console이 자기 세션으로 사용자를 인증하고 admin plane에는 `/api/holo/*`를 API key로만 호출합니다.
- `/api/auth/*`와 `/oauth/callback`은 없으며 다른 미등록 경로와 같이 NoRoute 응답을 받습니다. API key가 없으면 401, 틀리면 403, 맞으면 404입니다.
- 다시 사용자 인증을 두려면 Iris Console 경계와 겹치지 않는 근거와 공개 API 계약 변경 승인이 먼저 필요합니다.

## Live query behavior

- `!라이브`는 기존 bot DB pool의 단일 snapshot으로 확정 방송과 채널 확인 최신값을 읽으며 원천을 호출하지 않습니다.
  무인자는 우이를 포함한 활성 등록 Hololive 채널, 멤버 지정은 해석된 채널, 그룹 지정은 그 그룹의 활성 멤버 채널을 한 번에 직접 조회합니다.
  freshness는 `min(5분, 2×poll interval+30초)`, 기본 270초이며 DB 조회 예산은 1초입니다.
- 공개·멤버 한정·최초공개의 fresh positive는 `/live`가 예정 영상이나 채널 페이지를 고르더라도 표시합니다.
  방송 탭·Holodex 누락·absence slot은 채널 coverage가 아닙니다.
  모든 채널의 신선한 음성 확인과 해소된 현재 후보가 갖춰진 빈 결과만 '현재 방송 중인 멤버가 없습니다.'로 안내합니다.
  그 밖의 빈 결과는 '현재 방송 상태를 확인할 수 없습니다.'입니다.
  멤버 지정 빈 결과의 `CMD_MEMBER_NOT_LIVE`와 100개 표시 한도는 유지합니다.
- 세션·head 없는 EXPLICIT_END와 session=ENDED는 완전성을 막지 않고 `live query incomplete`의 `nonblocking_diagnostics`로 남깁니다.
  LIVE/head 없음은 계속 차단합니다.
  신선한 공개 불가 사실과 익명 수집에서 비공개·삭제 영상이 남기는 신선한 `identity_missing` UNKNOWN은 정상 head가 있는 stale LIVE 후보만 제외하며, 만료나 그 밖의 UNKNOWN 사유는 다시 차단합니다.
  pending을 삭제하거나 표시 전용 종료 상태를 만들지 않습니다.
  사용자 응답에는 조회 사유·기준 시각·범위 설명을 붙이지 않습니다.
- YouTube plane은 `channel_live_check`를 최신값에만 저장하고 reducer로 보내지 않습니다.
  `video_live_check`의 identity가 맞고 유효한 upstream 종료 시각이 있을 때만 기존 명시적 종료 경로로 반영합니다.
  공개 불가·해석 불가 UNKNOWN만으로 수명 상태를 바꾸지 않되, 시작을 관측한 LIVE 세션의 `identity_missing`이 `YOUTUBE_PLANE_LIVE_UNRESOLVABLE_GRACE_SECONDS`(기본 600초) 이상 이어지고 같은 채널의 신선한 `/live` identity 확인 음성이 있으며 신선한 positive가 없으면 `UNRESOLVABLE_VIDEO`로 끝냅니다(ended_at은 첫 `identity_missing` 시각, 알림 없음).
  UPCOMING 세션과 다른 UNKNOWN 사유는 종료 대상이 아닙니다.
  다만 UPCOMING의 `identity_missing`·`identity_mismatch`는 추적만 하여 projection이 그 영상 확인 target의 재확인 주기를 추적 기간에 따라 2분→10분→30분→1시간으로 늦춥니다(10분·1시간·24시간 경계).
  추적 시작 이후의 positive가 오면 다음 projection에서 2분으로 돌아오고, collector는 이전 긴 주기의 남은 대기 없이 현재 주기의 다음 slot에서 재확인합니다.
  head가 없는 `metadata_only`·`legacy_unknown` UPCOMING은 추적하지 않습니다.
  `!예정`·`!일정`과 Stream HTTP API는 기존 Holodex 원천·조직·기간·5분 캐시를 유지합니다.
  응답 필드는 아래 Chzzk·Twitch 필드 제거 외에는 그대로이고, `org=all` 부분 실패의 응답은 아래처럼 바뀌었습니다.
- hololive-api process는 Holodex·공식 일정 Service를 하나만 만듭니다(`hololive/hololive-api/src/app/infra.rs`의 `Infrastructure::open`, bot plane의 `HOLODEX_*`·공식 일정 설정).
  bot(`!예정`·`!일정`)과 admin(`/streams/*`, PhotoSync)이 같은 인스턴스를 빌리므로 retry scheduler·cache-fill 조정이 process 하나로 묶이고, 종료는 모든 plane이 멈춘 뒤 process 조립이 한 번 합니다.
  같은 `HOLODEX_API_KEY`를 쓰는 hololive-api와 alarm-worker는 분산 rate limit(`HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED`, 기본 true)을 같은 loader(`crates/holodex/src/settings.rs`)로 읽습니다.
  두 프로세스의 `HOLODEX_DISTRIBUTED_RATELIMIT_*` 값이 같아야 요청 한도와 대기 상태를 함께 씁니다.
  분산 rate limit이 켜져 있으면 429 대기와 circuit open을 Valkey로 함께 지킵니다.
  429의 `Retry-After` 시각은 `<bucket base>:cooldown`(기본 `holodex:api:cooldown`)에 뒤로만 밀리게 기록하고, 요청 승인 전후에 읽어 로컬 cooldown에 합칩니다.
  로컬 breaker가 연속 실패로 열리는 순간에만 `<bucket base>:circuit_open`을 `SET NX PX 30000`으로 열며, 이미 열려 있으면 만료를 늘리지 않습니다.
  요청 진입과 각 재시도 전에 이 key를 읽어, 열려 있으면 HTTP 요청 없이 503으로 거절합니다.
  연속 실패 카운터는 process마다 따로 셉니다.
  공유 상태의 Valkey 오류는 로컬 상태로 진행하고(fail-open) `hololive_holodex_shared_state_failures_total{operation}`과 Warn 로그로 드러냅니다.
  호출자 취소·기한 만료로 끝난 읽기는 Valkey 오류로 세지 않습니다.
  같은 Valkey를 쓰는 분산 rate limit은 계속 fail-closed입니다.
  공유 key는 재시작 뒤에도 남으므로 비정상적으로 긴 `Retry-After`가 기록되면 그 시각까지 두 process가 기다립니다.
  admin plane 설정은 `HOLODEX_*`·공식 일정 env를 더 읽지 않습니다.
- Holodex live/upcoming 목록은 Service 인스턴스 안에서 같은 cache key의 미스를 조정합니다.
  owner가 조회·저장을 마치면 대기 caller가 캐시를 다시 읽습니다.
  caller의 취소/기한을 유지하고 결과 포인터나 오류를 공유하지 않습니다.
  cache write 실패·원천 실패·다른 process(collector·alarm-worker)의 요청까지 한 번으로 합친다는 보장은 없습니다.
- 원천 장애 때의 꼬리 지연(stack audit D10, T12 측정 기록, 동작 변경 없음): 실패는 캐시하지 않으므로 같은 key의 동시 miss는 한 명씩 원천을 다시 조회하고, k번째 caller는 앞선 k-1번의 실패 조회를 기다립니다.
  코드상으로는 한 번의 실패 조회가 Holodex client의 시도당 제한(기본 20초)과 재시도·backoff로 길어질 수 있고, 연속 3번 실패하면 circuit breaker가 열려(30초) 이후 대기 caller는 원천을 부르지 않고 바로 실패합니다.
  대기 시간의 상한은 각 caller의 ctx 기한입니다.
- `!라이브`는 YouTube만 조회합니다.
  Chzzk·Twitch client/설정/DI와 명령 내 플랫폼 병합은 제거했습니다.
  YouTube 조회 실패는 기존 조회 실패 응답으로 전달합니다.
  멤버 저장 데이터와 프로필의 정적 링크는 보존하며 제공자 지원을 뜻하지는 않습니다.
  Stream JSON의 Chzzk·Twitch 필드 10개(`chzzk_channel_id`, `chzzk_live_id`, `chzzk_live_url`, `is_integrated`, `is_chzzk_only`, `twitch_user_id`, `twitch_user_login`, `twitch_stream_id`, `twitch_live_url`, `is_twitch_only`)는 채우는 생산자가 없어 제거했습니다.
  Stream HTTP 응답과 alarm dispatch event payload에서 이 키가 빠집니다.
  알림 템플릿 함수 `trustedlink`도 YouTube 링크와 치지직 링크를 ` | `로 묶은 동시 송출 값을 두 줄 링크로 나누던 분기를 지웠습니다.
  그런 값을 만드는 생산자가 없으며, 들어오면 다른 신뢰하지 않는 값처럼 `mdsafe`로 보호해 일반 문자로 표시합니다.
  Twitch·치지직 단일 링크는 Holodex `/users/live` 응답의 `link`가 `Stream.GetYouTubeURL`을 거쳐 알림 URL이 될 수 있어 신뢰 출처로 남깁니다.
- 새로운 자동 재시도·DB 실패 시 원천 전환·부분 결과 fallback은 추가하지 않습니다. 예약 retry 의미는 cache-fill 개선에서 변경하지 않았습니다.
- `org=all`에서 일부 org만 실패하면 provider는 성공한 org의 stream과 `StreamsError::Partial`(`crates/holodex/src/provider/error.rs`)을 함께 돌려주고 캐시하지 않습니다(stack audit B1, T09).
  Stream HTTP API(`/api/holo/streams/live`, `/api/holo/streams/upcoming`)는 이 오류를 다른 원천 실패와 같이 500으로 응답하며 부분 목록을 내보내지 않습니다.
  부분 목록과 실패 org를 함께 돌려주는 응답 필드는 공개 계약 변경이라 별도 결정 전에는 추가하지 않습니다.
  소비자(iris-console admin-web의 streams 화면)는 한 org 장애 동안 `org=all` 조회 실패를 받습니다.

## 그룹 조회

- `!스케쥴`·`!라이브`·`!예정`·`!일정`·`!방송이력`·`!방송시간`은 멤버 이름 자리에 그룹 이름을 받습니다(예: `!스케쥴 아소비`).
  그룹은 멤버의 `units` 값입니다.
  `Matcher::find_group`(`crates/bot-commands/src/matcher.rs`)이 유닛 이름이나 `crates/bot-commands/src/matcher/group.rs`의 `ALIASES`에 둔 별칭(예: `아소비`·`리글로스`·`플로글로우`·`holox`·`3기생`·`게이머즈`)을 멤버 이름과 같은 정규화(대소문자·공백·`-`·`!` 등 무시)로 맞추고, 그 유닛의 졸업하지 않은 멤버를 ID 순으로 돌려줍니다.
  유닛 이름을 자기 이름이나 별칭으로 가진 유닛 공식 채널(테스트 표본 기준 `devis-regloss`·`devis-flowglow`·`holoan-room`)은 `units`가 비어 있어도 넣습니다.
  같은 채널은 한 번만 넣습니다.
- 그룹 해석이 멤버 해석보다 먼저입니다.
  그래서 아소비대(`asobi-mawaritai`, 별칭 `아소비`)나 DEV_IS 공식 채널(별칭 `리글로스`·`플로우글로우`·`플글`)의 이름을 이 명령들에 쓰면 그 채널 하나가 아니라 유닛 공식 채널과 소속 멤버 전체를 조회합니다.
  활성 멤버가 없는 그룹 이름은 기존 멤버 해석으로 넘어갑니다.
  `!알람`과 멤버 정보는 그룹을 받지 않습니다.
- 응답:
  - `!라이브`·`!방송이력`은 그룹 채널을 한 번의 DB 조회로 읽어 한 응답으로 보내며 표시 한도는 멤버 하나일 때와 같습니다.
    그룹의 `!방송이력` 쿼리는 채널별 정렬 인덱스 대신 전체 정렬 인덱스를 읽고 그룹 밖 채널의 행을 걸러 내므로 멤버 하나일 때보다 많은 행을 읽습니다.
    조회 예산 2초와 페이지 상한은 같습니다.
  - `!예정`은 예정 목록을 그룹 채널로 걸러 한 응답으로 보내고, 없으면 그룹 이름으로 없음 안내를 보냅니다.
  - `!방송시간`은 한 응답의 줄마다 멤버 이름을 붙이며 합계는 그룹 전체입니다. 조회 상한 50건은 그룹 전체에 한 번 적용됩니다.
  - `!일정`은 그룹 머리말(`📅 <그룹> 그룹 일정 · N개 · D일 이내`) 아래에 일정이 있는 멤버마다 소제목(`<멤버> · N개`)과 방송을 멤버 ID 순으로 싣고, 일정이 없는 멤버는 마지막 줄 `예정 없음:`에 모아 한 메시지로 보냅니다.
    이 형식은 `CMD_CHANNEL_SCHEDULE` 템플릿이 아니라 코드가 만듭니다.
    Iris 한 메시지 한도(16,000자)를 넘을 때만 멤버 단위로 메시지를 나누며, 머리말은 첫 메시지에만 있습니다.
    `!스케쥴`은 카드를 한 앨범으로 묶어 보냅니다([주간 일정 포스터](schedule-poster.md)).
    둘 다 아무도 없으면 없음 안내를 한 번 보내고, 보내기 전에 모든 멤버를 조회하므로 한 멤버라도 조회에 실패하면 아무것도 보내지 않고 오류 문구만 보냅니다.
- 별칭은 코드에 있으므로 별칭을 더하려면 `crates/bot-commands/src/matcher/group.rs`의 `ALIASES`를 고쳐 배포합니다.
  관리 API로 바꾼 `units` 값은 별칭 없이 원래 이름으로 조회됩니다.
  도움말(`CMD_HELP`)은 migration이 필요해 아직 그룹 사용법을 담지 않습니다.

## Source fallback retirement

- 영속 reply INSERT의 접수 결과 불명(`hololive/hololive-api/src/bot/orchestration/transport/outbox_sink.rs`의 `SendError::OutcomeUnknown("reply staging failed: …")`)과 Iris 전송 결과 불명은 같은 추가 응답 억제 규칙을 따릅니다.
  도움말·달력 이미지 실패의 대체 텍스트나 공통 오류 응답을 추가하지 않고 명령 결과 불명을 보존합니다.
- Reply 발송은 Iris `202` admission과 `requestId` 저장에서 끝나고 행은 lease 없는 `accepted`가 됩니다.
  handoff 확인은 bot plane의 reply handoff reconciler가 맡으며 `failed`는 같은 행의 `:r1`/`:r2` 재발급(세대 상한 2, 예산 소진 시 `dead`), `outcome_unknown`·`404`·지평 미확인은 자동 재발송 없는 `manual_review`로 정산합니다.
  `failed`에 `reason: room_not_joined`가 붙으면 예산과 관계없이 `dead`(`handoff_room_not_joined`)입니다. 알 수 없는 `reason`이 붙으면 재발급하지 않고 `manual_review`(`handoff_outcome_unknown`)로 정산합니다.
  `last_error` 어휘는 `handoff_failed`, `handoff_room_not_joined`, `handoff_outcome_unknown`, `handoff_status_missing`, `handoff_unconfirmed`이며, alarm-worker 발송 원장과 같은 값인 shared `crates/store/src/iris/handoff.rs`의 `Code`를 씁니다.
  확인 간격과 재발송 예산 판정은 bot plane이 따로 소유합니다.
  발송 정산은 caller 취소와 분리된 기존 `settlement_timeout_ms` 예산을 사용하며, 적용되지 않은 정산은 결과 불명으로 집계합니다.
  Reply outbox attempt `success`는 admission 완료를 뜻하고 handoff 완료 지표는 없으며 reconciler 결과는 로그와 manual review backlog로 관측합니다.
  SQLite 스키마의 shape CHECK는 lease 있는 `accepted`를 거부하고, 만료 lease reclaim은 `submitting`만 다룹니다.
  `bot_reply_outbox_accepted_reclaimed_total`은 삭제했습니다.
  확인 간격·전이표·관측·적용 전제·rollback 조건은 [API runbook](../runbooks/hololive-api.md#2-durable-webhook-or-reply-backlog-grows)을 따릅니다.
- 멤버 조회 backend 오류는 미발견 응답으로 바꾸지 않습니다.
  달력 cache miss의 공유 조회는 기존 bot 명령 시간 예산으로 제한하고, 각 대기 요청은 자신의 context 취소에 따라 반환합니다.
  달력 항목 스냅샷(`bot:calendar:entries:v2:<YYYY-MM>`, TTL `BOT_CALENDAR_ENTRY_CACHE_TTL_SECONDS`)은 Valkey에 두어 인스턴스와 재시작 사이에서 공유합니다.
  달력 이미지의 장 구성과 캐시는 [이미지 렌더링](image-rendering.md#결과-캐시)을 따릅니다.
  이 cache는 정본이 아니므로 Valkey 오류와 손상 값은 miss로 보고 PostgreSQL 조회로 진행하며 `render_failed`로 세지 않고 `calendar_entry_cache_failed` Warn 로그로만 드러냅니다.
  호출자 취소·기한 만료로 끝난 cache 연산은 Valkey 장애가 아니므로 이 경고를 남기지 않습니다.
- bot·worker의 공유 방 Catalog는 같은 인스턴스에서 겹친 전체 HTTP 조회와 per-room 저장 순회를 공유합니다.
  owner의 전체 예산은 `crates/store/src/kakaoroom.rs`의 `DEADLINE` 5초이며 initiator/follower는 각자 취소할 수 있습니다.
  owner가 저장 중 만료돼도 살아 있는 waiter는 이미 확보한 방 정보를 사용합니다.
  완료 뒤의 miss는 새 조회가 가능하고 negative cache는 없습니다.
  DB 조회 오류의 HTTP fallback 금지, 명시적 webhook metadata 우선, unknown의 plain 처리와 동일 metadata의 `Observe` 저장 재시도는 유지합니다.

아래 경로는 계약에 없는 원천이나 표시 값으로 대체하지 않고 오류를 반환합니다.

- Holodex `channel_schedule`(`crates/holodex/src/provider.rs`)은 YouTube·공식 일정으로 보충하거나 그 결과를 캐시하지 않습니다([공식 일정 계약](../contracts/schedule-hololive-tv-api.md)).
- 멤버 matcher의 부분 일치 결과는 roster(`crates/store/src/member.rs`의 `load_all`로 적재한 멤버 데이터) 이름을 채널명 정본으로 씁니다.
  Holodex 조회 보강과 그 실패 시 후보명·알림 멤버명 캐시로 채우던 체인은 없습니다.
  정확 일치 결과와 같은 이름을 씁니다.
- `/api/holo` rate limit은 fail-closed입니다.
  rate limit이 켜져 있는데 cache가 없거나 limiter 초기화에 실패하면 admin API가 기동하지 않고, 판정 실패는 503으로 거절하며 `hololive_admin_rate_limit_check_failures_total`로 셉니다.
- `crates/store/src/member.rs`의 `load_all`은 오류를 돌려주며 전체 멤버를 적재합니다. 공식 일정 식별 색인·멤버 목록 응답·alarm 콜라보 표시명은 멤버 적재 실패를 빈 결과로 바꾸지 않고 오류로 드러냅니다.
- 알림 멤버 표시명 폴백만 예외 계약으로 남습니다([alarm 계약](../contracts/alarm.md)의 멤버 표시명 예외 계약).

## 도움말·달력 이미지의 텍스트 대체 예외 계약

`!도움말`과 `!달력`은 이미지 응답이 정상 경로이고, 이미지가 확정적으로 실패했을 때만 같은 내용을 텍스트로 보냅니다(2026-10-02 계약화).

- **Trigger**: 달력 이미지의 렌더링 실패나 빈 결과(`render_failed`, `!달력`에만 해당), 또는 이미지 응답을 reply outbox에 기록하기 전에 난 실패(`send_failed`: transport·outbox writer·reply identity가 없거나 저장 payload 인코딩이 실패한 조립·인코딩 결함)입니다.
  `send_failed`는 Iris 전달 실패를 뜻하지 않습니다.
  Iris 전달은 기록 뒤 reply outbox 발송이 맡으며 그 결과는 명령에 돌아오지 않습니다.
  outbox 기록 실패(`reply staging failed`, `SendError::OutcomeUnknown`)는 행이 커밋됐을 수 있으므로 `send_failed`가 아니라 `outcome_unknown`입니다.
- **한도**: 명령 한 번에 텍스트 응답 한 번입니다. 이미지 재시도는 없습니다. 이미지 전송 결과가 불명(`is_outcome_unknown`)이면 이미 전달됐을 수 있으므로 텍스트를 보내지 않습니다(`outcome_unknown`).
- **종단**: 텍스트 전송도 실패하면 두 오류를 합쳐 명령 오류로 반환합니다(도움말).
- **Telemetry**: `hololive_bot_image_text_fallback_total{command,reason}`(`command`: `help`, `calendar`; `reason`: `render_failed`(`calendar`만), `send_failed`, `outcome_unknown`)와 Warn 로그(`help_image_fallback`, `calendar image ... falling back to text`)
- **Owner**: `hololive-api` bot plane의 command handlers(`crates/bot-commands/src/handlers`)
- **검토 조건**: `render_failed`가 0이 아니면 달력 이미지 렌더러 결함으로 보고 원인을 고칩니다. `!달력`의 `render_failed`와 두 명령의 `send_failed`가 90일 동안 0이면 텍스트 대체를 지우고 이미지 실패를 명령 오류로 반환합니다.

## PhotoSync 재시도 예외 계약

admin plane의 PhotoSync는 `PHOTO_SYNC_ENABLED`가 켜져 있으면 기동 10초 뒤에 처음 실행합니다.
이후에는 정상 동기화를 마치거나 갱신 대상이 없음을 확인한 시점부터 7일 뒤에 실행합니다.
2026-12-18에는 Holodex에서 522를 받은 뒤 공유 차단 시간이 각각 15.7초와 4.1초 남아 있어 두 번의 재시도가 모두 차단됐습니다.
이때 7일을 기다리던 문제를 다음과 같이 고쳤습니다.

- **대상과 데이터**: 매 시도에 `channel_id`가 있고 사진이나 갱신 시각이 NULL이거나 사진이 7일보다 오래된 멤버를 다시 조회합니다.
  Holodex 채널 목록 조회가 실패하면 사진과 갱신 시각을 유지합니다.
  채널별 저장이 하나라도 실패하면 저장한 사진을 반영한 뒤 그 시도를 실패로 끝냅니다.
  저장한 멤버는 갱신 시각이 새로워져 다음 시도의 대상에서 빠지므로 저장하지 못한 멤버만 다시 처리합니다.
- **Holodex 일시 장애**: 채널 목록 조회가 서버 오류(5xx), 통신 오류 또는 열린 서킷 브레이커로 실패하면 1분, 2분, 4분, 8분, 이후 15분을 기다립니다.
  각 대기에 0초 이상 30초 미만의 무작위 지연을 더합니다.
  Holodex 클라이언트의 요청 제한과 공유 차단 정책은 계속 적용됩니다.
- **한도와 종료**: 한 번에 최대 3회 시도합니다. 마지막 실패가 위 일시 장애에 해당하면 백그라운드 작업은 다음 묶음까지 대기 간격을 이어 갑니다. 성공이나 다른 오류가 나오면 장애 대기를 초기화합니다. 종료 요청은 대기를 중단합니다.
- **그 밖의 오류**: 대상 조회 실패, 채널별 저장 실패나 그 밖의 Holodex 오류에는 기존대로 5초와 10초를 기다리고 각각 0초 이상 2초 미만의 무작위 지연을 더합니다. 마지막 시도도 이 사유로 실패하면 7일 뒤에 다시 실행합니다.
- **관측**: 채널별 저장 실패는 `Failed to update photo`에 채널과 원인을 남깁니다.
  재시도 직전 `Photo sync failed, will retry`에 `reason`, `attempt`, `max_attempts`, `retry_in`을 남깁니다.
  세 번째 실패로 다음 묶음을 예약하면 `Holodex unavailable, deferring photo sync`에 `retry_in`을 남깁니다.
  그 밖의 최종 실패는 `Photo sync failed after all retries`, 시도별 저장 결과는 `Photo sync completed`의 `success`, `failed`, `total`로 확인합니다.
- **담당과 검토**: `hololive-api` admin plane의 PhotoSync가 담당합니다.
  90일 동안 장애 대기 뒤 7일 안에 갱신을 완료한 사례가 없다면 장애 대기를 유지할 필요가 있는지 검토합니다.
  제거할 때는 갱신이 7일 밀릴 수 있다는 점을 변경 이력에 남깁니다.

## Plane별 공유 자원

- `Infrastructure::open`(`hololive/hololive-api/src/app/infra.rs`)이 PostgreSQL pool 3개(`bot`, `admin`, `youtube_plane`), Valkey client 1개, ACL `Service`, 멤버 `Directory` 1개, Holodex provider(공식 일정 소스 포함)를 만듭니다.
  bot·admin plane은 Valkey client·ACL·멤버 `Directory`·Holodex를 같은 인스턴스로 빌리고, YouTube plane은 `youtube_plane` pool을 받으며 공유 Valkey client는 알림 행 commit 뒤 alarm-worker를 깨우는 신호에만 씁니다.
  `Directory`는 `bot` pool로 읽은 멤버 목록을 5분 동안 재사용하는 프로세스 공유 캐시이며 bot 명령·admin API·방송 페이지·카드 사전 렌더가 함께 씁니다.
  admin의 멤버 변경과 사진 동기화가 이 캐시를 비우면 네 경로 모두 다음 조회부터 새 목록을 읽습니다.
  공식 일정 소스의 `Roster`는 기동 때 `members`를 한 번 읽고, admin plane은 `admin-roster-bridge` 작업으로 멤버 목록을 갱신하며, 그 밖의 경로는 필요할 때 PostgreSQL에서 읽습니다.
  `youtube_postgres_settings_overrides_only_pool_bounds`(`hololive/hololive-api/src/app/tests.rs`)가 `youtube_plane` pool 설정이 pool 크기만 바꾼다는 점을 검증합니다.
- plane에 넘긴 공유 자원에는 종료 권한이 없습니다.
  `RunningPlanes::shutdown`(`hololive/hololive-api/src/app/planes.rs`)은 세 plane에 종료 신호를 함께 보내고, 30초 종료 시한에서 공유 자원 정리용 5초를 뺀 시한 안에서 bot·admin plane의 `shutdown`과 YouTube plane의 `stop_youtube`를 동시에 기다립니다.
  시한을 넘긴 작업은 abort한 뒤 끝날 때까지 기다립니다.
  세 plane이 모두 join되면 bot·admin이 함께 쓰는 Iris client를 닫고, `Infrastructure::close`가 `bot`·`admin`·`youtube_plane` pool을 동시에 최대 5초 안에 닫습니다.
  durable store 닫기 같은 I/O 오류는 보고만 하고 공유 자원 정리를 막지 않습니다.
  HTTP 연결이나 webhook admission이 시한 안에 끝나지 않아 join되지 않은 plane이 있으면 공유 자원을 닫지 않고 오류를 남깁니다.
  Valkey client·ACL·멤버 `Directory`·Holodex는 마지막 참조가 사라질 때 해제됩니다.
  YouTube plane은 종료 단계(producer join → claim producer → in-flight release)마다 자기 예산을 쓰되 각 단계를 이 시한 안으로 자릅니다.
- 장애 격리와 독립적인 드레인을 위해 PostgreSQL 풀을 실행 영역별로 나눕니다. Valkey 클라이언트는 프로세스마다 하나만 둡니다.

## Startup requirements

- Iris URL/cert/token configuration
- PostgreSQL and Valkey availability
- `ALARM_INTERNAL_URL` and API key configuration for the alarm-worker client
- Internal HTTP/H3 client options (alarm-worker client) are loaded once into `BotPlaneConfig::internal_h3` and `AdminPlaneConfig::internal_h3` (`hololive/hololive-api/src/config/model.rs`) and passed explicitly; each plane owns timeout and transport cleanup.
  Iris URL-file dynamic reload remains on its existing path.
- The process lifecycle uses the same `hololive_shared::lifecycle::run` assembly (`hololive/hololive-shared/src/lifecycle.rs`) as collector and alarm-worker.
  It is not an operator-selectable mode and does not change ports, routes, config keys, or dependency readiness requirements.

## Shutdown behavior

- 통합 `Runtime::run`(`hololive/hololive-api/src/app.rs`, `hololive_shared::lifecycle::run`)이 process signal의 유일한 소유자입니다.
  조립은 process 공유 자원(`Infrastructure::open`) → bot → admin → YouTube plane 순서이며, 뒤 plane은 앞에서 만든 in-process 인스턴스를 빌립니다.
  YouTube plane은 worker profile의 `source_observation` executor가 꺼져 있어도 항상 만들고 시작하며, 이때는 영속 큐 표본 수집만 돌립니다.
  시작은 YouTube → admin → bot 순서이고, 종료는 runtime context를 취소한 뒤 세 plane을 동시에 drain합니다.
- Plane drain and shared-resource cleanup share one 30-second deadline (`SHUTDOWN_TIMEOUT` in `hololive/hololive-api/src/app.rs`): a plane that ignores cancellation is abandoned at the deadline and unfinished cleanup is not re-joined.
  The Quadlet unit's `StopTimeout` is 45 seconds (`deploy/quadlet/hololive-bot/hololive-api.container`).
- Plane `shutdown` receives the remaining process-stop deadline.
  Each plane joins its background tasks before releasing the resources it owns; bot durable samplers are included.
  The three PostgreSQL pools are closed once afterwards by `Infrastructure::close`, and the Valkey client, ACL, member `Directory` and Holodex provider are dropped with their last reference (see "Plane별 공유 자원").
  A join timeout preserves live resources and the error; the process then exits without re-joining or starting concurrent cleanup, and cleanup that has not started by the stop deadline is not started.
- YouTube claim release waits for the claim producer to finish registering its returned batch.
  Registration and fenced release share the existing settlement budget; if registration times out, a later `shutdown` can finish that release.
  An attempted release failure is retained without automatic retry, and DB cleanup still waits for all workers to join.
  Release puts the claim back to `PENDING` for immediate reclaim and returns the attempt the claim spent, so shutdown neither records a retry error nor dead-letters a claim on its last attempt.
- Bot readiness cancellation is normal only when its error matches the runtime's actual shutdown cancellation.
  An independent readiness deadline or a joined operational error remains fatal.
- A runtime fatal, plane-drain failure, or process-stop timeout remains process-fatal. Cleanup is attempted once and no legacy lifecycle fallback is selected.
- The bot plane stops claiming at once and lets running commands finish until the plane deadline minus twice `settlement_timeout_ms`.
  It then cancels the rest and records them as `outcome_unknown`.
  Stored replies that were not dispatched are dispatched after restart.
- Do not drain or mutate dispatch queues during shutdown: make no new claims and leave unclaimed rows as they are.
- Preserve delivery/outbox state in PostgreSQL.

## Observability

- Logs: `sudo journalctl -u hololive-api.service -f`
- Health: `https://127.0.0.1:30001/health`, `https://127.0.0.1:30006/health` through container `./bin/healthcheck`
- Ready: `https://127.0.0.1:30001/internal/ready` through container `./bin/healthcheck --api-key-env API_SECRET_KEY`
- Metrics: bot plane이 `HOLOLIVE_METRICS_ADDR`에 평문 HTTP/1.1 `/metrics` 리스너를 엽니다(값이 비면 열지 않음).
  admin plane은 따로 metrics 리스너를 두지 않고, admin plane이 기본 Prometheus registry에 등록한 지표(`hololive_admin_rate_limit_check_failures_total`, `hololive_schedule_poster_*`)도 이 리스너가 함께 내보냅니다.
  운영 주소·인증과 조회 명령은 [API runbook](../runbooks/hololive-api.md#runtime-metrics-prometheus)을 따릅니다.

## Related documents

- Project Map: `../PROJECT_MAP.md`
- Contract Map: `../CONTRACT_MAP.md`
- Process trust domain: `../architecture/hololive-api-trust-domain.md`
- Runbook: `../runbooks/hololive-api.md`
