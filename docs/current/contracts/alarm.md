# Contract: alarm

## Summary

Alarm domain currently has HTTP JSON APIs, the PostgreSQL alarm dispatch outbox and the YouTube notification outbox egress path owned by `alarm-worker`.

관리 통계는 인증된 `GET /internal/alarm/count`로 `{"success":true,"data":{"count":3}}`를 받는다.
`count`는 `/keys` 목록과 같은 서로 다른 `(room_id, channel_id)` 쌍의 개수이며 host 구독 중복은 한 번만 센다.
누락·null·음수 count는 client가 오류로 거절한다.
이 조회는 멤버 이름 조회와 전체 목록 직렬화를 거치지 않는다.
기존 `/keys`는 관리 목록용으로 유지한다.
새 API를 배포하기 전에 worker의 count route를 먼저 활성화한다.

YouTube dispatcher는 `Prepared`(`crates/store/src/iris/sender.rs`)를 보내는 `Sender`만 받는다.
새 요청은 최종 본문·text/richtext 경로·client request ID를 고정한다.
`markdown` route는 퇴역했으며(#763), 남은 `markdown` 고정 요청은 Iris를 호출하지 않고 지원하지 않는 route로 거절한다.
일반 SendMessage나 ID만 받는 sender로 내려가지 않는다.
결과 불명 증거는 결합된 확정 실패보다 우선하고 알려진 실패 저장 전이를 만들지 않는다.
2026-10-06 중앙 읽기 전용 확인에서 YouTube 저장 요청 40건은 모두 text였다.
과거 요청 증거가 없는 행의 격리는 유지한다.

X 스페이스 시작은 `source_kind=x_space`와 `x_space` payload로 저장한다.
기존 `LIVE` 구독을 사용하되 YouTube stream payload와 섞지 않는다.
이벤트 키는 `x-space:start:<space-id>`, delivery는 기존 방별 키이며 최초 관측 스냅샷을 사용해 제목 변경에 따른 payload 충돌을 막는다.
발송은 기존 텍스트 egress와 receipt·미상 결과 계약을 따른다.
[인증·관측·보존 경계](../services/x-spaces.md).

## Contract IDs

`GET /internal/alarm/count` 집계 실패는 HTTP 503과 `alarm_store_unavailable` 코드를 반환하며 개수를 0으로 대체하지 않는다.

일정 알림의 방 목록은 인증된 `GET /internal/alarm/channel/:id/live-rooms`로 `{"success":true,"data":{"room_ids":["…"]}}`를 받는다.
그 채널을 LIVE 알림으로 구독한 서로 다른 방을 정렬해 돌려주며 `kakao_room_delivery_pauses`의 일시 정지 방은 뺀다.
구독 방이 없으면 빈 배열이다.
조회 실패는 HTTP 503과 `alarm_store_unavailable` 코드이며, client는 누락·null `room_ids`를 오류로 거절한다.
카드 발송 자체는 이 계약 밖의 hololive-api bot reply outbox가 한다([일정 알림](../services/schedule-poster-changes.md#일정-알림)).
worker를 먼저 배포한 뒤 API를 배포한다.

- `alarm.http`
- `alarm.dispatch`
- `youtube.outbox.egress`
- `alarm.state.read`

## Provider

- HTTP provider: `alarm-worker` registers the `/internal/alarm/*` routes in `crates/alarm-sources/src/subscription/routes.rs` (`routes`).
  The bot/admin client stays in `crates/api-shared/src/alarmhttp.rs`.
- Domain owner: `alarm-worker`.
- The actual subscription service is `crates/alarm-sources/src/subscription.rs` (`Store`) and `crates/alarm-sources/src/subscription/routes.rs`.
  The same instance supplies the local scheduler's target/cache-warm port and the HTTP handler's route-specific ports.
- `hololive-api` bot/admin planes require `ALARM_INTERNAL_URL` and construct worker clients.
  They do not register a second `/internal/alarm/*` provider or construct an in-process subscription service.
- Dispatch outbox service: `alarm-worker`
- Modules: `hololive-api`, `hololive-alarm-worker`, `hololive-shared`

## Consumers

- HTTP consumers: `hololive-api` bot/admin clients.
- Dispatch outbox consumer: `alarm-worker` (`crates/alarm-dispatch/src/runner.rs`, claim in `crates/alarm-core/src/ledger/claim.rs`).
- `alarm_state` read consumer: `hololive-api` — `alarms` 테이블을 다음 경로로 직접 읽습니다.
  - YouTube plane: `crates/youtube/src/runtime/queries/notification_channel_ids.sql`을 projection transaction 안에서 실행합니다.
    `members` JOIN으로 졸업 멤버를 제외하고 `MAX_INPUT_CHANNEL_COUNT + 1`(`crates/youtube/src/projection.rs`)로 상한을 둡니다.
  - bot/admin plane은 `alarm.http`를 사용합니다.
    통합 API의 `validate_alarm_provider_url`(`hololive/hololive-api/src/config/validate.rs`)과 두 plane이 함께 쓰는 `alarmhttp::connect_provider`가 빈 `ALARM_INTERNAL_URL`을 거부합니다.
    `--check-config`와 기동은 같은 `alarmhttp::check_endpoint`를 써서, 자격 증명·경로·쿼리 없는 `https` origin과 `HOLOLIVE_INTERNAL_H3_CA_CERT_FILE`·`HOLOLIVE_INTERNAL_H3_SERVER_NAME`을 환경과 관계없이 요구합니다.
    URL 미설정 시 in-process service/repository를 주입하는 분기는 없습니다.
  - `subscribe`/`unsubscribe`/`clear_room`을 함께 노출하는 alarms 저장소 `Store`는 alarm-worker의 `crates/alarm-sources/src/subscription.rs`에 있고 어떤 crate도 `hololive-alarm-worker`에 의존하지 않으므로, collector와 hololive-api는 import할 수 없습니다.
- Usage: alarm CRUD/query, next stream lookup, settings updates, dispatch delivery

## Transport

- HTTP JSON for `/internal/alarm/*`
- PostgreSQL dispatch outbox (`alarm_dispatch_events`, `alarm_dispatch_deliveries`) for pending, retry, DLQ, quarantine, and terminal state.
  An in-process wakeup from the publisher only shortens polling; it uses no Valkey key.
- The retired Redis dispatch queue keys (`alarm:dispatch:queue`, `alarm:dispatch:retry`, `alarm:dispatch:dlq`) have no reader or writer.
  Their reserved constants were removed in stack-audit 2026-09-26 T11.

### 관리자 실패 발송 취소·격리

Iris Console 발송 원장은 기존 재처리 외에 `POST /api/holo/dispatch/deliveries/:id/settle`로
`action=cancel|quarantine`, 필수 사유와 조회한 묶음 전체의 `{id, updatedAt}`를 받습니다.
Gateway는 운영자 ID를 인증 세션에서 결합합니다. `dlq`·`quarantined`인 최대 100건만
직렬화 트랜잭션에서 잠그고, 현재 리비전과 전체 구성 일치 후 상태·감사를 함께 커밋합니다.
발송 중·완료·취소된 묶음, 일부 대상, 오래된 리비전, 이미 전체 격리된 묶음의 재격리는 거절합니다.
Iris admission 뒤 handoff가 실패하거나 확인되지 않아 `sent_at`이 남은 `dlq`·`quarantined` 묶음도 취소·격리할 수 있습니다.
`sent_at`은 그대로 남으므로 이런 묶음의 수동 재처리 차단은 정산 뒤에도 유지됩니다.

취소는 `cancelled`로 종결하여 재처리를 막고, 격리는 `quarantined`로 보관하여 기존 수동
재처리 조건을 유지합니다. 두 작업 모두 외부 발송·자동 재실행 없이 식별자·실패 이력을 보존하며,
구독이나 다른 발송은 변경하지 않습니다. 감사에는 `manual_cancel|manual_quarantine`,
운영자·사유·변경 전후 상태를 남깁니다. 결과 불명은 상세·감사 재조회로 확인합니다.
기존 보존 기간은 유지하며 별도 DB migration은 필요하지 않습니다.

### Iris RichText admission

새 Markdown 발송은 `richtext`로 고정합니다. `markdown` route는 퇴역했으며(#763), 남은 `markdown` 고정 요청은
Iris를 호출하지 않고 지원하지 않는 route로 거절합니다. 아래 Markdown admission·handoff 규칙은 `richtext` 경로에
적용됩니다. `richtext` 저장 경로 제약은 epoch-3 baseline에 포함되어 있으며 기존 행의 본문·타입·ID는 변경하지 않습니다.

공유 sender는 Markdown·텍스트 모두 Iris `202`가 durable admission을 증명하면 바로 반환하며 `/reply-status`를 조회하지
않습니다. 따라서 sender 성공(`Sender`가 돌려주는 `Ok`)은 durable admission만 뜻하고, 돌려준 Iris request ID가 이후
handoff 확인 대상입니다. SDK는 정확한 `202`, `success=true`, `delivery=queued`, 요청과 같은 방·종류, 상태 조회에 쓸 수 있는 request ID를 확인한 뒤 `ReplyReceipt`를 반환합니다.
이 조건을 하나라도 만족하지 못한 성공 응답이나 미인식 409는 `409 CLIENT_REQUEST_ID_OUTCOME_UNKNOWN`과 같이 결과 불명입니다.
alarm dispatch는 격리하고, YouTube는 결과 불명으로 행을 `SENDING`에 둡니다.
handoff 결과(`handoff_completed`, `failed`, `outcome_unknown`, 진행 중)는 아래 두 handoff
reconciler만 각자의 원장(alarm dispatch send unit, YouTube 고정 요청)에서 관측하며, 발송
경로는 handoff 결과를 갖지 않습니다.

Iris의 `502`·`503`은 받지 않았다는 증거가 아닙니다. Iris는 답장을 저장하는 commit이 실패하면 `503`을 돌려주지만, 그때도
요청이 이미 대기열에 들어 있을 수 있습니다. 두 발송 경로는 이 응답을 다르게 처리합니다.

- alarm dispatch는 고정 요청을 같은 `client_request_id`로만 다시 보냅니다. 첫 요청이 저장됐더라도 Iris가 같은 ID로 중복을 막습니다.
  재시도 한도를 소진하면 중복 방지 키를 유지하고 격리합니다. 접수를 거절한 `429`로 한도를 소진하면 DLQ로 옮기고 키를 해제합니다.
- YouTube는 결과 불명으로 두고 다시 보내지 않습니다(`crates/alarm-youtube/src/youtube/engine/classify.rs`의 `provider`).
  `PENDING`으로 되돌리면 [묶음 멤버를 떼어 새 ID로 보내는 경로](../services/alarm-worker.md#발행복구-계약)가 같은 알림을 한 번 더 보낼 수
  있기 때문입니다. Iris가 정말 받지 않은 `503`도 격리되므로 그 알림은 자동으로 다시 나가지 않습니다.

alarm-worker는 Karing 템플릿을 보내지 않습니다.
The Karing chunk planner,
per-chunk request IDs, and the `karing.kakaolink` contract were removed with it.
Alarm dispatch는 `begin_request`(`crates/alarm-core/src/ledger/request.rs`) 전에 최종 본문·text/richtext 경로·멤버·base ID·generation을 고정합니다.
재시도와 재시작은 고정 요청을 그대로 재사용합니다.
In Iris rooms, alarm dispatch may retry transport ambiguity, including an attempt timeout, with the stored ID and
identical request for every source kind. In official Kakao rooms, an ambiguous send is quarantined without a resend.
A send that shutdown cancels in flight, structured `OUTCOME_UNKNOWN` and unknown handoff are quarantined in every room.
Only `409 CLIENT_REQUEST_ID_FAILED` or a reconciled `failed` reply status **without a reason** permits
atomic generation/retry advance to SDK r1/r2 within the existing retry budget. Past Karing `SENDING`/`outcome_unknown`
rows keep the existing quarantine and stale-sweeper contract (T18 2026-09-26: 0 non-terminal rows).

### Iris handoff reconciliation

Text and Markdown admission both retain the request ID verified by the SDK. `mark_sent` stores
the ID on the send unit (`handoff_request_id`) in the same
statement that moves every member to `sent`, and schedules the first check (`handoff_next_check_at`) min(5s, horizon)
after admission on that statement's database clock, so even a horizon shorter than 5s is never passed by the first
check. When `mark_sent` does not apply to every member, the unit records no check.

If the 202 was lost, a matching replay can return `409 CLIENT_REQUEST_ID_FAILED` with `reason: room_not_joined`.
Alarm dispatch cancels the entire sending unit and pauses the room in one fenced statement. YouTube fails the
group and pauses the room in one transaction. Neither reissues the request or falls back to individual messages.
The command outbox ends the reply as `dead`. An unrecognized reason is not permission to reissue.

The status receipt's request ID must exactly match the admitted ID, including whitespace. A contradictory
receipt quarantines worker delivery or moves a bot reply to `manual_review` with `handoff_outcome_unknown`,
including when the SDK rejects it as a permanent transport error. HTTP lookup failures keep their existing
recheck policy; a 404 keeps `handoff_status_missing`.

`alarm-dispatch-handoff-reconciler` claims due units with `FOR UPDATE SKIP LOCKED` and moves `handoff_next_check_at`
15s ahead as a soft-claim token. It queries `/reply-status` outside any transaction, then applies the observation in
one statement that locks the unit before its members and rechecks the token, `client_request_id`,
`handoff_request_id` and that every pinned member is still `sent`. The horizon is the `alarm_dispatch` worker
setting `handoff_horizon_ms`, which must be at least the executor `attempt_timeout`. All Iris reply workers share one
send slot spaced by the Iris setting `messageSendRate`; images use at least 1000 ms, and the slot after a text is
counted from that text's completion. A burst's last handoff can therefore complete well after the admission attempt,
so the horizon must cover that queue drain plus the bridge's terminal wait. Production uses 300000.

| Observation | Ledger action |
|---|---|
| `handoff_completed` | close the check (`handoff_checked_at`); members stay `sent` |
| pending state, or a query error other than 404 | next check 15s, then 60s, then every 5 min, never after admission + horizon |
| `failed` with `reason: room_not_joined` | members `cancelled` (attempt + 1, `handoff_room_not_joined`) and the send unit's room inserted into `kakao_room_delivery_pauses`, in one statement, whatever budget remains; dedup claim keys stay held |
| `failed` with an unrecognized reason | members `quarantined` (`handoff_outcome_unknown`) |
| `failed` without a reason, generation < 2 and retry budget left | members `retry` (attempt + 1, `sent_at` cleared, `handoff_failed`); unit advances to the next SDK request ID (`:r1`/`:r2`) with cleared handoff columns, in one statement |
| `failed` without a reason, otherwise | members `dlq` (attempt + 1, `handoff_failed`); dedup claim keys released after commit under a separate 5s budget, not the settlement budget |
| `outcome_unknown`, unrecognized state, empty or mismatched response | members `quarantined` (`handoff_outcome_unknown`) |
| 404 | members `quarantined` (`handoff_status_missing`) |
| still pending at the horizon | members `quarantined` (`handoff_unconfirmed`) |

`room_not_joined` means the Iris bridge found no active room for the current KakaoTalk account (never joined, left,
kicked, or the account changed). A row in `kakao_room_delivery_pauses` pauses delivery to that room while its
subscriptions stay: the alarm dispatch publisher inserts new deliveries for a paused room as `cancelled`
(`room_paused`) and reports them accepted, and YouTube fan-out leaves the room out before materializing deliveries.
YouTube deliveries materialized before the pause are not claimed while the row exists: they go out after a resume
while still within claim freshness, and otherwise the freshness sweep expires them. Alarm dispatch deliveries
published before the pause are still claimed and handed to Iris; a `room_not_joined` handoff verdict cancels them.
hololive-api deletes the row when it observes any message from the room, or when an operator calls
`DELETE /api/holo/rooms/delivery-pauses/{roomId}` (`GET /api/holo/rooms/delivery-pauses` lists them). Cancelled
deliveries are not resent after a resume.

A replaced token or request ID applies nothing. If the token and request IDs still match but a member is no longer
`sent` (including a unit whose members were all deleted), members are left unchanged, the check is closed for good,
and the reconciler logs `check closed without transition` at error level with the observed action and code
(`ledger::Error::CheckClosed`). A settlement that runs out of its 5s budget is abandoned; the next check
after the soft claim decides again under the token CAS, so it is logged as a warning. Readers of `sent` deliveries
may see a unit whose handoff is still unconfirmed for up to the horizon.

YouTube delivery keeps the check on its pinned request, `youtube_notification_send_request` (migrations 336 and
339), because one Iris request carries every pinned member of a room.
`complete_sent`(`crates/alarm-youtube/src/youtube/store/complete.rs`) locks the pinned request before
its member deliveries (the claim order), requires the request generation and member set to equal the started
owners, and in the same transaction as the `SENT` transition, tracking marks and the `SENT` ledger stores
the 202 Iris request ID in `handoff_request_id` and schedules `handoff_next_check_at` min(5s, `youtube_delivery`
setting `handoff_horizon_ms`) after the owners' `sent_at`, on the transition's database clock. A mismatched request or
an empty request ID applies nothing; the rows stay `SENDING` for the stale sweep.
`youtube-delivery-handoff-reconciler` runs only when the `youtube_delivery` executor is enabled and uses the same
soft claim, outside-transaction status query, budgets, ladder, and decision, with that `handoff_horizon_ms` as the
horizon. The delivery horizon, like alarm dispatch, must be at least their executor `attempt_timeout` because
they share the Iris send queue; production uses 300000. A settlement is one transaction that locks the pinned request, then the parent `youtube_notification_outbox`
rows of the members' logical groups (ascending id, with the outbox projector's lock statement), then the logical group
deliveries, then the ledger, and rechecks the soft-claim token, `handoff_request_id`, generation, body hash, pinned
members and each member's `row_version` from the claim. Completion and rescheduling use the same checks as failure
settlements. In particular, the locked delivery must still reference the pinned request and be the source of the
`SENT` ledger row. The owner must be present in the locked rows of its original logical group; a remaining alias
alone cannot stand in for it. Parents are read before the group lock with the same candidate
predicate and arguments as the group lock, so the order matches retention cleanup and fanout (parent before child) and
no child lock is held while waiting for a parent. If a locked group row has a parent outside that pre-locked set (a
follower or outbox of the same logical key arrived in between), the settlement does not lock the new parent; it rolls
back with nothing changed and returns a `membership_changed` fence miss that does not close the check, so the next
check after the soft claim settles the grown set. A reissue, exhaustion or quarantine then recomputes the aggregate
status of the already locked parents of the changed rows with the outbox projector's aggregate statement, inside that
transaction and without relocking them. If the aggregate fails, the whole settlement rolls back and keeps the claim
token, so the next check after the soft claim settles it again; there is no post-commit projection or repair scan.
The aggregate never clears an outbox `sent_at`, so a parent that was `SENT` keeps its first `sent_at` when it becomes
`FAILED` or `PENDING`. Outcomes:

| Observation | YouTube ledger action |
|---|---|
| `handoff_completed` | close the check (`handoff_checked_at`); rows and ledger stay `SENT` |
| pending state, or a query error other than 404, before the horizon | next check on the ladder, never after the earliest member `sent_at` + horizon |
| `failed` with `room_not_joined` | fail the group, delete its sent ledger entries and pause the room in one transaction; these rows are not revived after resume |
| `failed` without a reason, generation < 2 and `youtube_delivery.max_retries` attempt budget left | every `SENT` row of each member's logical group, including duplicate rows outside the pinned members, `PENDING` (owner attempt + 1, `next_attempt_at` = clock + `retry_backoff_ms`, `sent_at` cleared); the `SENT` ledger row sourced by that owner is deleted; request generation + 1 with cleared handoff columns, so the next claim resends the pinned body with `:r1`/`:r2` |
| `failed` without a reason, otherwise | the same rows `FAILED` (owner attempt + 1); the owner-sourced `SENT` ledger row is deleted (`FAILED` keeps no ledger) |
| outcome unknown, unrecognized failure reason, unrecognized, empty or mismatched state, 404, pending at the horizon | the same rows `QUARANTINED`; the owner-sourced `SENT` ledger row becomes `QUARANTINED` with the same source |

`error` starts with the handoff code followed by `: ` and the detail. A replaced token or request applies nothing
(`version_changed`/`request_changed`). If the claim still holds but a member is no longer the same `SENT` row, the
logical group is in flight, quarantined or over the group limit, or the key's ledger row is not `SENT` with that owner
as `source_delivery_id`, nothing is transitioned, ledger rows from other sources are untouched, the check is closed
for good and the reconciler logs an error (`ledger::Error::CheckClosed`). Post-level tracking and alarm-sent marks
(`youtube_content_alarm_tracking`, community/shorts alarm state) are not reverted by a reissue, exhaustion or
quarantine: another room may have delivered the same post.
After an uncertain commit, delivery readback waits on one member of the atomic update. It releases that lock
before reading the entire group in a new snapshot. This lets a revival worker holding a sibling lock expand
the group without waiting on the reader. A handoff proof read waits for the request writer. Admission readback
holds that request lock through ledger verification. Connection cancellation grace does not extend the
settlement readback budget. A match or mismatch first observed at or after the deadline is indeterminate,
not proof of a committed, rolled-back or mixed state. A database error retains its cause. Unavailable
evidence does not authorize a retry.

An existing event key with a different payload hash is a collision, not a content
substitution. The transaction records the collision and admits only delivery
entries matching the committed event payload; matching entries in the same batch
remain eligible. Rejected entries do not affect send-unit boundaries or request
IDs. `Store::publish` exposes `PublishCounts.hash_conflict_events` and per-input `Receipt`s with ordinal,
delivery key and committed outcome. Only inserted, duplicate-active and duplicate-SENT
receipts satisfy publishing; collision and other terminal outcomes do not. `Publisher` splits
a publication into chunks, one `Store::publish` transaction each, and keeps the earlier
committed receipts when a later chunk fails. A conflicting input gets a
`rejected_collision` receipt and creates no delivery.
The canonical event payload omits per-observation metrics (`stream.viewer_count`): they
change between selections without changing the rendered message, so a later room joining
the same event is not rejected as a collision. Rendered fields such as the title still collide.

선정된 upcoming 알람의 방별 payload/category는 `alarm_upcoming_candidates`에 저장합니다.
후보가 없는 채널 평가는 저장하지 않습니다. staging commit부터 복구를 보장하며 예정 시작 이후에는
분 전 알람을 만료합니다. 확인된 최신 일정 변경·방송 종료·구독 해제는 사유 종료하고
목록 누락만으로 취소하지 않습니다. 발행 성공은 방별 receipt로 확인하여 다른 방의
미발행을 방송 전체 dedup으로 가리지 않습니다. 기존 target minutes와 조회 lookback은 유지합니다.
Canonical 상태·일정의 최신성은 실제 `status_observed_at`·`schedule_observed_at`으로만
판정하며 과거에 예정 시각도 기록했던 `last_seen_at`은 사용하지 않습니다. 과거 관측 시각을
추정 backfill하지 않습니다. 확정된 `is_premiere=true` 분류만으로는 후보를 종료하지 않습니다.

방송 checker도 LIVE에는 `status_observed_at`, UPCOMING에는
`schedule_observed_at`을 사용합니다. 조회의 최신성 하한부터 현재 시각까지의 관측만
허용하며 NULL·미래 관측은 제외합니다. 예약 시각이나 오래된 `last_seen_at` 값으로
관측 시각을 대신하지 않습니다.
관측 조회의 현재 시각은 Holodex 응답을 기다린 뒤 DB 조회 직전에
다시 측정합니다. 주기 시작 시각·분 전 알림 판정 창은 별도로 유지하여,
대기 중 수신된 정상 관측을 미래 시각으로 제외하지 않습니다.

제목과 예정 시각의 갱신 순서는 각각 `title_observed_at`·`schedule_observed_at`으로
독립 판정합니다. reducer와 DB UPSERT 모두 더 새로운 유효 관측만 반영하며 같은 시각의
충돌은 기존 값을 유지합니다. 제목 관측 시각(`title_observed_at`)은 nullable이며 기존
제목의 시각을 추정하지 않습니다.

`PUT /room-name` stores the admin-assigned room display name in PostgreSQL
`alarm_room_display_names` (migration 232). `room_name` is required; a blank value
clears the admin name. Both fields are trimmed; a blank `room_id`, a `room_id` over 100
characters, or a `room_name` over 255 characters (rune count, matching the PG varchar
widths) is rejected with 400 `invalid_request` before storage. The admin API
`POST /api/holo/names/room` applies the same bounds and answers 400 without calling the worker.
`GET /keys` builds the admin list from PostgreSQL `alarms`,
one entry per distinct `(room_id, channel_id)` (UNIT B host rows collapse into one),
and resolves `roomName` as admin name, then the non-empty `alarms.room_name` most recently
changed by upsert (`room_name_updated_at`, then `id`),
then the room ID. Alarm re-registration and subscriber cache rebuild never change the
admin name. The user-name API was removed; `alarms.user_name` is still stored.

Persisted target minutes are explicit policy. `[5, 1]` remains `[5, 1]`, and a
persisted single target is not expanded. Runtime defaults are generated only when
the stored target list is absent/empty under the existing settings contract.

## Endpoint / Event / Queue

| Field | Value |
|---|---|
| HTTP paths | `/internal/alarm/add`, `/remove`, `/room/:id/view`, `/clear`, `/settings`, `/room-name`, `/keys`, `/keys/page`, `/count`, `/channel/:id/live-rooms` |
| Dispatch storage | `alarm_dispatch_events`, `alarm_dispatch_deliveries`; in-process wakeup (`Notify` in `crates/alarm-core/src/ledger/publisher.rs`) |
| Method | mixed HTTP methods; PostgreSQL batch insert and leased claim; in-process wakeup after publish |
| Version | HTTP unversioned; payload `VERSION: u8 = 1`; the publisher always writes this version and the consumer does not read it |
| Contract package | `crates/model/src/contracts/alarm.rs` and `crates/model/src/contracts/alarm/subscription.rs` own the route constants, the single request/response wire types (`Subscribe`, `Unsubscribe`, `ClearRoom`, `AdvanceMinutes`, `RoomName`, `Subscribed`, `Unsubscribed`, `Cleared`, `EntryCount`, `Entry`, `LiveRooms`, `Envelope`) used by both the `alarmhttp` client and the worker routes, the `alarm_dispatch_deliveries.status` values (`Status` in `crates/alarm-core/src/ledger.rs` for the worker and `crates/admin/src/dispatchops/model.rs` for the API admin `dispatchops`, spelled as in `alarm_dispatch_deliveries_status_check`), and the Iris handoff result codes (`Code` in `crates/store/src/iris/handoff.rs`); SQL assets keep the same values as literals; the queue payload type `Event`, its canonical validation and the payload fixtures are in `crates/alarm-core/src/payload.rs` and `crates/alarm-core/src/payload/fixtures/`; required-field checks (`room_id`, `channel_id`, `minutes >= 1`, present `room_name`) live in the worker's `crates/alarm-sources/src/subscription.rs` (`Subscription::parse`, `Removal::parse`, `RoomLabel::parse`) and `crates/alarm-sources/src/subscription/routes.rs` |
| Envelope fixtures | `crates/alarm-core/src/payload/fixtures/*.json` |

## Request

payload JSON은 `crates/alarm-core/src/payload.rs`의 `Event` 직렬화가 정한다.
최상위 필드는 `notification`(`alarm_type`, `channel`, `stream`, `minutes_until`, 비어 있지 않을 때만 `schedule_change_message`·`schedule_change_previous_start`), 비어 있으면 생략하는 `source_kind`·`celebration`·`x_space`·`event_grade`, 그리고 `version`이다.
정본 예시는 `crates/alarm-core/src/payload/fixtures/*.json`이다.
send unit·client request ID·claim key·dispatch group key는 payload가 아니라 `alarm_dispatch_deliveries` 행의 열이다(`crates/alarm-core/src/ledger/publish.rs`의 `Delivery`).

Live alarm notifications keep using `Notification` and the live-route validation in `TryFrom<WireIn> for Event` (`crates/alarm-core/src/payload.rs`).
Celebration notifications use `SourceKind=celebration` with `Celebration.Kind` `birthday` or `anniversary` only.
Any other kind is rejected by the `TryFrom<WireIn> for Event` validation (`crates/alarm-core/src/payload.rs`) before publish and by the egress envelope check before send, including deliveries whose request body is already pinned, so it ends as a pre-send failure (retry, then DLQ) and is never sent.
YouTube 예정 최초공개는 발견 시 알리지 않는다.
hololive-api는 `UPCOMING_PREMIERE` 영상에 `NEW_VIDEO` outbox를 만들지 않으며, 공개 전환 뒤에도 만들지 않는다.
구독자 알림은 live 세션(`youtube_live_sessions.is_premiere=true`)이 일반 방송과 같은 규칙으로 소유한다: upcoming 분 전 알림(`선행공개 N분 전`)과 일정 변경 알림, 그리고 분 전 target을 모두 지난 뒤 발견돼 분 전 알림을 받지 못한 방의 live catchup 시작 알림(`선행공개 시작`)이다.
이 계약은 기존 `NEW_VIDEO` 소유와 live 후보 제외를 대체한다.
YouTube live/video/community/shorts rows are produced in `youtube_notification_outbox`; `alarm-worker` claims those rows, resolves rooms, renders with `crates/alarm-youtube/src/youtube/engine/format.rs`, sends through Iris/Kakao, and writes per-room delivery state.
After committing rows `hololive-api` sends a payload-free Valkey wakeup (`youtube:delivery:wakeup`); polling still claims rows without it (`QUEUE_AND_PUBSUB_CONTRACTS.md`).

HTTP 요청·응답 wire 타입은 모듈 `crates/model/src/contracts/alarm/subscription.rs` 한 곳(`/count` 응답 `EntryCount` 포함)에 있으며 worker routes와 `alarmhttp` client가 같은 타입을 씁니다.
필수 값 검사는 worker의 `crates/alarm-sources/src/subscription.rs`(`Subscription::parse`, `Removal::parse`, `RoomLabel::parse`)가 합니다.

### 구독 목록의 페이지 조회

`POST /internal/alarm/keys/page`는 목록을 읽는 요청입니다.
본문은 `{"limit":100}`으로 시작하고, 다음 요청은 응답 `data.next`의 두 키를 그대로 `after`에 넣습니다.
예를 들면 `{"limit":100,"after":{"room_id":"r1","channel_id":"UC1"}}`입니다.
`limit`은 1~200입니다.
응답의 `data.entries`는 `GET /internal/alarm/keys`와 동일한 항목을 담습니다.
다음 키가 없으면 `data.next`는 `null`입니다.

워커는 `(room_id, channel_id)` 순으로 커서 다음의 고유 키를 한 건 더 읽어 다음 페이지가 있는지 확인합니다.
방 이름과 멤버 이름은 선택한 키에만 결합합니다.
진행자별 상세는 기존 `GET /internal/alarm/room/:id/view`가 담당합니다.
빈 목록은 `[]`로 응답하며 목록의 누락이나 `null`은 조회 오류로 처리합니다.

API는 페이지 크기 초과, 직전 커서 재포함, 중복되거나 유효하지 않은 방·채널 키, `next` 누락과 마지막 항목과 다른 다음 키를 조회 오류로 처리합니다.
마지막 페이지에 요청한 건수가 모두 들어 있더라도 `next`가 명시적으로 `null`이면 순회가 끝납니다.
각 페이지는 조회 시점의 구독을 반영합니다.
이미 통과한 키 앞에 새로 생긴 구독은 다음 전체 순회에서 보입니다.

### UNIT B member subscriptions

구독 주체는 채팅방이다. `/add`와 `/remove`는 선택적인 `host_id`를 받으며,
`channel_id=UC3OH5FKQ3qtl4uRme_vZTgA`에서 `kiyosumi-lyra`, `reimei-mira`,
`yoinagi-neon`을 지원한다. 생략한 `host_id`는 기존 전체 채널 구독이다.
저장 식별자는 `(room_id, channel_id, host_id)`이며 멤버별 `alarm_types`를 따로 보존한다.
전체 채널 해지는 별도로 등록한 멤버 구독을 삭제하지 않는다.

채널별 구독 방은 해당 방의 전체·멤버별 구독 합집합입니다.
`ChannelRooms::for_title`(`crates/alarm-checker/src/targets.rs`)은 방송 제목으로 진행자를 판별합니다.
진행자가 확인되면 해당 멤버와 전체 채널 구독 방을 포함합니다.
공동 진행자는 합집합으로 처리하고, 진행자를 알 수 없으면 해당 알림 종류를 구독한 모든 UNIT B 방을 포함합니다.
외부 유닛의 게스트는 진행자에서 제외합니다.
필터를 통과한 구독만 등록 순서대로 방 ID 중복을 제거합니다.
구독 DB 오류나 손상된 payload는 진행자 미상으로 처리하지 않습니다.

`alarm-worker` YouTube checker는 채널 registry(`queries/channel_registry.sql`)와 채널별 LIVE 구독 방(`queries/load_channel_subscriber_alarms_by_channels.sql`)을 주기마다 PostgreSQL에서 직접 읽는다(`crates/alarm-checker/src/targets.rs`의 `Subscribers`, 조회 예산 5초).
Valkey 구독 set·registry 캐시는 없으므로 구독 추가·종류 변경·삭제·전체 해지는 DB 변경만으로 다음 주기부터 반영된다.
조회 오류는 해당 check 주기 오류로 반환하며, 확정하지 못한 채널을 구독 0으로 기록하지 않는다.

한 검사 주기에서 방송별 알림 구성과 누락 점검은 같은 구독 목록을 사용합니다. 복구 작업은 `Subscribers::event_rooms`로 복구 시점의 구독을 다시 읽습니다. 복구와 주기 검사는 같은 기준으로 진행자를 판정합니다.

UNIT B 구독 스키마(`alarms.host_id`와 그 어휘 CHECK, `(room_id, channel_id, host_id)` 고유 색인)는 epoch-3 baseline에
포함되어 있다. `(room_id, channel_id)`만의 고유 색인은 없으므로 이전 `(room_id, channel_id)` upsert는 실행할 수 없다.
복구할 때 멤버별 구독을 삭제하거나 전체 채널 구독으로 합치지 않는다. 새 스키마와 호환되고 저장된 `host_id`를 보존하는 수정본을 사용해야 한다.

### 멤버 표시명 예외 계약

알림 멤버 표시명의 종단 문구 하나만 폴백 예외로 둔다. 그 밖의 원천·표시 폴백은 오류를 반환한다.

| 항목 | 계약 |
|---|---|
| Trigger | `members`의 `short_korean_name`·`korean_name`이 모두 비었거나 채널 행이 없음 |
| 순서 | members(`short_korean_name`→`korean_name`) → 표시 단계 `misc/vtuber_fallback` 문구(종단) |
| 한도 | 표시 전용. 식별·dedup·라우팅에 쓰지 않고 외부 호출·재시도가 없음. 조회 오류는 trigger가 아님 |
| Telemetry | `hololive_youtube_outbox_member_name_missing_total`(YouTube outbox 알림), `hololive_alarm_dispatch_member_name_missing_total`(방송·X 스페이스 알림)이 종단 문구로 알림을 만든 횟수 |
| Owner | hololive-bot alarm(`crates/alarm-youtube/src/youtube/engine/format.rs`의 `member_name`·`display_name`, `crates/alarm-dispatch/src/render.rs`의 `member_name`) |
| 검토 조건 | 지표가 0이 아니면 해당 채널의 members 한국어 표시명을 등록한다. 90일 동안 0이면 종단 문구 대신 포맷 실패로 바꿀지 다시 결정한다 |

코드 근거는 `crates/alarm-youtube/src/youtube/engine/format.rs`의 `member_name`과 `crates/alarm-youtube/src/youtube/engine/queries/member_name.sql`이다.

YouTube outbox dispatch의 `member_name`(`crates/alarm-youtube/src/youtube/engine/format.rs`)은 `queries/member_name.sql`로 PostgreSQL 정본을
조회한다(2026-10-02). 개별 발송 사전 포맷은 배치마다 채널당 한 번, 묶음 발송은 묶음마다 한 번 조회한다.
조회 오류는 이 예외 계약의 trigger가 아니다. 대체 문구로 보내지 않고
재시도 가능한 `format_message` 실패로 전이하며, grouped 발송이면 group 전체를 같은 실패로 전이한다. 조회 결과가 빈
문자열일 때만 `misc/vtuber_fallback` 문구를 쓴다.

이 예외는 이름 조회가 성공했으나 값이 없는 경우에만 적용합니다. YouTube 단건·묶음 formatter는 이름 저장소 조회 실패를 포맷 오류로 반환하며 대체 표시명으로 성공을 만들지 않습니다.

방송(live·upcoming) 알림과 X 스페이스 시작 알림도 같은 계약을 따른다. alarm dispatch 렌더가 `channel_id`로
members를 조회하며, Holodex 채널 제목·X 스페이스 설정의 이름은 쓰지 않는다. 조회 오류는 렌더 실패(발송 전 재시도)다.
X 스페이스 payload(`x_space_starts`, dispatch 원장)는 이름을 담지 않는다.

알람 목록(`/room/:id/view`) 응답 항목은 `RoomSubscription`(`crates/model/src/contracts/alarm/subscription.rs`)의 `channel_id`·`host_id`(비면 생략)·`member_name`·`alarm_types`입니다.
hololive-api와 alarm-worker만 쓰는 내부 응답이라 두 서비스를 함께 배포합니다.

알람 목록과 관리 목록(`/keys`)의 멤버 이름은 members 정본을 `Member::display_name`(`crates/store/src/member.rs`) 순서
(`short_korean_name`→`korean_name`→`english_name`)로 읽습니다. 같은 채널은 요청마다 한 번만 조회합니다. members에 없는
채널은 알람 목록에서 채널 ID, 관리 목록에서 빈 이름으로 보입니다. members 조회 오류는 다른 이름이나 빈 이름으로 덮지 않고
목록 오류(503 `alarm_store_unavailable`)로 돌려줍니다.

### 명령 응답 멤버 표시명

봇 명령 응답(`!라이브`, `!예정`, `!일정`, 알람 추가·해제, 방송기록, 동명이인 후보, 캘린더)은 members 정본
`short_korean_name`→`korean_name`→`english_name` 순서로 멤버 이름을 표시한다(2026-10-05). 알림의 위 예외 계약과 달리
`english_name`까지 쓰며 종단 문구는 없다. 담당은 `Member::display_name`(`crates/store/src/member.rs`)이고, SQL로 이름을 만드는 `!라이브` 목록
(`crates/bot-commands/src/livequery/queries/snapshot.sql`)과 방송기록(`crates/bot-commands/src/handlers/queries/ended_broadcast_select.sql`)이 같은 순서를 쓴다.

- 식별·검색·dedup은 `channel_id`와 matcher 검색 키로 한다. 동명이인 안내의 복사 예시는 검색 키 형식
  `english_name (그룹)`(`Member::qualified_name`, `crates/store/src/member.rs`)을 유지한다.
- `!예정`은 Holodex·공식 일정 응답의 채널 이름 대신, 표시 직전에 `channel_id`로 결합한 members 표시명을 쓴다.
  members에 없는 채널만 응답 이름을 그대로 쓴다. Holodex 캐시 데이터는 바꾸지 않으며, members 조회가 실패하면
  원천 이름으로 보내지 않고 예정 조회 실패로 응답한다.
- mekPark 호스트처럼 members 밖 대상은 이 규칙의 대상이 아니다.

### Live catchup 억제 marker의 실패 처리

upcoming 알림의 최근 전송 marker는 추가 catchup을 줄이는 보조 증거입니다.
marker를 읽지 못한 사실을 이미 알림을 받았다는 증거로 쓰지 않습니다.
이 규칙은 YouTube outbox와 live checker에 함께 적용합니다.
다음 예외는 `crates/alarm-core/src/marker/tests.rs`의 `marker_verdicts_separate_unreadable_and_invalid_markers`와 `crates/alarm-checker/src/build/tests.rs`의 `live_catchup_skips_only_recent_markers_until_markers_can_be_read`가 재현합니다.

| 항목 | 계약 |
|---|---|
| Trigger | upcoming 억제 marker의 캐시 조회 오류, JSON 해석 오류 또는 `notified_at` 형식 오류 |
| 한도 | 해당 LIVE_STREAM outbox의 기존 구독 방과 live checker가 이번 주기에 고른 catchup 대상 방에만 적용합니다. 정상 marker의 억제 창은 `LIVE_CATCHUP_SUPPRESS_WINDOW` 15분이며, 이 예외가 새 수집·재시도·수신 방을 만들지 않습니다. |
| 종단 동작 | YouTube outbox는 세 오류 모두 억제를 적용하지 않고 기존 delivery 원장·멱등성·발송 상태 전이를 따릅니다. live checker는 JSON 해석 오류와 `notified_at` 형식 오류에서만 억제를 적용하지 않습니다. 캐시 조회 오류에서는 발송에 필요한 claim도 같은 Valkey에 써야 하므로 그 주기의 해당 방송을 건너뛰고, catchup 대상 기간 안의 다음 주기에 다시 판정합니다. 별도 upcoming 알림 뒤 catchup 알림이 추가될 수 있습니다. |
| Telemetry | `hololive_youtube_outbox_live_catchup_suppression_total{result="cache_error"}` 또는 `result="invalid_marker"`와 기존 Warn 로그. live checker는 해석 오류를 Warn 로그 "upcoming event marker undecodable, treating as not notified", 형식 오류를 "upcoming event notified timestamp corrupted, treating as not notified", 조회 오류를 "live catchup dedup check failed, skipping room"으로 남깁니다. |
| Owner | alarm-worker의 YouTube outbox fanout(`crates/alarm-youtube/src/youtube/engine/fanout.rs`의 `suppressed`)과 live checker(`crates/alarm-checker/src/dedup.rs`의 `upcoming_markers`) |
| 재검토 조건 | 억제 증거 저장소 변경, 중복 upcoming/catchup 사례 확인, 또는 delivery 원장만으로 억제를 판정할 수 있게 될 때 이 예외를 재검토합니다. |

### Holodex 실패 시 persisted live session 계속 예외 계약

live checker는 Holodex live 상태와 collector가 저장한 `youtube_live_sessions`를 매 주기 함께 읽어 합친다. Holodex가
실패하면 저장된 세션만으로 그 주기를 계속한다. collector가 이미 관측한 방송의 시작 알림을 Holodex 장애 때문에 놓치지 않기
위한 것이다. Holodex 조회는 주기 안에서 자체 한도를 가진다.

| 항목 | 계약 |
|---|---|
| Trigger | 이번 주기의 Holodex `live_status` 오류 |
| 한도 | Holodex 조회는 주기 안에서 최대 25초(`HOLODEX_BUDGET`)이며, 나머지 예산을 저장 세션 조회와 후속 단계에 남긴다. 이번 주기의 due 채널에서 최근 15분 안에 LIVE로 관측된 세션과, 최근 15분 안에 관측됐고 30분 안에 시작할 UPCOMING 세션만 쓴다. Holodex 응답이 없으므로 provider 응답으로 후보를 취소하지 않는다. 추가 외부 호출·재시도는 없다. |
| 종단 | persisted source가 없거나, 세션 조회가 실패했거나, 세션이 0건이면 Holodex 오류를 그 check 주기의 오류로 반환한다. |
| Telemetry | `hololive_alarm_youtube_persisted_live_sessions_total{result="holodex_error_continued",status="all"}`와 Warn 로그 "YouTube Holodex live status source failed; continuing with persisted live sessions"(`channel_count` 포함). 두 기록은 실제로 계속한 주기에만 남고, 종단 조건이면 반환된 check 주기 오류만 기록된다. Holodex provider는 같은 실패를 따로 WARN/ERROR로 남기지 않고, 재시도 계층은 수송 실패의 중간 재시도를 Debug로 남긴다. 재시도 상한 도달·429·5xx 응답·circuit 전이는 재시도 계층이 별도 WARN/ERROR로 남긴다. |
| Owner | hololive-bot alarm-worker live checker(`crates/alarm-checker/src/`) |
| 검토 조건 | Holodex 없이 live 상태를 판정하는 단일 원천이 생기면 이 예외를 지운다. `holodex_error_continued`가 늘어나는데 알림 누락 보고가 있으면 한도(15분·30분)를 다시 검토한다. |

## Response

`Envelope`(`crates/model/src/contracts/alarm.rs`)는 성공이면 `{"success":true,"data":…}`, 실패면 `{"success":false,"error":"<code>","message":"<문구>"}`이다.
빈 `error`·`message`와 없는 `data`는 생략한다.

Dispatch publish has no response body; delivery outcome is represented by delivery row state, retry metadata, claim release, and dispatcher logs/metrics.

## Error codes

| Code | HTTP status | Meaning | Consumer behavior |
|---|---:|---|---|
| `invalid_request` | 400 | malformed body, or a field that fails validation (`message` names it) | fix caller input |
| `alarm_store_unavailable` | 503 | the subscription store (PostgreSQL) failed; counts and lists are not replaced with empty values | retry/manual diagnosis |
| Invalid stored payload | n/a | consumer cannot decode the event payload or delivery context | delivery moves to `dlq` with the decode error |

## Timeout and retry policy

- HTTP client timeout: 10 seconds for alarm client.
- HTTP/H3 options are passed explicitly from the consuming plane's loaded config's `internal_h3` (`hololive/hololive-api/src/config/load.rs`, `load_internal_h3_options`).
  The client constructor does not reread the environment, and failed HTTPS/H3 configuration is a startup error.
  Each plane owns transport cleanup.
- Dispatch claim: consumer는 row lease로 due `pending`/`retry` delivery를 claim합니다.
  빈 claim 뒤에는 publisher의 프로세스 내 신호를 기다립니다.
  대기 상한은 worker profile `alarm_dispatch.idle_backoff_min_ms`에서 시작해 시간 초과마다 `idle_backoff_max_ms`까지 두 배로 늘고, 처리한 행이 있거나 깨워지면 다시 `idle_backoff_min_ms`로 돌아갑니다.
  `wakeup_enabled`가 false이면 `poll_interval_ms`만큼 잠듭니다([Delivery Outbox Wakeup](../QUEUE_AND_PUBSUB_CONTRACTS.md#delivery-outbox-wakeup)).
- 발송 시도: `alarm_dispatch` executor `attempt_timeout`은 Iris admission 호출(SDK admission 재시도 포함)과 공식 봇 발송에 걸립니다.
  `lease_ms`보다 짧아야 합니다.
  공식 봇 발송이 시한 안에 읽을 수 있는 결과를 돌려주지 않으면 다시 보내지 않고 격리합니다.
- handoff 확인 기한: `handoff_horizon_ms`(필수, `attempt_timeout` 이상)가 발송 정산의 첫 확인 예약과 handoff reconciler 지평을 정합니다.
  Iris의 모든 답장 작업자는 발송 슬롯 하나를 `messageSendRate` 간격으로 나눠 씁니다.
  이미지는 간격이 최소 1000ms이고, 텍스트 다음 슬롯은 그 텍스트의 완료 시각부터 셉니다.
  따라서 이 기한은 일괄 발송의 대기열 소진 시간과 bridge의 종결 대기를 더한 것보다 길어야 합니다.
- handoff 확인: handoff를 확인하지 못한 `sent` 단위는 `alarm-dispatch-handoff-reconciler`가 [Iris handoff reconciliation](#iris-handoff-reconciliation) 규칙으로 확인합니다.
  sender는 handoff를 기다리지 않습니다.
- stale `sending` 격리: `quarantine_threshold_ms`는 `lease_ms` 이상이어야 합니다.
  프로필 검증이 더 작은 값을 기동 시 거부하고, dispatch consumer도 생략·0·음수를 포함해 lease보다 작은 기준을 lease에서 계산한 값으로 바꾸지 않고 생성 오류로 거부합니다.
- Retry: a failed delivery returns to `retry` with `next_attempt_at` set from the transition's single database clock plus `retry_after_ms` (members of one send unit share it); the claimed delivery carries only `attempt` as retry metadata, while `last_error` and optional `last_error_code` stay in the delivery row.
- `last_error_code` is one of `timeout`, `canceled`, `http_4xx`, `http_5xx`, `network`, `pg`, `payload`, `unknown`, the recovery codes `lease_expired`, `stale_sending`, and `lease_released`, the handoff reconciliation codes `handoff_failed`, `handoff_room_not_joined`, `handoff_outcome_unknown`, `handoff_status_missing`, and `handoff_unconfirmed`, or `room_paused` for a delivery inserted `cancelled` because its room was paused.
  The handoff codes are `Code` in `crates/store/src/iris/handoff.rs`, shared by the alarm dispatch and YouTube ledgers and the hololive-api bot reply outbox (`last_error`).
  The three ledgers share the verdict table `decide` in the same file.
  Alarm dispatch and YouTube also share one reconciler (`Reconciler` in `crates/alarm-core/src/handoff.rs`) and its check ladder (`next_step`), while the bot plane has its own reconciler and ladder.
  Each ledger keeps its own retry budget and settlement.
  Existing consumers may ignore this optional field.
- DLQ and quarantine are delivery states (`dlq`, `quarantined`) in `alarm_dispatch_deliveries`; the event payload stays in `alarm_dispatch_events`.
  Replay uses the audited requeue in [admin dispatch operations](../runbooks/admin-dispatch-operations.md).
  Only while the admin API is unavailable may an operator run the audited requeue SQL in the [alarm-worker runbook](../runbooks/alarm-worker.md#alarm-dispatch-pg-ledger).

## Compatibility policy

- A new envelope version requires the dispatch consumer to decode both versions before any producer emits it; the publisher currently writes only `VERSION`.
- Stored event payloads of `dlq`/`quarantined` deliveries must stay intact before changing replay tooling.
- Existing `/internal/alarm/*` routes and shared DTOs are preserved with `alarm-worker` as their provider.
  API bot/admin clients use that provider; admin-facing `/api/holo/*` routes remain API-owned.

## Tests

- Contract constants: `crates/model/src/contracts/alarm/tests.rs` and `crates/model/src/contracts/alarm/subscription/tests.rs` (`cargo test -p hololive-model --lib -- contracts::alarm`)
- Payload fixtures: `crates/alarm-core/src/payload/fixtures/*.json`; decode and canonical validation tests: `crates/alarm-core/src/payload/tests.rs` (`cargo test -p hololive-alarm-core --lib -- payload::`)
- Publish validation: `crates/alarm-core/src/ledger/tests/publish.rs` (`cargo test -p hololive-alarm-core --lib -- ledger::tests::publish`)
- Dispatch outbox and canonical clock: `crates/alarm-core/src/ledger/tests/*.rs` (`cargo test -p hololive-alarm-core --lib -- ledger::tests`)
- Actual subscription service and worker/client roundtrip: `crates/alarm-sources/src/subscription/tests.rs` (`cargo test -p hololive-alarm-sources --lib -- subscription::tests`) and `crates/api-shared/src/alarmhttp/tests.rs`.
- Run `RUST_GATE_PACKAGES="hololive-alarm-dispatch hololive-alarm-youtube" bash scripts/ci/rust-gate.sh` for the runner and formatter tests with disposable fixtures. See `crates/alarm-dispatch/src/runner/tests/*.rs` and `crates/alarm-youtube/src/youtube/engine/tests/*.rs`.
- HTTP handler: `crates/alarm-sources/src/subscription/tests.rs` (`internal_routes_refuse_invalid_requests_and_report_an_unavailable_store`)
- HTTP client: `crates/api-shared/src/alarmhttp/tests.rs` (`cargo test -p hololive-api-shared --lib -- alarmhttp::tests`)
- Alarm route registrar: `crates/alarm-sources/src/subscription/tests.rs` (`internal_routes_serve_the_subscription_contract`)
- Handler/client envelope roundtrip: `crates/api-shared/src/alarmhttp/tests.rs` (`failed_envelopes_and_statuses_surface_their_codes`)
- Member subscription HTTP roundtrip: `crates/alarm-sources/src/subscription/tests.rs` (`internal_routes_serve_the_subscription_contract`)
- Member selection and fail-open: `crates/alarm-sources/src/subscription/tests.rs` (`subscribing_merges_kinds_and_reports_only_new_ones`) and `crates/alarm-youtube/src/youtube/resolver/tests.rs`
