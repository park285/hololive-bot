# App Bootstrap Boundary Guide

`hololive-api` bot plane의 현재 bootstrap·HTTP·runtime 소유 경계입니다.

## 현재 경계 — 2026-10-02

| 경로 (`hololive/hololive-api/` 기준) | 책임 |
|---|---|
| `src/bot/runtime.rs`, `src/bot/runtime/{durable,server,webhook,shortlink,metrics}.rs` | bot 구성 조립(`BotPlane::build`), 시작·종료 순서, durable ingress/reply, runtime 시험(`src/bot/runtime/tests.rs`) |
| `src/bot/runtime.rs`의 `build_inner`·`assemble_plane` | provider·service·서버 구성과 bootstrap helper |
| `src/bot/runtime/server.rs`, `src/bot/runtime/webhook.rs`, `src/bot/runtime/shortlink.rs` | router·middleware·route 및 shortlink handler |

HTTP 서버 시작·종료 helper는 `src/bot/runtime/server.rs`가 소유하며, 실제 runtime이
같은 package의 private helper를 직접 사용합니다. raw HTTP/3의 정상 종료·listener 소실·진행 중 요청 처리 방식을
바꾸는 작업은 별도 행동 변경입니다.

## 현재 자원과 구성 소유권

Bot·admin plane이 빌려 쓰는 공통 서비스(ACL·Holodex·공식 일정) 생성은 `src/app`, API 설정은 `src/config`가
소유합니다. plane별 pool(`bot`·`admin`·`youtube_plane`)은 따로 두고, Valkey client·ACL·Holodex는
process가 하나만 두며 plane은 빌려 씁니다.
Bot의 획득 자원은 즉시 rollback owner에 등록하고 성공 시 같은 owner를 runtime에 이전합니다.
Orchestration의 readiness 포트에는 Close가 없습니다. `bot`·`admin`·`youtube_plane` pool의 회수는
`src/app/infra.rs`의 `Infrastructure::close`가 맡고, Valkey client·ACL·Holodex는 마지막 참조와 함께 해제됩니다.
Durable sampler·certificate reload 등 background task를 cancel/join한 뒤
PG pool을 닫습니다. `shutdown(deadline)`이 공유된 남은 종료 예산을 사용하며, join 미완료에서 자원을 닫거나
동일 cleanup을 병렬로 다시 시작하지 않습니다. Fatal/drain/cleanup 오류는 합쳐서 보존합니다.

## 검증

저장소 루트에서 실제 소비자와 bootstrap 회귀를 실행합니다.

```bash
cargo test -p hololive-api --lib -- bot::runtime::tests
cargo test -p hololive-api --lib -- app::tests::lifecycle_shutdown_stops_bot_then_admin_before_youtube
```

서버 기동 오류 전파, nil 구성, shortlink listener drain 등 제품 동작으로 판단합니다.
package 이름·파일 수나 제거된 경로의 문자열 부재를 별도 gate로 만들지 않습니다.
