# 주간 일정 포스터

포스터를 수집하고 검토해 일정표 행을 뽑고 `!스케쥴` 카드로 보여 주는 규칙입니다. 포스터를 올린 뒤의 변경과 방 알림은 [일정 변경 감지와 일정 알림](schedule-poster-changes.md)에 있습니다.

admin plane은 `SCHEDULE_POSTER_CONFIG_FILE`이 있으면 X·유튜브의 멤버 주간 일정 포스터를 수집하고, 확정한 포스터에서 일정표 행을 뽑습니다.
파일이 없으면 수집·일정표 행 추출·일정 변경 감지가 꺼지고, 관리 API(`/api/holo/schedule-posters*`)는 그대로 동작합니다.
`!스케쥴`은 이미 저장된 행만 그리므로, 이 상태에서 관리 API로 확정한 포스터에는 "없음" 안내로 답합니다.
`SCHEDULE_POSTER_GEMINI_API_KEY_FILE`(Gemini Developer API 키 파일)까지 있으면 후보를 자동 검토합니다.
이 키는 Vertex에 없는 Decisions API에만 쓰고, 그 밖의 Gemini 모델 호출은 모두 Vertex client(ADC)로 보냅니다.
잘못된 설정 파일, Vertex client 생성 실패, 잘못된 키 파일(절대 경로가 아님, 읽기 실패, 키 한 줄이 아님)은 기동 오류이며, 오류와 로그에는 키를 남기지 않습니다.

## 설정 파일

설정 파일(64KiB 이하, 모르는 키 거부): `{"poll_seconds":3600,"targets":[{"x_user_id":"<X 사용자 ID>","channel_id":"<YouTube 채널 ID>"}],"translation":{"project":"<GCP 프로젝트>","location":"global","glossary":{"ホロドリ":"홀로도리"}}}`.
대상은 `x_user_id`(X 계정), `"youtube_community":true`(그 채널의 유튜브 커뮤니티 글), `youtube_thumbnail_video_ids`(일정을 썸네일로 바꿔 다는 영상 ID, 11자, 대상당 5개 이하, 대상 전체에서 중복 불가) 가운데 하나 이상을 둡니다.
예: `{"channel_id":"<채널 ID>","youtube_community":true,"youtube_thumbnail_video_ids":["<영상 ID>"]}`.
대상은 1~60개이고, `poll_seconds`는 600~86400이고 기본 3600, `location`은 생략하면 `global`입니다.
`project`와 `location`은 일정표 행 추출·번역과 변경 감지가 함께 쓰는 Vertex client의 설정입니다.
`glossary`(선택, 200개 이하, 원문·번역 각 1~80자, 제어 문자 불가)는 멤버 이름 밖의 용어 표기입니다.
`translation.rows.extract`·`translation.rows.translate`(선택)는 일정표 행 단계의 Vertex 호출 설정이며, 단계마다 `model`, `thinking_level`(`MINIMAL`·`LOW`·`MEDIUM`·`HIGH`), `temperature`(0~2, 생략하면 요청에 넣지 않아 모델 기본값), `timeout_seconds`(요청 하나의 상한, 30~900)를 둡니다.
생략한 키는 기본값(추출 `gemini-4-carbon` `LOW` 900초, 번역 `gemini-4-neon` `MEDIUM` 180초)을 쓰고, 한 단계의 일부 키만 넣어도 나머지는 기본값입니다.
설정 파일에 적은 키는 기본값보다 앞서므로, `translation.rows.extract`나 `translation.rows.translate`에 `model`·`thinking_level`·`timeout_seconds`를 직접 적어 둔 설정은 그 단계의 기본값이 바뀌어도 적어 둔 값을 계속 씁니다.
예: `"rows":{"translate":{"thinking_level":"HIGH"}}`.
변경 감지의 `change_poll_seconds`, `translation.rows.match`, `translation.rows.decide`는 [일정 변경 감지](schedule-poster-changes.md)에 있습니다.
Vertex 인증은 `GOOGLE_APPLICATION_CREDENTIALS`(서비스 계정 ADC)로 공급합니다.
Quadlet은 `HOLOLIVE_SCHEDULE_POSTER_ENABLED=1`일 때 `optional/schedule-poster` drop-in으로 두 파일을 mount합니다.
자동 검토 키는 `HOLOLIVE_SCHEDULE_POSTER_REVIEW_ENABLED=1`일 때 `optional/schedule-poster-review` drop-in이 `/etc/stack-secrets/hololive-bot/gemini/api-key`(키 한 줄, 실행 UID 전용 0600)를 mount합니다.
이 파일이 없으면 hololive-api 컨테이너가 시작하지 않으므로 키를 먼저 등록한 뒤 켭니다.

## 수집

`poll_seconds`마다 대상별로 FxTwitter(`api.fxtwitter.com`)의 답글을 포함한 게시물 목록(`with_replies=1`)을 최대 20페이지 읽습니다.
관리 API `POST /api/holo/schedule-posters/collect`(본문 `{}`)는 수집(자동 검토 포함)을 기다리지 않고 바로 한 번 예약하며 `{"queued":false}`면 이미 기다리는 요청과 합친 것입니다.
수집은 `collect_loop` 태스크(`schedule-poster-collect`) 하나만 돌리므로 요청이 겹쳐도 동시에 돌지 않고, 다음 정기 수집은 앞 수집이 끝난 때부터 `poll_seconds` 뒤입니다.
설정 파일이 없어 서비스가 꺼진 배포는 이 경로만 503입니다.
응답은 시간순이 아니고 리포스트와 답글이 섞이므로 본인 원글만 보고, 지난 8일 안의 원글 가운데 사진과 일정 문구(`週間|今週|来週|スケジュール|schedule|weekly`, 대소문자 무시. 매일 올리는 「今日の配信予定」 공지는 받지 않음)가 함께 있는 글을 검토 대기 후보(`schedule_posters`)로 넣습니다.
첫 사진 URL이 `https://pbs.twimg.com`이 아니면 저장하지 않고 Warn 로그 `Schedule poster photo skipped: unexpected image URL`(`post_id`, `image_url`)을 남깁니다(Iris Console은 이 호스트의 원본만 표시합니다).
리포스트를 뺀 본인 글(답글 포함)이 모두 8일보다 오래된 페이지에서 멈춥니다.
답글 포함 목록은 대화 묶음의 첫 글을 함께 펼쳐 주므로, 오래된 원글이 최근 답글 앞에 다시 나와도 멈추지 않게 답글까지 봅니다.
20페이지(변경 감지와 같은 `MAX_TIMELINE_PAGES`)를 읽고도 멈추지 못하면 읽은 후보는 저장하고 Error 로그 `Schedule poster task failed`(`collect target <X 사용자 ID>: schedule collection incomplete: max_pages`)를 남깁니다.
답글을 포함해 하루 20건 안팎을 올리는 계정은 8일 범위가 11쪽 정도라 이 상한 안에서 끝납니다.
`youtube_community` 대상은 collector가 저장한 `youtube_community_posts`에서 지난 8일 안에 처음 관측된 글 가운데 같은 일정 문구(자동 검토가 켜져 있으면 문구와 본문 유무에 상관없이 모든 글)와 `yt3.ggpht.com` 이미지가 있는 글을 후보로 넣습니다.
X 글은 자동 검토가 켜져 있어도 일정 문구로 거릅니다.
저장된 이미지 URL은 640px로 잘린 썸네일이라 크기 지정을 `=s0`(원본)으로 바꿔 저장합니다.
커뮤니티 후보 id는 글 ID sha256의 앞 60비트에 1을 더한 값이라 X 게시물 번호와 겹치지 않습니다.
`youtube_thumbnail_video_ids`의 영상은 `poll_seconds`마다 `https://i.ytimg.com/vi/<영상 ID>/maxresdefault.jpg`를 받고, 그림이 처음 보이면 후보로 넣으면서 받은 그림(`image_data`, 내용으로 판정한 형식 `image_mime`)과 그 sha256(`image_sha256`)을 같은 INSERT 문장으로 함께 저장합니다.
썸네일은 같은 주소에서 그림만 바뀌므로 후보 id는 `youtube_thumbnail:<영상 ID>:<sha256>`의 sha256 앞 60비트에 1을 더한 값이고, 게시 시각은 처음 받은 시각, 발췌는 `youtube_live_sessions`의 영상 제목(없으면 빈 값)입니다.
문구로 거르지 않으므로 일정이 아닌 썸네일로 바뀌어도 후보가 되며, 자동 검토나 관리자가 거절합니다.
거절한 그림은 같은 id라 다시 들어오지 않지만, 60일 보존 기간이 지나 행이 지워진 뒤에도 같은 그림이 걸려 있으면 다시 후보가 됩니다.
받지 못하면(예: `maxresdefault`가 없는 영상의 404) 그 영상만 건너뛰고 수집 주기마다 Error 로그 `Schedule poster task failed`(`collect thumbnail <영상 ID>: …`)를 남깁니다.
`schedule_posters.source`(`x`·`youtube_community`·`youtube_thumbnail`, 관리자 업로드 `manual`, 수집 일정 `collected`)가 출처를 기록하고, CHECK가 출처마다 게시물 URL(`https://x.com/i/status/<번호>`·`https://www.youtube.com/post/<ID>`·`https://www.youtube.com/watch?v=<영상 ID>`, 업로드와 수집 일정은 앞뒤 공백과 제어 문자가 없는 2048자 이하 출처 글)과 원본 호스트(업로드·수집 일정은 빈 `image_url`, 수집 일정은 `image_sha256`·`image_data` NULL)를 고정합니다.
썸네일·업로드 행만 `image_sha256`(소문자 16진수 64자)을 가집니다.
같은 tick에 8일 넘게 검토되지 않은 후보는 `expired`로, 주 종료일(없으면 생성일)이 60일 지난 검토 완료 행은 100건씩 지웁니다(`crates/api-shared/src/scheduleposter/queries/purge.sql`).
저장한 그림도 행과 함께 지워집니다.

