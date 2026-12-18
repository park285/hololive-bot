# Contract: iris-boundary

## Summary

Iris / Redroid is an external KakaoTalk automation boundary used for webhook ingress and outbound message delivery.

## Contract ID

- `iris.webhook`

## Provider

- Service: Iris / Redroid instance
- Module: external
- Runtime: external boundary, not an in-repo Rust runtime

## Consumers

- Service: `hololive-api` bot plane
- Service: `alarm-worker`
- Usage: Kakao webhook ingress/reply and alarm dispatch send. Proactive alarm egress is owned by `alarm-worker`; exclusivity comes from PostgreSQL `FOR UPDATE SKIP LOCKED` row claims on the dispatch/delivery/YouTube outboxes plus the single Quadlet alarm-worker instance.
- `IrisSettings::client` and `IrisSettings::builder` (`hololive/hololive-shared/src/settings/iris.rs`) are low-level Iris client construction helpers, not proactive notification sender ownership. The proactive sender is wired in `hololive/hololive-alarm-worker/src/runtime/egress.rs` (`Deps::sender`, built on `hololive/hololive-store/src/iris/sender.rs`), and the alarm dispatch runner (`hololive/hololive-alarm-dispatch/src/`) and the YouTube delivery dispatcher (`hololive/hololive-alarm-youtube/src/youtube/`) are alarm-worker crates. 소유 규칙상 proactive egress는 `hololive-alarm-dispatch`·`hololive-alarm-youtube`만 수행합니다. 이 dispatcher는 `hololive-api`·`hololive-collector`의 `Cargo.toml`이 `hololive-alarm-dispatch`·`hololive-alarm-youtube`에 의존하지 않아 다른 crate가 import할 수 없으며, helper 사용을 따로 검사하는 CI gate는 없습니다.

## Transport

- External HTTP/H3 boundary

## Endpoint / Event / Queue

| Field | Value |
|---|---|
| Path/Event/Queue | 검토 필요; configured through `IRIS_BASE_URL`, `IRIS_BASE_URL_FILE`, Iris client APIs |
| Method | 검토 필요 |
| Version | external boundary; no in-repo version field |
| Contract package | none; Iris client dependency and runtime env |

## Request

외부 Iris client 요청 형식은 hololive-shared 계약 밖이며 `iris-client-rs`가 소유합니다. 이 문서에서 payload 필드를 만들지 않습니다.

새 Markdown 응답은 `iris-client-rs`(워크스페이스 `Cargo.toml`이 고정한 판본)의 `send_rich_text`로 `/reply`에 `type:"richtext"`와 원문을 보냅니다.
서버는 RichText 지원 Iris와 카카오톡 26.9.1 대응 bridge가 필요합니다. 기존 `BOT_MARKDOWN_REPLIES`와
오픈채팅 판정은 유지하고, 일반 텍스트 및 다른 메시지 유형은 전환하지 않습니다.
SDK `Client`가 `send_rich_text`를 제공하고, `hololive-api`의 소비자 인터페이스 `ReplyClient`(`hololive/hololive-api/src/bot/orchestration/transport/stored_reply.rs`)가 필요한 호출만 노출합니다.

카카오 일반채팅은 RichText 서식을 표시하지 않으므로 기본 템플릿 키 26개는 `plain`·`richtext` 두 변형을 가집니다(migration `353`~`358`).
확인된 오픈채팅의 RichText 경로만 `richtext` 변형을 보내고, 일반채팅·미확인 방은 `plain` 변형을 텍스트 경로로 보냅니다.
`358`은 347 표준 본문과 일치하는 전역 기본값만 변형별로 나누며 사용자 지정 기본값·채널 override와 기존 발송 요청은 유지합니다.
운영 활성화는 API와 알람 워커 양쪽의 `BOT_MARKDOWN_REPLIES=true`를 확인해야 완료됩니다. 미설정 기본값은 `false`입니다.
템플릿 `mdsafe`와 직접 조합하는 동적 필드는 `hololive/hololive-shared/src/kakaotext.rs`의 `markdown_literal`로 한 번만 보호합니다.
카카오 표를 생성하지 않고 제목·대상·상태 강조, 항목 순서와 독립 URL을 사용합니다. 제목 문법은 굵은 서식이지 큰 글자가 아니며 링크 문법도 숨은 URL을 만들지 않습니다.

## Response

외부 Iris client 응답 형식은 hololive-shared 계약 밖이며 `iris-client-rs`가 소유합니다.

## Error codes

| Code | HTTP status | Meaning | Consumer behavior |
|---|---:|---|---|
| transport error | n/a | Iris unreachable or H3 trust failure | retry/diagnose Iris runtime and certs |
| auth error | 검토 필요 | token mismatch or missing token | verify runtime secret files/env |
| send failure | 검토 필요 | Kakao send failed | dispatcher retry/DLQ policy applies for alarm dispatch |

## Timeout and retry policy

- `alarm-worker` owns proactive alarm send retry/DLQ behavior after Iris send failures.
- `bot` webhook/reply timeout behavior is runtime-specific and 검토 필요.
- H3 certificate/trust changes must follow Iris certificate runbooks.

## Compatibility policy

- Do not treat Iris as an internal contract package.
- Env, auth, cert, transport, and route changes require affected runtime runbook updates.
- External boundary changes should keep rollback guidance in `runbooks/rollback.md`.
- bot outbox와 alarm/notification/YouTube 원장은 새 요청에 `richtext`를 저장합니다. 저장된 `text`·`richtext` 요청은
  저장된 본문·타입·thread·clientRequestId로만 재생합니다. `markdown` 읽기 경로는 운영 원장 0행을 확인한 뒤 #763에서
  제거했으며, 남은 `markdown` 요청은 Iris를 호출하지 않고 지원하지 않는 형식으로 거절됩니다.
- writer 배포 전 032까지 완료된 epoch-3 또는 epoch-4 기준선의 원장과 실제 스키마를 확인합니다. 기존 행은 갱신하지 않습니다. 새 RichText 요청 저장 후에는 해당 kind/route를 모르는 구형 writer로
  롤백하지 않고 forward-fix합니다. 로컬 검증 완료와 운영 적용 여부는 별개입니다.

## Tests

- Bot webhook route and router tests: `hololive/hololive-api/src/bot/runtime/tests.rs` (`webhook_route_admits_dedupes_enforces_limit_and_reports_metrics`, `webhook_body_read_timeout_is_request_timeout`); run with `cargo test -p hololive-api --lib -- bot::runtime::tests`
- Bot reply transport tests: `hololive/hololive-api/src/bot/orchestration/tests/transport.rs`; run with `cargo test -p hololive-api --lib -- bot::orchestration::tests::transport`
- Alarm-worker Iris egress sender tests: `hololive/hololive-store/src/iris/sender/tests.rs`, `hololive/hololive-alarm-dispatch/src/runner/fake_iris.rs`, `hololive/hololive-alarm-youtube/src/youtube/engine/tests/iris.rs`; run with `cargo test -p hololive-shared --lib -- iris::sender` and `cargo test -p hololive-alarm-worker -p hololive-alarm-youtube --lib -- dispatch::runner youtube::engine::tests`

## Known gaps

- Exact Iris endpoint shapes are intentionally not invented here.
- Auth header/signing details are covered by Iris-specific operational skills/runbooks, not this current docs workpack.
