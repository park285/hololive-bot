# Contract: kakao.official.images

## Summary

카카오톡 공식 봇 API의 이미지 말풍선(`simpleImage`, `basicCard.thumbnail`)은 바이트 업로드 없이 공개 HTTPS URL만 받고, 카카오 스크래퍼가 그 URL을 가져갑니다. `hololive-api` bot plane은 공식 봇 응답에 넣을 이미지를 내용 해시로 저장하고 short-link listener에서 공개합니다.

## Provider

- Service: `hololive-api` bot plane
- Store: `BOT_DURABLE_STORE_PATH`와 같은 디렉터리의 별도 SQLite 파일 `kakao-official-images.db`의 `bot_official_images` (`hololive/hololive-bot-durability/src/durability/images.rs`, 자체 migration 원장 `official_images/0001_kakao_official_images.sql`). bot durable 저장소의 migration 원장은 바뀌지 않으므로 이 기능 이전 image로 rollback해도 저장소를 열 수 있습니다. `KAKAO_BOT_TOKEN`과 `KAKAO_BOT_IMAGE_BASE_URL`이 모두 있을 때만 열고, 이때만 short-link listener에 `/i/` route를 붙입니다.
- Route owner: `hololive/hololive-api/src/bot/runtime/imagehost.rs`
- URL builder and path parser: `hololive/hololive-api/src/bot/official/images.rs`

## Consumers

- 카카오톡 공식 봇 API의 이미지 스크래퍼
- 공식 봇 방의 카카오톡 클라이언트

## Route

| Field | Value |
|---|---|
| Methods | `GET`, `HEAD` |
| Path | `/i/<sha256 hex 64자 소문자>.<png\|jpg\|gif\|webp>` |
| Origin | `KAKAO_BOT_IMAGE_BASE_URL` (운영 `https://short.holoshi.com`) |
| Success | `200`, 저장한 바이트, 확장자와 같은 `Content-Type`, `Cache-Control: public, max-age=604800, immutable`, `X-Content-Type-Options: nosniff`, `X-Robots-Tag: noindex, noimageindex` |
| 없음·만료·확장자 불일치·형식 오류 | `404`, `Cache-Control: no-store` |
| 저장소 조회 실패·종료 중 | `503`, `Cache-Control: no-store` |

카카오 스크래퍼(`kakaotalk-scrap/`)를 막지 않습니다. 경로는 내용의 SHA-256이라 추측할 수 없고 같은 이미지는 같은 URL을 씁니다.

## 저장과 보관

- 바이트의 시그니처로 PNG·JPEG·GIF·WebP만 받습니다. 다른 바이트는 저장하지 않고 응답 이미지 전송이 실패합니다.
- 같은 이미지를 다시 쓰면 마지막 사용 시각만 갱신합니다.
- 마지막 사용 뒤 7일이 지나면 제공하지 않고, 저장할 때마다 만료 행을 최대 64개씩 지웁니다.

## 응답 구성

| 방 | 이미지 1장 | 이미지 여러 장 |
|---|---|---|
| 그룹채팅(`isChannelChatroom=false`) | `simpleImage` | 이미지마다 `simpleImage` |
| 채널채팅 | `simpleImage` | `basicCard` carousel(최대 10장씩) |

한 응답은 말풍선 3개까지입니다. 넘치면 앞의 3개만 보내고, 마지막이 텍스트면 끝에 `(이하 생략)`을 붙입니다. 그룹채팅은 carousel을 지원하지 않습니다(SDK `validate_for_chatroom`). `KAKAO_BOT_IMAGE_BASE_URL`이 비어 있으면 이미지를 저장하지 않고, 도움말·달력은 텍스트로, 방송 썸네일은 미지원 안내로 답합니다.

## Ingress

`short.holoshi.com`의 공개 Nginx(meta `deploy/holoshi-nginx/host/nginx.conf`)와 중앙 `admin-dashboard-ingress`(`deploy/nginx/admin-dashboard-ingress.conf.template`, `30192`)는 `^/i/[0-9a-f]{64}\.(?:png|jpg|gif|webp)$`와 `더보기` 페이지 `^/(?:live|upcoming|schedule|streams)$`만 `hololive-api` short-link listener(`30101`)로 넘깁니다. 배포 확인은 `SHORTLINK_SMOKE_OFFICIAL_IMAGES=true scripts/deploy/shortlink-smoke.sh`의 `image` 단계가 세 hop 모두 hololive-api의 `404`(`Cache-Control: no-store`)를 받는지와, 같은 조건에서 `/live`·`/upcoming`·`/streams?v=…`가 `200`(`text/html; charset=utf-8`)인지로 봅니다. Nginx 적용과 reload는 별도 승인 작업입니다.

## Tests

- 저장·보관: `image_store_keeps_the_bot_durable_ledger_openable_by_older_releases`, `published_images_expire_seven_days_after_their_last_use`, `reply_buffer_publishes_images_at_content_addressed_urls` (`hololive/hololive-api/src/bot/official/tests.rs`)
- 응답 구성: `group_chat_images_are_simple_images_in_order`, `channel_chat_image_runs_become_one_carousel` (같은 파일)
- Route: `hosted_images_are_served_to_the_kakao_scraper_by_digest_and_type` (`hololive/hololive-api/src/bot/runtime/tests/official_images.rs`)
- 실행: `cargo test -p hololive-api --lib -- bot::official bot::runtime::tests::official_images`

## 실서버 확인

2026-12-10 r1.2.61 그룹채팅 시험(`라이브`·`스케쥴` 포함 멘션 10건)에서 응답 10건이 모두 `handoff_completed`로 끝났습니다. 그중 JPEG 3장을 저장했고, 카카오 스크래퍼(`facebookexternalhit/1.1;kakaotalk-scrap/1.0`)가 응답과 같은 초에 장마다 한 번씩 `/i/<sha256>.jpg`를 받아 갔습니다(`200`). 빈 제목·설명의 `basicCard` carousel(채널채팅)은 아직 확인하지 않았습니다.