## 관리자 업로드

수집기가 받지 못한 포스터(예: 방송 화면에만 나온 일정표)는 관리 API `POST /api/holo/schedule-posters/uploads`(`application/octet-stream`, 4바이트 빅엔디언 메타데이터 길이와 `channelId`·`postUrl`을 담은 UTF-8 JSON(최대 32 KiB), 그림 원본 1~750,000바이트 순서)로 올립니다.
설정 파일이 없어 수집이 꺼진 배포에서도 동작합니다.
그림 형식은 내용으로 판정하며(JPEG·PNG·WebP, 수집과 같은 `sniff_image`) 아니면 409 `unsupported_image`, `members`에 없는 채널은 409 `unknown_member`입니다.
후보는 `source=manual`, 게시 시각은 받은 시각, 발췌는 빈 값이고, 그림과 sha256을 같은 INSERT로 저장합니다.
자동 검토를 거치지 않고 바로 관리자 검토 대기(`review_requested_at`=받은 시각, 사유 없음)로 들어가며 확정·주 범위·거절·행 추출은 다른 후보와 같습니다.
수집과 달리 같은 멤버의 확정본이 덮는 기간에도 후보를 넣습니다.
후보 id는 `manual:<채널 ID>:<sha256>`의 sha256 앞 60비트에 1을 더한 값이라 같은 멤버의 같은 그림을 다시 올리면 새 후보 없이 그 id와 `created:false`를 돌려줍니다.
거절·만료된 그림도 같으므로, 60일 정리로 행이 지워지기 전에는 같은 그림을 다시 올릴 수 없습니다.
업로드 행은 원본 주소가 없어 그림을 비우는 거절·만료 뒤에는 Console이 원본을 보여 주지 못합니다.

## 자동 검토

자동 검토(`SCHEDULE_POSTER_GEMINI_API_KEY_FILE`이 있을 때): 자동 검토가 켜진 수집은 후보를 관리자에게 넘기지 않은 상태(`review_requested_at` NULL)로 넣고, 같은 수집 주기에서 그런 검토 대기 후보를 최근 게시물부터 20개까지 판정합니다.
같은 주의 원본과 수정본이 함께 기다리면 늦게 올린 수정본을 먼저 확정하기 위해서입니다.

- 포스터 그림(아래 "일정표 행"의 "원본"과 같이 저장한 그림이 있으면 그것, 없으면 받은 원본)을 Gemini Developer API의 Decisions API(`POST v1beta/decisions`, `gemini-decision-2`, 해상도 기본값)에 이미지 하나와 네 질문을 한 요청에 담아 보냅니다.
  일정표 여부(`is_schedule`), 약 한 주인지(`one_week`), 한 사람의 채널인지(`one_streamer`), 표에 인쇄된 시작 연도가 게시일과 모순되는지(`year_mismatch`)를 묻습니다.
  Decisions API는 컨텍스트 캐싱을 지원하지 않으므로 같은 이미지를 여러 요청으로 나눠 보내지 않습니다.
  포스터·변경 게시글·방송 유형은 공통 어댑터(`crates/api-shared/src/gemini.rs`의 `Client::create`)로 `POST /v1beta/decisions`를 한 번 보냅니다.
  어댑터는 재시도를 끄고(`crates/api-shared/src/netguard.rs`의 `reqwest::retry::never()`) HTTP/2 서버가 스트림을 거부해도 POST 본문을 다시 보내지 않습니다.
  성공·오류 응답 본문은 64 KiB로 제한합니다.
- 단일 채널 여부는 출연자 수와 구분합니다. 각 날짜의 이름이 게스트인지, 서로 다른 채널의 진행자인지 제목과 안내 문구를 함께 봅니다. 여러 채널의 일정을 한 표에 모은 경우에는 자동 확정하지 않습니다.
- 일본 시각의 게시일을 기준으로 주의 시작일은 6일 전부터 7일 뒤까지 가능합니다.
  이 구간이 두 해에 걸치면 12월에 시작하는 표와 1월에 시작하는 표에 각각 해당하는 해를 제시합니다.
  시작 연도가 인쇄되지 않았거나 다른 연도가 방송명·저작권에만 나오면 불일치로 보지 않습니다.
  `year_mismatch`가 0.8 이상인 일정표는 관리자 검토로 넘깁니다.
- `is_schedule`이 0.5 미만이면 자동 거절합니다. 자동 거절은 관리자가 되돌릴 수 없으므로 이 한 답만 봅니다. 자동 거절한 후보는 Console 거절 목록에 남습니다.
- 일정표와 한 주 점수가 각각 0.8 이상, 단일 채널 점수가 0.95 이상, 연도 불일치 점수가 0.8 미만이면 일정표 행 추출과 같은 Vertex client(ADC, `streamGenerateContent`)로 `gemini-helium`(검색 없음, thinking `LOW`, JSON 스키마 구조화 출력)에게 인쇄된 첫날·마지막 날의 월·일·요일만 읽게 하고, 주는 `crates/schedule-poster/src/period.rs`의 `PrintedPeriod::week`가 계산합니다.
  월이 없으면 요일로 월을 고르고 연은 게시일(JST)에 가장 가까운 날로 정합니다.
  마지막 날이 인쇄돼 있으면 첫날부터 정확히 7일째여야 하고(월·요일이 있으면 그것도), 없으면 첫날 요일이 있어야 합니다.
  첫날은 게시일과 7일 이내이고 게시일은 마지막 날 이후가 아니어야 합니다.
  맞으면 같은 멤버의 확정본을 먼저 봅니다.
  확정본이 없으면 관리자 확정과 같은 확정 SQL로 그 주를 확정해 일정표 행 추출을 예약합니다.
  관리자가 확정한 같은 주의 확정본이 있고, 그것이 다른 출처(X·커뮤니티·썸네일)의 게시물이거나 이 후보보다 늦게 올린 글이면 같은 일정을 두 번 추출하지 않도록 이 후보를 `expired`로 닫습니다.
  여러 날에 걸친 두 포스터가 앞 주의 마지막 날과 뒤 주의 첫날만 공유하면 각각 확정할 수 있습니다.
  그 밖에 겹치는 확정본이 있으면 관리자 검토로 넘깁니다.
  자동 확정본은 틀렸을 수 있어 그것을 근거로 후보를 닫지 않고, 같은 출처에서 확정본보다 늦게 올린 글은 수정본일 수 있으며, 범위가 다른 확정본과 겹치는 주는 어느 쪽이 맞는지 코드가 정할 수 없기 때문입니다.
  수정본 판단은 주 시작 전에 올린 글에만 해당합니다.
  확정 범위 안(마지막 날 제외)에 올린 글은 아래 검토 규칙대로 수집하지 않습니다.
  확인과 확정은 관리자 확정·거절과 같은 멤버 단위 잠금(PostgreSQL advisory lock) 아래에서 하므로, 그 사이 관리자가 같은 멤버의 다른 주를 확정하거나 확정본을 거절해도 낡은 판단으로 확정·만료하지 않습니다.
  자동 확정·거절은 후보 행도 잠근 뒤 아직 넘기지 않은 후보인지 확인하므로, 그 사이 관리자 검토로 넘어간 후보는 건드리지 않습니다.
  관리자 확정은 예전처럼 겹치는 확정본이 있어도 막지 않으므로, 자동 확정본과 겹쳐 넘어간 같은 일정을 관리자가 확정하면 같은 주의 확정본이 둘이 되고 일정표 행도 두 번 뽑습니다.
- 그 밖의 후보는 관리자 검토로 넘깁니다.
  답이 애매하거나, 날짜로 주를 정하지 못하거나, 확정 SQL이 주를 거절하거나, 400·입력 차단·빠진 답·해석할 수 없는 응답이거나, 그림을 저장하지 않은 썸네일 후보의 그림이 수집 뒤 바뀐 경우입니다.
  넘긴 이유는 `review_request_reason`에 남고 Console에 보입니다: `uncertain`(일정표·한 주 점수 중 0.8 미만이 있거나, 단일 채널 점수가 0.95 미만이거나, 연도 불일치 점수가 0.8 이상), `unjudgeable`(원본·판정 요청이 후보 때문에 실패), `image_changed`, `period_unread`(날짜를 읽지 못했거나 게시 주·다음 주로 맞추지 못함), `week_rejected`(확정 SQL이 주를 거절), `week_overlapping`(같은 멤버의 확정본과 겹침), `stale`(6시간 일괄 인계), `auto_review_off`(자동 검토를 끈 뒤 남은 후보 인계).
  자동 검토 없이 바로 넘긴 후보는 이유가 없습니다.
  Decisions API 자체의 400(`code`가 문자열 `invalid_request`)은 깨진 이미지와 잘못된 요청 형식을 구분하지 않으므로, API가 요청 형식을 바꾸면 모든 후보가 관리자에게 넘어갑니다.
  그 사이 관리자가 처리한 후보는 revision 조건으로 건드리지 않습니다.
  다시 판정할 수 있는 실패는 아래 재판정 계약을 따릅니다.
- 한계: 일정표가 그 채널 멤버의 것인지는 확인하지 않습니다.
  X 후보는 대상 계정의 본인 원글이고 커뮤니티 글은 채널 본인이 올리므로, 다른 멤버의 일정표를 올린 글만 그 멤버의 주로 잘못 확정될 수 있습니다.
  그러면 확정 SQL이 그 주 범위(마지막 날 제외)에 올라온 그 멤버의 다른 검토 대기 후보를 `expired`로 닫고, 이후 그 범위의 새 글은 수집하지 않습니다.
  관리자가 잘못된 확정본을 거절해도 `expired`로 닫힌 후보는 돌아오지 않습니다.
  주 시작 전에 올린 진짜 포스터는 자동 확정본을 근거로 닫지 않고 관리자에게 넘기므로 남습니다.
  자동 확정본도 행을 뽑으면 관리자 확인 없이 LIVE 구독 방에 새 일정 카드가 나가므로([일정 알림](schedule-poster-changes.md#일정-알림)), 잘못 확정된 포스터가 방에 그대로 보입니다.
  포스터 주인을 묻는 Decisions 질문을 일정표 93장으로 시험했을 때 맞는 이름에 0.8 이상을 준 것은 70장이었고, 같은 소속 다른 멤버의 이름에도 8장이 0.8 이상(최고 0.95)이라 넣지 않았습니다.
  과거 시험에서 시작 연도가 인쇄된 표는 93장 중 4장이었습니다.
  1차 판정에서 인쇄된 연도의 모순을 놓치거나 연도 표기가 없으면, 옛 포스터도 월·일과 표시된 요일이 일치할 때 현재 일정으로 잘못 확정될 수 있습니다.
  기간 판독 모델에는 여전히 월·일·요일만 요청합니다.
- Info 로그 `Schedule poster auto reviewed`(`poster_id`, `outcome`=`confirmed`|`rejected`|`duplicate`|`review_requested`|`superseded`, 네 문항 점수, 확정이면 `week_start`·`week_end`, 넘겼으면 이유 코드 `request_reason`과 원인 `reason`)와 응답마다 `Schedule poster model usage`(`stage`=`decision`|`period`; Decisions API는 출력 토큰이 없어 `prompt_tokens`만 채움)를 남깁니다.

## 관리자 검토

검토: 관리자가 Iris Console에서 원본을 보고 주 범위(7일 이하, 게시일과 7일 이내)를 입력해 확정하거나 거절합니다.
확정만 일정표 행 추출을 예약하며, 모든 변경은 `expectedRevision` 조건이고 충돌은 409 `revision_conflict`입니다.
확정하면 같은 멤버가 그 주 범위(마지막 날 제외)에 올린 다른 검토 대기 후보를 `expired`로 닫고, 이후 수집도 그 범위의 글을 후보로 넣지 않습니다.
마지막 날은 다음 주 포스터를 미리 올리는 경우가 있어 계속 받습니다.
확정본의 주 범위는 `POST /api/holo/schedule-posters/{id}/week`(`expectedRevision`, `weekStart`, `weekEnd`)로 고칩니다.
확정본만 받고(아니면 409 `invalid_state`), 확정과 같은 범위 제한을 지키며, 일정표 행 묶음을 지운 뒤 새 주로 다시 뽑습니다(아래 "일정표 행").
행을 뽑는 중에 주를 고치면 `rows_revision`이 달라져 진행 중인 추출 결과는 기록되지 않습니다.
같은 멤버의 다른 후보는 닫지 않고, 주 범위를 읽는 자동 확정과 겹치지 않게 같은 멤버 단위 잠금 아래에서 바꿉니다.
응답의 `reviewedBy`(`reviewed_by`)는 확정·거절을 자동 검토(`auto`)와 관리자(`admin`) 가운데 누가 했는지이며, 관리자가 자동 확정본을 거절하거나 주를 고치면 `admin`이 됩니다.
Console 알림(summary의 `latestCandidateId`)은 관리자 검토로 넘긴 후보 가운데 가장 늦게 넘긴 것입니다.
summary의 `pendingCount`와 검토 대기 목록(`status=pending_review`)도 관리자 검토로 넘긴 후보만 셉니다.
확정 목록은 `weekStart`(JST 날짜)를 함께 주면 주 범위가 그 날짜부터 7일과 겹치는 확정본만 주 시작일 순으로 100건까지 돌려주므로(`crates/api-shared/src/scheduleposter/queries/list_week.sql`), Console은 지난 확정본이 쌓인 전체 목록 대신 고른 주의 포스터를 봅니다.
자동 검토를 기다리는 후보는 목록·개수·알림 어디에도 들어가지 않고, 판정하지 못한 채 6시간이 지나면 넘어갑니다(아래 재판정 계약).
자동 검토를 끄고 재배포하면 기다리던 후보는 다음 수집 주기에 모두 넘어갑니다.
자동 확정·거절한 후보는 알림을 보내지 않습니다.
관리자 확정·거절도 자동 확정과 같은 멤버 단위 잠금 아래에서 합니다.

## 일정표 행

일정표 행: 1분마다 확정본 가운데 행 추출 대기(`rows_status=pending`)이고 주 범위를 `rows_day_shift`만큼 민 범위가 끝나지 않은(`week_end + rows_day_shift`가 JST 오늘 이후) 것을 확정한 순서로 5개까지 차례로 처리해, 포스터의 일정 칸을 행(`schedule_poster_rows`)으로 저장합니다.
행 기록은 `revision`을 올리지 않습니다.

- 원본: 포스터에 저장한 그림(`image_data`·`image_mime`)이 있으면 원본 주소를 다시 받지 않고 그 그림을 씁니다(자동 검토도 같습니다).
  썸네일은 같은 주소에서 그림이 바뀌므로, 저장한 그림 덕에 썸네일이 다음 주 일정으로 바뀐 뒤에도 지난 포스터를 다시 뽑을 수 있고(주 범위 수정·다시 뽑기), 판정하지 못해 다음 수집 주기로 넘긴 자동 검토(들어온 뒤 6시간 안)도 수집 때 그림으로 합니다.
  썸네일 후보는 수집 때 그림을 저장하고, 그림이 없는 행(X·커뮤니티 후보)은 처음 원본을 받을 때 저장합니다.
  그림 없이 들어온 썸네일의 검토 대기·확정 행은 썸네일 수집이 같은 그림(같은 후보 id와 `image_sha256`)을 받으면, 확정된 주라 새 후보를 넣지 않는 때에도 그 그림으로 채웁니다(revision·상태는 그대로).
  받을 때는 `pbs.twimg.com`·`yt3.ggpht.com`·`i.ytimg.com`의 원본을 받습니다(200 응답, 8MiB 이하).
  형식은 응답 헤더가 아니라 내용으로 판정하며 JPEG·PNG·WebP만 받습니다.
  그림을 저장하지 않은 썸네일 행은 받은 그림의 sha256이 수집 때(`image_sha256`)와 다르면 저장하지 않고, 다른 주의 일정을 옛 주 범위로 게시하지 않도록 `source_unavailable`로 끝냅니다(자동 검토는 `image_changed`로 넘김).
  해시가 같거나 해시가 없는 출처(X·커뮤니티)면 받은 그림을 저장하고 씁니다.
  저장은 검토 대기·확정 포스터에 그림이 아직 없을 때만 하고 revision·`updated_at`·검토·행 상태는 바꾸지 않습니다.
  그림을 저장하지 않은 포스터는 원본 글이 지워진 뒤의 추출이 `source_unavailable`로 끝나고 이전 행 묶음이 유지되며, 그림을 저장한 포스터는 원본 글이 지워져도 저장한 그림으로 다시 뽑습니다.
  목록 쿼리는 그림 열을 읽지 않고 포스터 하나씩 읽고 씁니다.
  저장한 그림은 관리 API `GET /api/holo/schedule-posters/{id}/image`가 저장한 형식(`image/jpeg`·`image/png`·`image/webp`) 그대로 보내며, 그림을 저장하지 않은 포스터와 없는 포스터는 404입니다.
  거절·만료는 되돌릴 수 없으므로 그 상태로 바꾸는 문장(자동·관리자 거절, 확정이 닫는 같은 주 후보, 자동 검토의 같은 주 중복, 8일 만료)이 그림을 함께 비우고, 확정본에 남은 그림은 포스터 행과 함께 위 "수집"의 60일 정리로 지워집니다.
  Iris Console 검토 화면(v6.10.0부터)은 상세의 원본 그림으로 이 저장한 그림을 보여 주고, 그림을 저장하지 않은 포스터만 원본 주소의 현재 그림을 보여 줍니다.
  그래서 썸네일이 바뀐 뒤에도 옛 썸네일 후보를 확정하거나 확정본의 주 범위를 고칠 때 화면의 그림과 행 추출에 쓰는 그림이 같습니다.
  주 범위 밖 날짜는 행 경고만 남기고 저장되므로, 고른 주와 그림의 주가 다르면 그 그림의 행이 고른 주의 포스터로 게시됩니다.
  게시를 내리려면 거절합니다.
- 추출: 받은 원본을 추출 모델(`rows.extract`)에 그림과 주 범위, 알려진 이름 목록(아래 번역 이름표와 같은 멤버의 일본어 이름과 별칭, 지시문 끝의 `Known names (reading aid only):` 뒤에 한 줄씩)을 주고, 검색 없이 JSON 스키마 구조화 출력으로 칸마다 날짜, 시작·끝 시각(포스터 표기 그대로이며 심야 표기는 29:59까지), 시간대, 상태(`planned`·`tentative`·`cancelled`·`off`), 원문, 배지를 받습니다.
  이름 목록은 읽기 도움일 뿐이라, 글자를 알아보기 어려운 이름만 목록의 표기로 적고 분명히 다르게 인쇄된 이름은 인쇄된 그대로 옮기게 지시합니다.
  아소비대 포스터의 유닛 약칭 `アソビ隊` 교정과 별명(`つーちゃん`, `biboo`, `Beebs`, `Rissa`) 해석에는 `members`의 해당 별칭이 이 목록에 있어야 합니다.
  응답은 512KiB·100행 이하여야 합니다.
  날짜·시각·상태 형식이 틀리거나, 원문이 비었거나, 원문·시간대·배지에 제어 문자(줄을 나누는 U+2028·U+2029 포함)가 있거나, 저장 상한(원문 1000자, 시간대 40자, 배지 40개·항목 200자)을 넘으면 그 시도를 버립니다.
  시간대가 아래 "시간대 변환"의 표에 없는 행이 하나라도 있어도 그 시도를 버립니다.
  카드는 시간대를 그리지 않고 시각을 JST로 읽으므로 JST로 바꿀 수 없는 행은 저장하지 않습니다.
  시간대는 다른 검증을 모두 통과한 응답에서만 보며, 이 시간대는 포스터에 인쇄된 값이라 다시 뽑아도 같으므로 그 실행은 다시 시도하지 않고 끝냅니다.
  추출은 같은 요청을 3번 동시에 보내고, 실행마다 위 검증과 아래 재시도 계약을 따로 거칩니다.
  성공한 실행이 2개 미만이면 성공한 1개를 쓰지 않고 추출 실패입니다.
  성공한 결과들의 행은 같은 날짜·시작 시각·원문 유사도로 짝지어(검증 하니스 `score.vote`와 같은 방식) 2개 이상의 결과에 있는 행만 남기고, 칸마다 날짜·시작·끝·시간대·상태는 2개 이상의 결과가 같은 값을 쓰며 원문과 배지는 한 쌍으로 고릅니다.
  같은 값인지는 카드가 읽는 뜻으로 봅니다.
  시각은 `9:00`과 `09:00`을 같게 보고, 시간대는 같은 지역이나 같은 시차를 뜻하는 표기(빈 값과 `JST`, `PT`·`PST`·`PDT`, `WIB`와 `UTC+7` 등, 대소문자·앞뒤 공백 무시)를 같게 보며, 원문은 NFKC 정규화·대소문자 접기 뒤 글자와 숫자만, 배지는 NFKC 정규화·대소문자 접기·공백 정리와 앞뒤 `#` 제거 뒤 순서와 관계없이 비교합니다.
  저장하는 값은 다수 쪽 결과의 원래 표기입니다.
  시간대는 다수 쪽 안에서 가장 많이 나온 표기를, 동률이면 바꾸지 않는 표기(빈 값·`JST`)를 저장하므로, 한 실행만 `KST`나 `UTC+9`라고 적은 JST 포스터는 바꾼 행이 되지 않습니다.
  상태가 방송 있음(`planned`·`tentative`)과 없음(`cancelled`·`off`)으로 갈린 칸은 다수결과 관계없이 카드가 단정하지 않도록 `tentative`로 저장합니다.
  같은 쪽 안에서만 갈리면 다수결 값이고, 다수가 없으면 `tentative`(있음 쪽)나 `off`(없음 쪽)입니다.
  성공한 결과 가운데 2개 이상이 빈 `rows`이면 일정 칸이 없는 그림(`no_rows`)이고, 그렇지 않은데 결과들이 같은 행을 하나도 함께 갖지 않으면 추출 실패입니다.
  모든 결과가 같으면 저장하는 행은 한 번 추출한 결과와 같습니다.
  추출의 Vertex 호출 수와 비용은 한 번 추출할 때의 3배입니다.
- 번역: 번역 모델(`rows.translate`)이 추출 행, 포스터 주인, 이름표(일본어·한국어 이름이 모두 있는 현역 홀로라이브 멤버, 일본어 이름과 별칭 → 한국어 이름 / 짧은 한국어 이름), `glossary`, 같은 주를 덮는 다른 확정본이 먼저 정한 표기를 받아 행마다 제목, 함께하는 사람, 장소, 태그, 메모, 새로 정한 표기(`terms`), 포스터가 정하지 않은 점(`doubt_ko`)을 한국어로 돌려줍니다.
  행 수나 순번이 입력과 다르거나, 제목이 비었거나, 목록 항목·표기가 200자를 넘거나, `terms`가 행마다 40개를 넘거나, 저장 상한(글 1000자, 목록 40개)을 넘으면 그 시도를 버립니다.
  원문·배지·변경 메모에 코드가 붙이는 표지의 여는 쪽(`[update:`, `[badges:`, `[day off`, `[cancelled`, 대소문자 무시)이 들어 있으면 지시문의 그 원문·배지·메모에서 `[`·`]`를 모두 `(`·`)`로 바꿔 표지와 구분합니다.
  닫는 대괄호는 보지 않으므로, 코드가 붙이는 닫는 대괄호를 빌려 표지를 만드는 배지(`EN] [day off`)도 바꿉니다.
  저장하는 원문은 그대로입니다.
  전각 대괄호나 공백이 섞인 꼴(`［day off］`, `[ day off]`)은 표지와 다른 글자라 바꾸지 않습니다.
  경고를 붙인 최종 행에도 저장 검증을 다시 돌려, 통과하지 못하면(경고에 든 제어 문자 등) 그 시도를 버리고 다시 요청합니다.
  지시문(`prompts/translate.txt`, SHA-256 앞 12자리 `06d2d03104db`)은 농담·말장난도 그 말이 조건·재방송·제한 같은 계획 사실을 말하면 그 사실을 해당 칸에 평이한 말로 옮기고 말장난만 빼게 지시합니다.
  시청자에게 가져오거나 준비하거나 보내 달라고 청하는 것과 시청 방법을 청하는 말은 메모(`note_ko`)에 둡니다.
  이름표는 지시문을 검증한 하니스와 같은 78명·같은 표기입니다.
  이름표와 추출의 이름 목록에 들어가는 멤버 값(일본어·로마자·한국어 이름, 별칭)은 제어 문자나 구분자(` → `) 검사 없이 지시문에 그대로 넣습니다.
  이 값은 인증된 관리자 입력과 migration만 쓴다는 전제이며, 줄바꿈이나 ` → `가 든 값은 지시문에 가짜 줄이나 대응을 만듭니다.
- 포스터 행 번역과 변경 재번역 모두 모델 응답의 `with_ko`·`tags_ko`에서 빈 문자열과 공백만 든 항목을 버립니다.
  남은 항목의 내용과 순서는 그대로입니다.
  목록의 `null` 항목이나 제어 문자만 든 항목, 빈 제목, 행 수·순번 불일치는 여전히 거부합니다.
  글자와 제어 문자가 섞인 항목은 이전과 같이 이 검사의 대상이 아닙니다.
- 경고: `crates/schedule-poster/src/check.rs`의 `RowChecker`·`extract_warnings`가 행마다 구조 검사(주 범위 밖 날짜, 휴방인데 시각이 있음, 원문에 남은 시각, 일본어 잔존, 숫자 누락, 제목에 든 참가 표지, 이름표에 없는 표기 등)를 해 `warnings`에 남깁니다.
  경고는 저장을 막지 않으며 행마다 40개까지 남기고 넘치면 마지막 칸에 생략한 개수를 적습니다.
  새로 정한 표기 가운데 원문이 행 원문에 없거나 한국어 표기가 번역 결과에 쓰이지 않은 것은 경고만 남기고 `terms`에 저장하지 않으므로, 같은 주 다른 포스터의 번역에 먼저 정한 표기로 넘어가지 않습니다.
  추출 실행 사이의 불일치도 경고입니다: `E6 실행 간 방송 유무 불일치`(상태를 `tentative`로 둔 칸), `E7 실행 간 값 불일치`(날짜·시작·끝·시간대나 원문·배지 쌍에 2개 이상 같은 값이 없어 한 결과의 값을 쓴 칸. 원문·배지는 실행마다 앞 120자를 보임), `E8 일부 실행에만 있는 행`(남긴 행), `E9 일부 실행에만 있어 뺀 행`(뺀 행의 날짜·시각·원문 앞 120자를 같은 날짜의 첫 행, 없으면 그 앞 행에 붙임), `E10 실행 간 시간대 불일치`(시각 있는 칸을 짝지은 실행들이 다른 시간대로 읽은 칸. 날짜·시작이 서로 다른 시간대의 실행에서 올 수 있어 `planned`를 `tentative`로 둠).
  경고는 `schedule_poster_rows.warnings`에 저장되어 관리 API 칸 읽기(`GET /api/holo/schedule-posters/{id}/rows`의 `warnings`)로 볼 수 있고, `!스케쥴` 카드에는 나오지 않으며, 로그에는 행별 개수(`row_warnings`)만 남습니다.
  `tentative`로 둔 칸의 사유도 이 응답으로 봅니다.
  남은 한계(용납 안 되는 등급): 사람도 판단이 갈릴 수 있는 칸(어두운 휴방 칸에 방송 여부를 열어 두는 글이 적힌 칸, 화살표로 두 날을 이은 한 방송 등)에서는 세 실행이 거의 늘 같은 답을 내므로, 그 답이 틀렸다면 불일치 경고 없이 카드에 나갑니다.
- 시간대 변환: 추출 경고와 번역은 포스터의 현지 날짜·시각으로 하고(검증 하니스와 같은 입력이며 JST 포스터의 입력과 결과는 바뀌지 않습니다), 번역까지 끝난 행을 저장 직전에 JST로 바꿉니다.
  시각 있는 칸의 빈 시간대는 포스터가 시간대를 적지 않은 것이라 JST로 읽습니다.
  시각 없는 칸(휴방·시간 미정)의 빈 시간대는 추출 지시문이 비우게 하므로, 시각 있는 칸 다수가 쓰는 시간대(동률이면 JST)로 읽어 EN·ID 포스터의 휴방 칸도 바꾼 행이 됩니다.
  시간대 표(대소문자·앞뒤 공백 무시)는 다음과 같습니다.
  빈 값과 `JST`는 바꾸지 않습니다.
  `KST`는 시차가 같아 날짜·시각을 그대로 두되 바꾼 행으로 표시합니다.
  고정 시차는 `UTC`, `GMT`, `UTC±H`·`GMT±H`·`UTC±H:MM`·`GMT±H:MM`(±14시간 이내), `WIB`(+7), `WITA`(+8), `WIT`(+9), `SGT`(+8), `PHT`(+8), `HKT`(+8)입니다.
  지역 시간대는 그날의 서머타임을 따르며, 포스터가 여름에 표준시 표기를 써도 멤버의 현지 시각을 뜻하므로 표준·일광 표기를 모두 지역으로 읽습니다: `PT`·`PST`·`PDT`(America/Los_Angeles), `MT`·`MST`·`MDT`(America/Denver), `CT`·`CST`·`CDT`(America/Chicago), `ET`·`EST`·`EDT`(America/New_York), `CET`·`CEST`(Europe/Berlin), `BST`(Europe/London), `AET`·`AEST`·`AEDT`(Australia/Sydney).
  시간대 데이터는 hololive-api 실행 파일에 넣은 `jiff`의 번들 tz 데이터베이스(`tzdb-bundle-always`)로도 읽습니다.
  현지 날짜와 시각(심야 표기 29:59까지는 날짜를 넘겨 해석)을 그 시간대의 순간으로 바꾼 뒤 JST 날짜와 시각으로 적고, JST 00:00~05:59는 일본 포스터처럼 전날 24:00~29:59로 적습니다(예: 2026-11-03 19:00 PDT는 11-04 12:00, 2026-11-03 23:30 WIB는 11-03 25:30).
  끝 시각은 바꾼 시작의 날짜 기준으로 같은 방식으로 적고, 29:59를 넘거나 시작보다 이르거나 시작 시각이 없으면 비웁니다.
  시작 시각이 없는 행(휴방·시간 미정)은 같은 포스터에서 시작 시각이 있는 바꾼 행들의 날짜 이동(JST 날짜 − 현지 날짜) 가운데 가장 흔한 값만큼 옮기고, 동률이거나 그런 행이 없으면 그날 현지 20:00을 바꿨을 때의 날짜 이동을 씁니다.
  서머타임 경계의 없는 시각·겹친 시각은 `crates/schedule-poster/src/zone.rs`의 `Zone::instant`가 오프셋을 한 번 되짚어 정한 값을 따릅니다.
  바꾼 행은 `tz`를 `JST`로, `source_zone`(40자 이하)을 포스터에 적힌 시간대로 저장하고, 바꾸지 않은 행의 `source_zone`은 빈 값입니다.
  바꾼 행이 있는 포스터는 주 범위를 -1·0·+1일 밀었을 때 JST 날짜가 그 안에 드는 행이 가장 많은 값을 `schedule_posters.rows_day_shift`로 정하고(동률이면 시작 시각 있는 바꾼 행들의 가장 흔한 날짜 이동, 그다음 0, +1, -1 순. 바꾼 칸이 모두 하루 밀린 주가 밀지 않은 창에도 들어가면 창을 밀어야 경계일에 앞 주 포스터의 밀린 칸이 보이기 때문입니다), 바꾼 행이 없으면 0입니다.
- 저장: 성공하면 그 포스터의 행 묶음 전체를 새 묶음으로 바꾸고 `rows_status=succeeded`, `rows_extracted_at`, `rows_day_shift`를 한 트랜잭션에서 기록합니다.
  실패하면 `rows_status=failed`와 `rows_error`를 기록하고 이전 묶음과 이전 `rows_day_shift`는 그대로 둡니다.
  거절·주 범위 수정으로 행 묶음을 지우면 `rows_day_shift`도 0으로 돌립니다.
  `rows_error`는 `source_unavailable`(그림을 저장하지 않은 포스터의 원본을 받지 못했거나, 그런 썸네일의 그림이 수집 때와 다름), `extraction_failed`, `translation_failed`(포스터 주인이 멤버 목록에 없거나 일본어·한국어 이름이 비어 있는 경우 포함), `no_rows`(일정 칸이 없는 그림), `unsupported_zone`(성공한 추출 실행이 2개 미만이고, 실패한 실행 가운데 시간대 표에 없는 시간대의 행으로 끝난 것이 있음)입니다.
  추출하는 사이 거절·주 범위 수정·다시 뽑기 예약이 있었으면(`rows_revision`이 달라짐) 결과를 기록하지 않습니다.
- 다시 뽑기: 관리 API `POST /api/holo/schedule-posters/{id}/rows`(본문 `{"expectedRevision":"<revision>"}`, 거절과 같은 schema)가 일정표 행만 다시 뽑게 예약합니다.
  확정본이고 행 추출이 `succeeded`·`failed`이며 민 주 범위가 끝나지 않았을(`week_end + rows_day_shift`가 JST 오늘 이후) 때만 받고, 아니면 409 `invalid_state`, revision이 다르면 409 `revision_conflict`, 포스터가 없으면 404입니다.
  `rows_status=pending`, 빈 `rows_error`, `rows_revision`만 바꾸고 revision·행 묶음·`rows_extracted_at`은 그대로이므로, 응답 revision은 요청과 같고 새 묶음이 저장될 때까지 이전 묶음을 게시합니다.
  포스터 응답(목록·상세 공용)의 `rowsStatus`, `rowsError`(실패가 아니면 빈 문자열), `rowsExtractedAt`(저장한 적이 없으면 null), `rowsCount`로 행 추출 상태를 봅니다.
  네 필드는 확정본에서만 뜻이 있습니다.
  주 범위를 고치면 틀린 날짜를 보여 주지 않도록 행 묶음을 지우고 다시 추출하고, 거절하면 행 묶음을 지웁니다.
- 칸 읽기: 관리 API `GET /api/holo/schedule-posters/{id}/rows`는 그 포스터의 행 묶음에 반영 변경([일정 변경 감지](schedule-poster-changes.md#게시와-관리)의 게시 규칙)을 적용한 칸을 `!스케쥴` 카드와 같은 순서로 돌려주고, 칸마다 원래 행 번호나 칸을 더한 글, 최종 날짜·시각·상태, 한국어 칸, `doubtKo`, 행 경고 `warnings`, 포스터 값과 달라졌는지(`timeChanged`, `origDay`, `origStart`), 주 밖으로 옮긴 날짜(`movedTo`), 반영한 변경(`steps`)을 줍니다.
  오늘(JST)을 `today`로, 게시 범위(`publishStart`·`publishEnd`, 주 범위를 `rows_day_shift`만큼 민 범위)와 `!스케쥴`이 오늘 이 포스터를 보여 주는지(`publishedToday`)와 오늘 같은 멤버로 게시되는 확정본(`todayPosterId`)을 함께 주며, 게시 대상은 아래 "표시"와 같은 쿼리 조각(`crates/api-shared/src/scheduleposter/queries/published_poster.sql`)이 정하므로 다가오는 주로 대체된 포스터는 게시 범위에 오늘이 들지 않아도 `publishedToday`가 true입니다.
  포스터·게시 대상·행·변경은 한 읽기 전용 snapshot에서 읽습니다.
  재추출을 기다리거나 실패해도 이전 묶음을 보여 주고, 확정본이 아니면 칸이 비고 게시 범위(`publishStart`·`publishEnd`)가 null이며, 확정본이어도 묶음을 저장한 적이 없으면 칸이 비고 `rowsExtractedAt`·`updatedAt`이 null입니다.
  주를 고친 직후에는 묶음이 지워져 칸이 비고 `publishedToday`가 false입니다.
  포스터가 없으면 404, id가 잘못되면 400이며 조회 전용 Console 계정도 읽을 수 있습니다.
- 칸 윤문: 관리 API `POST /api/holo/schedule-posters/{id}/rows/polish`(본문 `expectedUpdatedAt`, `ordinal`, `titleKo`, 선택 `withKo`·`placeKo`·`tagsKo`·`noteKo`)와 `POST /api/holo/schedule-posters/{id}/changes/polish`(`ordinal` 대신 칸의 `addedPostId`·`addedItem`을 `postId`·`item`으로)가 칸 하나의 한국어 다섯 칸을 관리자가 고친 값으로 바꿉니다.
  앞은 포스터 행에서 온 칸, 뒤는 글이 더한 칸입니다.
  값은 앞뒤 공백을 뺀 뒤 그 칸의 한국어를 마지막으로 정한 곳에 씁니다.
  글이 한국어를 정한 칸(재번역한 변경, 휴방으로 바꾼 변경, 더한 칸)이면 그 변경(`schedule_poster_changes`)에, 아니면 포스터 행(`schedule_poster_rows`)에 씁니다.
  그래서 글을 철회하면 포스터 행의 한국어로 돌아가고, 뒤에 온 글이 내용을 바꾸면 그 글의 번역이 보입니다.
  쓴 행이나 변경은 `edited_at`을 채우고, `doubt_ko`와 `warnings`를 비우며, `terms`는 고친 글에 한국어 표기가 남은 것만 둡니다(남지 않은 표기가 같은 주 다른 포스터의 번역에 먼저 정한 표기로 넘어가지 않게 합니다).
  날짜·시각·상태·원문은 바꾸지 않습니다.
  `expectedUpdatedAt`은 칸 읽기 응답의 `updatedAt`이고, 그 뒤에 일정이 바뀌었거나(초 단위 비교) 칸이 없으면 409 `revision_conflict`, 확정본이 아니거나 행 묶음이 없으면 409 `invalid_state`, 포스터가 없으면 404, 제목이 비었거나 칸이 1000자·목록이 40개를 넘거나 제어 문자가 있으면 400입니다.
  포스터 행을 잠그고 읽으므로 그 사이 새 행 묶음이 저장되지 않습니다.
  칸 읽기 응답은 칸마다 `editedAt`(지금 한국어 칸을 고친 시각, 없으면 null)과 `addedItem`을 주고, `updatedAt`과 카드의 갱신 시각은 윤문 시각도 반영합니다.
  행을 다시 뽑거나(주 범위 수정 포함) 글을 다시 대응하면 새 행으로 바뀌어 윤문한 값은 사라집니다.
- 번역 메모: 관리자가 쓰는 메모 한 건(`schedule_poster_translation_memo`, 4000자)입니다.
  `GET /api/holo/schedule-posters/memo`가 `body`, `revision`, `updatedAt`(저장한 적이 없으면 null)을 돌려주고, `POST /api/holo/schedule-posters/memo`(본문 `expectedRevision`, `body`)가 줄바꿈을 `\n`으로 맞추고 앞뒤 공백을 뺀 본문을 저장해 새 `revision`을 돌려줍니다.
  revision이 다르면 409 `revision_conflict`, 본문이 4000자를 넘거나 줄바꿈 밖의 제어 문자가 있으면 400입니다.
  본문이 있으면 행 번역과 변경 재번역 지시문의 `Earlier renderings` 절 뒤, `Rows` 절 앞에 `Editor notes` 절로 붙습니다(빈 줄은 빼고 줄 순서대로).
  절 머리말은 메모를 맞는 행마다 적용하고 규칙이나 다른 참고 절과 다르면 메모를 따르라고 지시합니다.
  본문이 비면 지시문은 메모가 없던 때와 바이트 단위로 같습니다.
  메모는 저장한 뒤의 번역부터 쓰이고 이미 저장한 행과 변경은 바꾸지 않으므로, 지금 일정표에 반영하려면 다시 뽑습니다.
  메모를 읽지 못하면 같은 주 표기 조회 실패와 같이 모델을 부르지 않고 다음 tick에 다시 합니다.
  `Editor notes` 절은 검증 하니스로 모델 검증을 거친 형식에 들어 있지 않습니다.
- 멤버 목록을 읽지 못하면 그 tick은 추출하지 않습니다.
  저장한 그림의 조회·저장이나 같은 주 표기 조회가 실패한 포스터는 모델을 부르기 전이라 실패를 기록하지 않고 대기 상태로 남아 다음 tick에 처음부터 합니다.
  추출·번역을 마친 뒤 결과(행 묶음이나 실패 사유)의 기록이 실패하면, 그 결과를 프로세스 메모리에 (포스터, `rows_revision`)별로 들고 다음 tick부터 모델을 부르지 않고 기록만 다시 합니다.
  기록이 성공하거나, 대상이 바뀌어 기록되지 않거나, 그 포스터가 대기열에서 빠지면 버립니다.
  프로세스가 다시 뜨면 들고 있던 결과가 없어져 한 번 더 추출합니다.
  기록 재시도에는 횟수 상한이 없고 Error 로그 `Schedule poster task failed`(`task`=`rows`)로 드러납니다.
- 로그와 지표: Info `Schedule poster rows recorded`(`poster_id`, `recorded`, `rows`, 행별 경고 수 `row_warnings`, `doubt_rows`, `terms`), Warn `Schedule poster rows failed`(`poster_id`, `reason`), 응답마다 `Schedule poster model usage`(`stage`=`rows_extract`|`rows_translate`, 추출은 실행마다 남아 포스터당 3번 이상)를 남깁니다.
  기동 로그 `Starting schedule poster service`에 두 단계의 모델과 thinking level이 있습니다.
  지표 `hololive_schedule_poster_rows_total{result}`가 포스터마다 결과를 셉니다: `succeeded`, `failed`(실패 사유를 기록함), `stale`(대상이 바뀌어 기록하지 않음), `store_error`(저장한 그림의 조회·저장, 같은 주 표기 조회나 결과 기록의 저장소 오류), `paused`(모델 서비스 실패로 기록하지 않고 멈춤).
  대기열 조회 실패는 포스터 단위가 아니라 세지 않습니다.

## 표시

`!스케쥴 <멤버>`는 오늘(JST)이 주 범위를 `rows_day_shift`만큼 민 범위에 드는 확정본 가운데 일정표 행이 저장된 것(`rows_extracted_at` 있음)을 하나 골라, 멤버별 테마의 주간 일정 카드(2880×3840 PNG)로 그려 보냅니다.
그 가운데 (밀지 않은) 주 시작일이 늦은 것을, 같으면 늦게 올린 것을 고르므로 같은 주의 수정본은 하루 밀기 값과 관계없이 이전 확정본보다 앞섭니다.
가장 최근 확정본의 행이 아직 없거나 추출에 실패했으면 그날을 덮는 이전 확정본의 행을 씁니다.
오늘을 덮는 행 있는 확정본이 없을 때만, 민 시작일이 내일부터 7일 뒤 사이인 행 있는 확정본 가운데 (밀지 않은) 주 시작일이 가장 이른 것을, 같으면 늦게 올린 것을 골라 다가오는 주 카드를 보냅니다.
그래서 주 마지막 날에 다음 주 포스터가 올라왔는데 이번 주 포스터에 행이 없거나 포스터가 없을 때, 그리고 하루 민 확정본과 밀지 않은 확정본이 이어지는 경계일(예: 이번 주 확정본만 +1이면 이번 주 첫날)에도 카드를 보냅니다.
둘 다 없으면 행이 없을 때와 같은 안내를 보냅니다.

- 행이 없으면 "없음" 안내 문구(SQLite 게시본의 `misc/schedule_poster_not_found`, 기본 `이번 주 일정표가 아직 없습니다.`)를 보냅니다.
  확정 직후 추출이 끝나기 전(보통 1~2분)과 첫 추출이 실패한 동안이 여기에 해당합니다.
  조회 실패면 오류 문구를 보냅니다.
  멤버 조회·렌더·발송 실패는 텍스트로 대신 보내지 않고 명령 오류로 올려 공통 오류 응답이 나갑니다.
- 카드: 7일을 항상 그리고, 헤더에 멤버 이름과 주 범위(`rows_day_shift`만큼 민 범위, 7일 칸도 같음), 우하단에 행을 저장한 시각과 반영한 변경([일정 변경 감지](schedule-poster-changes.md))을 기록한 시각 가운데 늦은 것(JST)을 적습니다.
  그 범위 밖의 행은 그리지 않습니다.
  다만 JST로 바꾼 행(`source_zone` 있음)이 범위에서 이틀 안이면 가까운 끝 칸(첫 칸이나 마지막 칸)에 원래 날짜 순서로 넣고 시각 앞에 그 행의 JST 요일을 붙입니다(`월 10:00`).
  변환과 창 이동이 각각 하루씩 밀 수 있기 때문이며, 더 먼 행은 요일이 끝 칸과 겹쳐 그날 일정으로 읽히므로 그리지 않습니다.
  시작 시각이 없는 행과 휴방은 요일을 붙일 시각이 없어 다른 날 칸에서 그날 일정으로 읽히므로 끝 칸에 넣지 않습니다.
  하루 건수를 접지 않고 모든 행을 그립니다.
  판형에 들어가지 않으면 글자 배율을 0.46까지 줄이고, 그래도 넘치면 제목을 한 줄로 줄인 압축 배치로 0.16까지 줄입니다.
  7일 모두 하루 10건(긴 제목·출연자·장소·태그 포함)까지는 모든 템플릿이 판형 안에 들어가는 것을 테스트로 확인하며, 그보다 훨씬 많은 주는 가장 작은 배율에서도 칸 밖으로 넘칠 수 있습니다.
  카드 글꼴에 없는 글자(이모지 등)는 빼고 그립니다.
  주 안의 행이 시각·상태 형식에 맞지 않으면 카드를 그리지 않고 명령 오류로 올립니다.
- 시안: 쿄코·소피아·메라·츠즈리·코요리의 카드는 요청마다 기존 테마(`original`)와 추가 포스터 시안(쿄코 `polished-light`·`polished-dark`, 소피아 `pastel-orbit`·`deep-space-hud`·`cyber-science-pop`, 메라 `aqua-matsuri`·`hikeshi-night`·`dual-tone-shrine`, 츠즈리 `postage-diary`·`airmail-envelope`·`royal-post-uniform`, 코요리 `asakoyo-morning`·`editorial-pink`·`dream-spark`·`labcoat-editorial`·`lab-chalkboard`) 가운데 하나를 무작위로 고르되, 같은 멤버에게 직전에 고른 시안은 빼고 고릅니다.
  직전 시안은 프로세스 메모리에만 두므로 재시작하거나 다른 인스턴스가 응답하면 이어지지 않습니다.
  그 외 멤버는 한 가지 디자인만 씁니다.
- 프로필 사진은 달력과 같은 적재 경로·보안 검사·15초 예산으로 받고, 받지 못하면 테마 색으로 채웁니다. 렌더 결과의 보관과 다시 그리는 조건은 [이미지 렌더링](image-rendering.md#결과-캐시)을 따릅니다.
- 수집 일정: 수집 주(월~일) 전체를 덮는 확정 공식 포스터(`source <> 'collected'`, `rows_extracted_at` 있음, `rows_day_shift`를 더한 범위)가 없는 주에도 지정 5멤버(아소비대 4명: 츠즈리·쿄코·소피아·메라 + 코요리)는 `schedule-poster-collected` 태스크(기동 20초 뒤, 1분 주기)가 기존 수집 방송(`youtube_live_sessions`, `youtube_schedule_items`, `youtube_video_availability`, `youtube_videos`, `youtube_broadcast_type_decisions`의 `confidence >= 0.3` 판정, `youtube_live_reconciliation_heads`)과 같은 주 다른 멤버 공식 확정 포스터의 합방 언급을 모아 `schedule_posters`(`source='collected'`, `post_url='수집 일정'`, `id`는 `collected:<채널 ID>:<월요일>:<일요일>` sha256 앞 60비트+1)와 `schedule_poster_rows`에 저장합니다.
  타 멤버 공식 포스터에서 가져온 합방은 이미 번역된 한국어 행을 그대로 쓰고, 수집된 YouTube 방송 행은 공식 포스터와 같은 번역 파이프라인(`rows.translate`, `prompts/translate.txt`, 이름표, `glossary`, 공식 포스터의 같은 주 `week_terms`, `translation_memo`, `RowChecker`)으로 증분 번역합니다(변경 없는 행과 관리자 `edited_at` 윤문은 재사용하고 신규·변경 행만 번역).
  수집 방송 행의 시각은 예정 시각이 실제 시작과 5분 이내이고 JST 날짜가 같으면 예정 시각, 아니면 실제 시작 시각(시작 전이면 예정 시각)입니다.
  Holodex 주제(`topic_id`, `_`는 공백)가 제목에 앞뒤가 영숫자가 아닌 로마자 단어로 들어 있으면(대소문자 무시) 제목에 쓰인 그 표기를 번역 입력 배지(`[badges: …]`, 멤버십 한정 배지 뒤)로 넘겨 작품 이름임을 알리며, 배지나 원문이 바뀐 행은 다음 주기에 다시 번역합니다.
  Free Chat(`topic_id=FreeChat` 및 상설 대기방 키워드), Shorts(`is_short=true`), 프리미어 공개(`is_premiere=true`), 시작 기록이 없는 `PUBLIC_UNAVAILABLE`, `CANCELLED_BEFORE_LIVE` 및 미시작 소실 종료 방송(`SCOPED_ABSENCE`·`UNRESOLVABLE_VIDEO`), 시작 예정 시각이 2시간 이상 지난 미시작 대기방, 3분 미만 테스트 종료 방송은 제외하고, 타 채널 게스트·타 멤버 포스터 역참조는 고유 참여자(외부 게스트 포함) 8명 이하 소규모 합방만 포함합니다.
  같은 합방의 다중 시점(멀티 POV) 수집 방송과 타 멤버 포스터 역참조는 1건으로 합치며(본인 시점·검수된 한국어 제목 우선), 시작 차이가 5분 이내면 출연자 일부·송출 채널이 달라도 같은 합방으로 보고, 한쪽 방송이 다른 쪽 시작 전에 끝났거나 두 수집 방송의 Holodex 주제가 모두 있고 서로 다르면(대소문자 무시) 같은 합방으로 보지 않으며, 한 멤버 포스터의 서로 다른 칸은 합치지 않고 다른 멤버 포스터끼리는 5분 이내이거나 30분 이내에 서로의 포스터 주인을 출연자로 적었을 때만 합치고, `CANCELLED_BEFORE_LIVE`가 유일한 송출 채널이고 포스터보다 나중에 관측됐으면 그 포스터 일정도 뺍니다.
  `source='collected'` 행은 공식 포스터 후보 수집·자동 검토·이미지 행 추출(`pending_rows`)·변경 감지(`changes_loop`)·알림(`schedule_poster_notices`)·타 멤버 `other_published_schedules`·`week_terms`에서 제외되며, 수집 주 전체를 덮는 공식 포스터의 행 추출이 기록되면 같은 트랜잭션에서 자동으로 `expired` 처리됩니다.
  일부 날만 덮는 공식 포스터는 수집 포스터를 남기며, 두 포스터가 함께 걸치는 날에는 공식 포스터를 게시합니다.
  번역에 실패한 묶음은 반씩 나눠 다시 번역해(주기당 12회까지) 실패한 행만 10분부터 늘어나는 대기 뒤 다시 시도합니다.
  번역한 행은 저장할 때까지 프로세스 메모리에 들고 있으므로, 저장이 실패하면 다음 주기에 번역 모델을 다시 부르지 않고 저장만 다시 합니다(원문이나 배지가 바뀐 행과 그 사이 `rows_revision`이 오른 포스터는 다시 번역하고, 재시작하면 한 번 더 번역).
  관리자가 거절(`reject`)한 주의 수집 포스터는 재생성하지 않고, 다시 뽑기(`request_rows`)를 누르면 다음 주기에 수집 방송 행 전체를 재번역하며, 주 범위 수정(`update_week`)은 `invalid_state`로 거부합니다.
  봇 조회(`!스케쥴`), 텍스트 대체, 카드 렌더링(`provisional=true` → 하단 `수집 일정 · YYYY.MM.DD HH:MM`), 메모리·Valkey 캐시(`bot:schedule:card:v12:…`), 사전 렌더링(`Prerenderer`)은 공식 포스터와 같은 `PublishedSchedule` 단일 경로를 사용합니다.
- 요청은 라이브·방송 이력과 따로 사용자당 1분 10회, 방당 1분 40회로 제한하며, 초과하면 제한 안내를 보내고 Valkey 판정에 실패하면 명령을 실행하지 않습니다.
  `!일정`(Holodex 일정)과는 다른 명령이며 Iris `commandRoutePrefixes.hololive`에 `!스케쥴`이 있어야 전달됩니다.
- 그룹(`!스케쥴 아소비`)은 [그룹 조회](hololive-api.md#그룹-조회)대로 멤버를 고르고, 포스터가 있는 멤버의 카드를 모두 그린 뒤 멤버 ID 순으로 한 앨범에 담아 보냅니다.
  앨범 한도(8장·합계 30 MiB)를 넘으면 멤버 단위로 앨범을 나누고, 텍스트 파일로 대신하는 멤버의 일정은 `schedule.txt` 하나로 모아 앨범 뒤에 보냅니다.
  카드 하나라도 그리지 못하면 아무것도 보내지 않고 명령 오류로 끝나며, 명령을 다시 실행하지 않습니다.

## FxTwitter 목록 재조회 예외 계약

2026년 12월 12일 운영 수집에서 재조회 조건을 충족한 5건 중 4건이 복구됐지만, 같은 계정의 뒤쪽 페이지에서 다시 HTTP 500이 발생해 수집이 중단되기도 했습니다.
12월 13일에도 답글 포함 첫 페이지가 HTTP 500을 반환한 뒤 같은 요청에 성공했습니다.
관련 장애는 [FxEmbed #2850](https://github.com/FxEmbed/FxEmbed/issues/2850)에서 추적합니다.

| 항목 | 계약 |
|---|---|
| 대상 | 일정 포스터 후보와 변경 글을 읽는 `GET /2/profile/id:<id>/statuses?with_replies=1` 요청에만 적용합니다. HTTP 500에 `Retry-After` 헤더가 없을 때만 같은 커서로 재조회합니다. 다른 상태 코드, 연결·디코딩 오류, 이미지 조회, 모델 호출과 발송은 대상에서 제외합니다. |
| 한도 | 후보 수집과 변경 감지는 각각 한 주기에 계정당 최대 5회, 페이지당 최대 2회 재시도합니다. 연속 오류가 발생한 직후에 시도를 모두 소진하지 않도록 첫 재시도 전에는 2.5초 이상 4초 미만, 두 번째는 5초 이상 6.5초 미만을 무작위로 기다립니다. 최초 요청부터 대기와 재시도를 모두 합쳐 페이지당 30초를 넘기지 않습니다. 후보 수집과 변경 감지 모두 서로 다른 페이지를 20개까지만 읽습니다. |
| 종단 | 계정의 재시도 한도를 다 쓴 뒤에도 다음 페이지의 최초 요청은 보냅니다. 제한 시간이 지나거나 더 이상 재시도할 수 없는 오류가 발생하면 해당 계정의 이번 수집을 중단합니다. 읽은 글은 저장하고 변경 감지의 마지막 완전 수집 지점은 유지합니다. 다음 주기에 후보는 기존 8일 범위, 변경 글은 기존 완료 지점을 기준으로 다시 읽습니다. |
| 중복 조회 | 같은 프로세스에서 후보 수집과 변경 감지가 같은 계정·커서의 페이지를 동시에 읽을 때만 먼저 시작한 쪽의 결과를 함께 씁니다. 재조회 대기 중에도 합류할 수 있습니다. 먼저 시작한 쪽만 자기 한도에서 재조회하며, 기다리는 쪽은 자기 한도를 쓰지 않고 실패해도 추가로 요청하지 않습니다. 먼저 시작한 쪽이 취소되면 기다리던 쪽도 불완전 수집으로 끝납니다. 성공·실패·취소 직후 결과를 버리므로 조금 뒤에 시작한 조회나 다른 인스턴스의 조회는 줄지 않습니다. |
| 관측 | `hololive_schedule_poster_x_pages_total{channel_id,result}`는 실제 페이지 요청을 성공(`succeeded`), 실패(`failed`), 요청 도중 취소(`cancelled`)로 나눠 한 번씩만 셉니다. `hololive_schedule_poster_x_attempts_total{task,result}`는 같은 시도를 요청한 작업별로 셉니다. 재조회 대기 중 취소하거나 다른 작업의 결과를 기다리다 취소하면 두 지표 모두 늘지 않습니다. `task`는 후보 수집(`collect`) 또는 변경 감지(`changes`)입니다. `Schedule poster timeline page eligible for retry`는 재조회 조건 충족을, `Schedule poster timeline page recovered after retry`는 그 페이지의 복구를 뜻합니다. |
| 담당 및 재검토 | `hololive-api`의 일정 포스터 수집기가 관리합니다. FxTwitter가 장애 해소를 공지하거나 30일 동안 해당 경고가 없으면 재조회 제거 여부를 검토합니다. |

X 수집 대상이 있으면 `hololive_schedule_poster_x_counter_start_timestamp_seconds`에 페이지 계수기를 초기화한 시각을 함께 내보냅니다. 프로세스 시작 시각을 읽지 못해도 수집 재시작 전후의 건수를 구분할 수 있습니다.
`hololive_schedule_poster_x_page_episodes_total{channel_id,result}`는 재조회를 마친 뒤 페이지마다 최종 결과만 한 번 셉니다. 재조회로 복구하면 성공(`succeeded`), 끝내 받지 못하면 실패(`failed`)입니다. 다른 작업의 결과를 기다린 쪽과 취소된 조회는 세지 않습니다.
X 수집 정체 경고는 최근 1시간 또는 3시간 동안 같은 채널에서 페이지 조회가 두 번 이상 실패하고 한 번도 성공하지 않은 상태가 15분간 이어질 때 울립니다. 페이지 요청 실패율은 계속 `x_pages_total`의 실제 시도 중 취소를 뺀 값으로 계산합니다.

`hololive_schedule_poster_x_scans_total{task,result}`는 저장 전에 각 작업이 계정별로 어디까지 읽었는지 셉니다(`completed`, `max_pages`, `cursor_loop`, `source_error`).
한 요청을 같이 써도 두 작업의 중단 기준과 수집 결과는 따로 계산합니다. 변경 글 저장 뒤의 기존 `hololive_schedule_poster_collection_total`과는 집계 시점이 다릅니다.
`hololive_schedule_poster_x_events_total{task,event}`에서 `joined`는 진행 중인 조회에 합류한 횟수, `cancelled`는 먼저 시작한 작업의 페이지 조회 취소 횟수입니다.
`eligible`은 재조회 조건 충족, `retried`는 실제 재요청, `deadline_skipped`는 시간 부족으로 생략한 재요청, `recovered`는 재조회로 복구한 페이지 수입니다.
`partial`은 한 페이지 이상 읽고도 끝까지 읽지 못한 계정 수집 횟수입니다. 페이지 복구만으로 전체 범위를 읽었거나 글을 저장했다고 판단할 수 없습니다.

## 일정표 행 추출·번역 재시도 예외 계약

| 항목 | 계약 |
|---|---|
| Trigger | 행 추출 대기 포스터 하나의 단계 실패입니다. 추출(`rows_extract`)과 번역(`rows_translate`)의 Vertex 호출 실패, 후보 없는 응답, 512KiB를 넘거나 해석할 수 없거나 `rows` 배열이 없거나 100행을 넘는 응답, 위 "일정표 행"의 추출·번역 검증 실패가 해당합니다. Vertex가 요청 자체를 거절한 오류(HTTP 400·401·403·404)와 시간대 표에 없는 시간대의 행이 있는 추출 응답은 다시 보내도 같으므로 재시도하지 않습니다. 그림을 저장하지 않은 포스터의 원본 받기 실패, 포스터 주인 없음, 빈 `rows` 배열(일정 칸 없음)은 재시도 없이 종단입니다. |
| 한도 | 추출은 같은 요청을 3번 동시에 보내고 실행마다 최대 10번, 번역은 최대 10번 시도합니다. 번역을 다시 시도할 때 추출은 다시 하지 않습니다. 재시도 전 대기는 5초에서 시작해 두 배씩 늘고(각각 0~2초 jitter를 더함) 1분을 넘지 않습니다. genai SDK 자체 재시도는 1회로 고정합니다. 요청 하나의 상한은 단계별 `timeout_seconds`(추출 기본 900초, 번역 기본 180초)이고, 추출 단계의 상한은 2×추출 `timeout_seconds` + 150초(기본값으로 32분 30초), 번역 단계의 상한은 2×번역 `timeout_seconds` + 150초(기본값으로 8분 30초)이고, 포스터 하나의 상한은 둘의 합(기본값으로 41분)입니다. 각 단계에서 요청 하나가 시간 제한을 다 쓰고 한 번 더 보내도 끝나는 크기입니다. 추출 단계 상한이 지나면 아직 끝나지 않은 추출 실행을 끊고 그때까지 성공한 실행들로 정하므로, 늦은 실행 하나가 번역 몫을 쓰지 않습니다. 모든 호출이 실패하는 최악의 경우 포스터 하나가 추출 30번, 번역 10번을 씁니다. 세 실행이 모두 첫 응답부터 시간대 표에 없는 시간대를 돌려주면 추출 3번으로 `unsupported_zone`이 됩니다. |
| 종단 | 성공한 추출 실행이 2개 미만이거나(실행마다 10번 모두 실패, 재시도하지 않는 오류, 상한 초과), 번역이 10번 모두 실패하거나 재시도하지 않는 오류가 나거나, 포스터 상한을 넘기면 `rows_status=failed`와 `rows_error`(위 사유)를 기록하고 이전 행 묶음을 그대로 둡니다. 검증을 통과하지 못한 행은 저장하지 않습니다. 다시 시도하려면 관리자가 행만 다시 뽑기(`POST /api/holo/schedule-posters/{id}/rows`)를 예약합니다. 실패 사유는 포스터 응답의 `rowsStatus`·`rowsError`로 봅니다. 모델 서비스 실패(HTTP 401·403·404·429·503, Vertex에 닿기 전의 실패)로 끝난 추출·번역은 실패로 기록하지 않고 대기 상태로 두며, 그 tick의 남은 포스터를 멈추고 다음 tick에 그 포스터를 처음부터 다시 합니다. HTTP 400은 그 포스터의 그림이나 입력 때문일 수 있으므로 멈추지 않고 실패로 기록합니다. 추출 실행마다 실패 이유가 다르면, HTTP 400과 시간대 표에 없는 시간대가 없고 모델 서비스 실패가 하나라도 있을 때 대기 상태로 둡니다. 저장소 오류는 실패로 기록하지 않고 대기 상태로 두며 이 재시도 한도와 별개입니다. 모델 호출을 마친 뒤의 기록 실패는 결과를 프로세스 메모리에 들고 기록만 다시 하므로 모델을 다시 부르지 않습니다(재시작하면 한 번 더 추출). |
| Telemetry | 재시도 직전 Warn 로그 `Schedule poster translation attempt failed, will retry`(`poster_id`, `stage`=`rows_extract`|`rows_translate`, `attempt`), 종단 Warn 로그 `Schedule poster rows failed`(`poster_id`, `reason`), 성공 Info 로그 `Schedule poster rows recorded`, 멈춤 Warn 로그 `Schedule poster rows paused`(`poster_id`, `error`), 지표 `hololive_schedule_poster_rows_total{result}`(`succeeded`, `failed`, `stale`, `store_error`, `paused`)입니다. |
| Owner | `hololive-api` admin plane의 일정 포스터 서비스(`crates/schedule-poster/src`) |
| 제거 조건 | 90일 동안 재시도 뒤 같은 포스터가 `Schedule poster rows recorded`로 끝난 기록이 없으면 재시도를 지웁니다. 지우면 일시 장애마다 관리자가 행 다시 뽑기를 눌러야 하므로 그 동작 변경을 CHANGELOG에 남깁니다. |

## 일정 포스터 자동 검토 재판정 예외 계약

- **Trigger**: 자동 검토 중 다시 판정할 수 있는 실패입니다.
  후보 하나의 실패(원본 내려받기 실패, 연결 뒤 응답 시간 초과, Decisions API·기간 읽기의 500 같은 서버 오류, 저장한 그림의 조회·저장과 확정·거절·넘기기의 DB 오류)와, 어느 후보도 판정할 수 없는 Gemini API 실패(이름 확인·연결 실패, HTTP 401·403·404·429·503, 400 가운데 잘못된 키 `API_KEY_INVALID`와 지원하지 않는 지역 `FAILED_PRECONDITION`)가 해당합니다.
  그 밖의 400과 입력 차단·빠진 답·해석할 수 없는 응답은 후보 때문이라 재판정하지 않고 바로 관리자 검토로 넘깁니다.
- **한도**: Decisions는 30초, 기간 읽기는 2분의 상한을 두고 SDK 재시도를 끕니다.
  후보 하나의 실패는 그 후보만 건너뛰고 같은 주기의 다음 후보를 계속 판정하며, 그 후보는 다음 수집 주기(`poll_seconds`, 기본 1시간)에 다시 판정합니다.
  기간 읽기에서 실패한 후보는 다음 주기에 Decisions 요청부터 다시 합니다.
  Gemini API 실패는 그 주기의 남은 후보를 멈춥니다.
  주기마다 후보 20개, 후보마다 Decisions 요청 1번과 기간 읽기 요청 최대 1번입니다.
  후보 하나는 들어온 뒤 6시간까지만 다시 판정하므로, 6시간 안에 판정할 수 있는 양은 주기당 20개에 그 안의 주기 수를 곱한 만큼입니다(기본 1시간이면 약 120개).
  `poll_seconds`를 6시간 이상으로 두면 실패한 후보는 다시 판정되지 않고 다음 주기에 넘어갑니다.
  처음 켤 때는 지난 8일의 커뮤니티 이미지 글이 문구 거름 없이 한꺼번에 들어오므로, 이 양을 넘으면 판정하지 못한 글(일정표가 아닌 글 포함)이 관리자 목록에 쌓입니다.
- **종단**: 수집 주기마다 판정하기 전에, 들어온 지 6시간이 지나도록 판정하지 못한 후보를 실패 이유와 상관없이 모두 관리자 검토로 넘깁니다.
  이 일괄 인계는 그 주기에 불러온 20개 밖의 후보에도 적용됩니다.
  그래서 Gemini API 장애가 6시간을 넘으면 그동안 들어온 후보(일정표가 아닌 이미지 글 포함)가 관리자에게 넘어가고, 장애 동안 진짜 일정표도 최대 6시간과 수집 주기 하나만큼 목록에 보이지 않습니다.
  Console 알림은 주기마다 최신 후보 하나로 묶입니다.
  자동 검토를 끄고 재배포하면 기다리던 후보는 다음 수집 주기에 모두 넘어갑니다.
- **Telemetry**: 그 주기의 Error 로그 `Schedule poster task failed`(`task`=`collect`, `error`에 후보마다 `auto review schedule poster <id>: …`), 바로 넘긴 후보의 Info 로그 `Schedule poster auto reviewed`(`outcome`=`review_requested`, `reason`), 일괄 인계의 Warn 로그 `Schedule poster unreviewed candidates handed over`(`handed_over` 건수, `auto_review`)입니다.
  전용 metric은 없습니다.
- **Owner**: `hololive-api` admin plane의 일정 포스터 서비스(`crates/schedule-poster/src`)
- **제거 조건**: 90일 동안 다시 판정한 후보가 `confirmed`·`rejected`·`duplicate`로 끝난 기록이 없으면 재판정을 지우고 첫 오류에서 관리자 검토로 넘깁니다. 그 동작 변경을 CHANGELOG에 남깁니다.
