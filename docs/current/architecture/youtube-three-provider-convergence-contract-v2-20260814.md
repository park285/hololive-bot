# YouTube Three-Provider Convergence — Code-Level Architecture and Implementation Contract v2.1

## 문서 상태

이 문서는 `park285/hololive-bot`의 로컬 스냅샷에 포함된 다음 두 문서를 코드 수준으로 대체하는 규범 문서다.

- `docs/current/architecture/youtube-three-provider-observation-target-20260814.md`
- `docs/current/plans/2026-08-14-youtube-three-provider-convergence.md`

기존 Community vertical slice의 `legacy/shadow/authoritative`, 중앙 singleton collector, `youtube-producer` consumer 구조는 중간 WIP일 뿐이며 최종 branch에 남기지 않는다. 이 문서는 목표 구조와 구현 순서를 함께 소유한다. 실제 target code, migration 적용, 배포 완료를 주장하지 않는다.

이 문서에서 `MUST`, `MUST NOT`, `SHOULD`는 구현 계약을 뜻한다. production migration, deploy, restart, live data 변경은 별도 승인 없이는 수행하지 않는다.

2026-09-29 채널 통계 퇴역과 저장 구조 변경은 [API runbook](../runbooks/hololive-api.md#youtube-관측-저장-구조-전환)을 따릅니다. 아래 DDL 예시는 초기 설계이며 현행 물리 스키마는 migration manifest와 schema snapshot이 소유합니다. payload는 kind/schema/canonical profile별 공유 JSONB(LZ4), 32바이트 digest와 8바이트 FK로 저장하며 슬롯별 관측·오류·알림 의미는 유지합니다.

2026-10-28 개정: source observation 수동 replay 파이프라인(요청 표 `source_observation_replay_requests`, `RequestReplay`, `ProcessNextReplay` loop, `YOUTUBE_PLANE_REPLAY_*`, replay audit retention, `source_observation_queue.replay_count`)을 migration 351에서 삭제했습니다. 운영 생산자(CLI·route)가 한 번도 생기지 않았기 때문입니다. 이 문서에서 replay 요청·재활성화·replay audit를 서술하는 §9.5·§12와 구현 순서(§18)·시험 표(§19)의 해당 항목은 초기 설계 기록이며 현행 계약이 아닙니다. replay epoch(`source_observation_replay_epoch`)는 claim 시점의 pre-epoch dead-letter 경계로 남습니다.

### 근거와 신규 설계 결정의 구분

제공된 snapshot에서 직접 확인된 사실은 다음과 같다.

- Community WIP는 authority fence, checkpoint, observation outbox와 producer consumer를 사용한다.
- current publish repository는 checkpoint의 observation key/payload hash/generation이 같으면 후속 observation 발행을 생략한다.
- producer는 Community 외에도 videos, shorts, live, channel stats와 photo sync를 소유한다.
- 기존 target refresher에는 5초 refresh와 30초 empty/cache grace 동작이 존재한다.
- `hololive-api` bot/admin/llm plane은 각각 bounded PostgreSQL pool을 소유하며 제공된 코드의 default max는 4다.
- repository blocking gate는 `./build-all.sh --no-bump`와 `PRE_PUSH_MODE=full ./scripts/ci/pre-push-gate.sh`다.

이 문서가 개선안으로 새로 고정하는 결정은 다음과 같다.

- immutable evidence와 mutable processing queue를 분리한다.
- PostgreSQL scheduled slot은 same-run retry identity를, monotonic fence epoch는 stale holder 차단을 소유한다.
- payload가 같아도 다음 successful collection slot은 새 observation을 발행한다.
- target projection은 staging/current generation으로 원자 교체한다.
- scoped absence에는 typed coverage, strict newer-time, 서로 다른 slot의 2회 확인과 grace를 요구한다.
- grace가 지난 뒤 새 observation이 없어도 DB due-finalizer가 LIVE end candidate를 재평가한다.
- profile/photo는 provider precedence와 arrival-order last-write-wins를 사용하지 않는다.
- pool, worker, retention 기본값은 초기 구현값이며 representative capacity gate 없이 성능 개선으로 주장하지 않는다.

### 근거와 새 규범 선택의 구분

첨부 snapshot이 직접 지지하는 사실은 현재 Community intermediate slice, migration `144` WIP, producer의 stats/live/videos/shorts/profile/photo 책임, AP producer topology와 기존 targeted test 결과다. 반면 아래 값은 snapshot에 이미 존재하는 운영값이라고 주장하지 않는 **v2.1 초기 규범 default**다. 구현 시 settings와 regression test로 고정하며 변경하려면 같은 수준의 contract review가 필요하다.

- `source_event_at` 미래 skew default `5m`, 허용 설정 범위 `0..15m`
- scoped absence 기반 tombstone/end에 필요한 서로 다른 complete-negative slot 최소 `2`개
- API YouTube plane 초기 pool/worker/claim 예산 `4/2/4`, 공용 DB operation concurrency `3`과 transaction/lease 관계

retention 기간, 기존 product grace, provider별 request budget처럼 snapshot이 정확한 수치를 제공하지 않은 항목은 임의 숫자를 만들지 않고 inventory와 측정을 implementation prerequisite로 남긴다.

### 이전 리뷰 finding closure

| 이전 finding | 이 문서의 닫는 계약 | 소유 section |
|---|---|---|
| 반복 snapshot/sample identity 손실 | DB `scheduled_for` slot identity, `evidence_sha256`, payload가 같아도 다음 slot 보존 | 4, 6, 10 |
| stale collector publish race | PostgreSQL monotonic `fence_epoch`와 publish-time row lock predicate | 8 |
| coverage·clock·LIVE 종료 모호성 | typed coverage relation, absence capability, effective clock, DB grace, two-slot scoped absence | 5, 6, 13.3 |
| target stale/empty/disable 모호성 | staging/current/retired generation의 atomic swap과 `valid_until` | 7 |
| profile/photo arrival-order 의존 | field presence/validity/stability reducer와 media identity 규칙 | 13.6, 13.7 |
| collision DLQ 불가능 | immutable evidence와 별도 bounded collision audit | 9.3, 9.4, 10.2 |
| retention/replay·manifest/grant 누락 | queue/evidence 수명 분리, replay audit, migration manifest·grant test | 9, 12, Tasks 1·8 |
| API pool/readiness budget 누락 | dedicated bounded pool, worker/claim/lease validation, degraded/readiness 분리 | 14 |
| canonical gate 누락 | repository full pre-push와 stack gate를 blocking으로 명시 | Task 10 |

### 수용 후 v2.1 보정

| 재검토 finding | v2.1 계약 |
|---|---|
| 동일 projection의 5초 generation churn | normalized hash와 row count가 같으면 generation을 유지하고 validity만 갱신 |
| kind별 lease와 multi-kind batch 충돌 | collection job kind와 observation kind를 분리하고 subject bundle을 허용 |
| 장기 중단 뒤 과거 slot 누적 | DB `date_bin` 기반 missed-slot coalescing으로 최신 due boundary 하나만 수집 |
| explicit end와 scoped absence predicate 혼합 | explicit end/cancel validity와 scoped absence eligibility를 별도 판정 |
| due-finalizer/conflict 저장소 누락 | live reconciliation head와 reconciliation conflict audit를 migration에 포함 |
| profile/photo 결정 미완료 | stability 설정 미확정 시 canonical change를 disable |
| pool validation이 보조 loop를 누락 | plane 전체 DB operation이 max 3인 공용 semaphore를 통과 |
| audit table bounds 누락 | text/hash/vocab/FK/terminal-shape constraint를 migration contract에 포함 |

## 1. 사용자 가시 결과와 핵심 invariant

최종 branch는 다음 결과를 만족해야 한다.

1. evidence provider는 `holodex`, `youtubejs`, `hololive_official` 세 개다.
2. provider 이름은 provenance와 capability를 나타낼 뿐, primary/fallback/authority 우선순위를 나타내지 않는다.
3. 동일한 evidence 집합은 도착 순서와 collector instance에 관계없이 같은 canonical state와 notification intent를 만든다.
4. `youtube-collector`는 AP fleet에서 외부 수집, 정규화, collection lease, checkpoint, observation publish만 소유한다.
5. `hololive-api` YouTube plane만 canonical YouTube state, domain watermark, notification intent와 retention을 소유한다.
6. `alarm-worker`만 proactive notification delivery와 Iris/Kakao egress를 소유한다.
7. `youtube-producer` binary, module, Compose profile, systemd helper, runtime registration, PGO inventory와 current runbook은 최종 branch에서 제거한다.
8. collector publish와 collection checkpoint는 한 PostgreSQL transaction이다.
9. API canonical write, notification intent, observation completion은 한 PostgreSQL transaction이다.
10. collection job의 stale holder는 PostgreSQL의 단조 fencing epoch로 publish가 차단된다.
11. queue, worker, batch, retry, payload, DB pool과 외부 요청은 모두 bounded다.
12. provider outage, timeout, parse drift, partial pagination, continuity gap은 negative evidence가 아니다.
13. 채널 통계 기능과 과거 통계 replay는 제거한다. profile/photo와 알림 구독은 유지한다.
14. migration `144`가 production 미적용이라는 전제가 확인된 경우에만 direct rewrite하며 compatibility migration이나 dual writer를 만들지 않는다.

## 2. Runtime 및 코드 소유 경계

| Runtime | 소유 | 금지 소유 |
|---|---|---|
| `youtube-collector` | external clients, provider adapters, fixture-backed parsing, normalization, collection target read, DB job lease/fence, bounded scheduling, rate limit/retry/cooldown, checkpoint, observation publish, provider health | canonical tables, live transition, domain watermark, notification intent/outbox, profile/photo 최종 선택, proactive egress |
| `hololive-api` YouTube plane | target projection, observation claim/finalize, source-neutral reconciliation, canonical writes, notification intent, conflict/provenance, replay, retention, YouTube plane health | external scraping, provider precedence, proactive egress |
| `alarm-worker` | notification claim, rendering, retry, delivery ledger, Iris/Kakao egress | external collection, YouTube canonical detection write |

규범 파일 경계는 다음과 같다.

```text
hololive/hololive-shared/src/contracts/sourceobservation/
  envelope.rs
  canonical.rs
  coverage.rs
  community.rs
  lists.rs
  live.rs
  livecheck.rs
  profile.rs
  schedule.rs

hololive/hololive-collector/src/publish/                         # collector 발행
  publisher.rs
  repository.rs
  queries/*.sql

hololive/hololive-api/src/youtube/sourceobservation/             # API 소비
  claim.rs
  finalize.rs
  retention.rs
  consumer/
  queries/*.sql

hololive/hololive-api/src/youtube/reconcile/
  content/
  live/
  profile/
  photo/
  schedule/

hololive/hololive-api/src/youtube/community/

hololive/hololive-collector/src/
  runtime/
  joblease/
  holodexcollector/
  officialcollector/
  youtubejscollector/

hololive/hololive-api/src/youtube/
  runtime/
  targetprojection/
```

실제 repository에 이미 더 좁은 owning package가 있으면 그 owner를 유지하고 위 이름을 기계적으로 추가하지 않는다. 다만 contract, collector adapter, reconciler, API runtime orchestration의 경계는 섞지 않는다.

금지 import는 architecture gate로 고정한다.

- collector package는 canonical repository, notification outbox writer, alarm service를 import하지 않는다.
- reconciler package는 Holodex/YouTube.js/Official client나 provider parser를 import하지 않는다.
- alarm-worker는 observation publish/claim repository를 import하지 않는다.
- API YouTube plane은 producer `internal` package를 import하지 않는다.

## 3. Provider와 observation kind 계약

### 3.1 Provider

```go
type Provider string

const (
    ProviderHolodex          Provider = "holodex"
    ProviderYouTubeJS        Provider = "youtubejs"
    ProviderHololiveOfficial Provider = "hololive_official"
)
```

Provider 지원 범위는 capability matrix로 선언한다. capability는 어떤 evidence를 발행할 수 있는지를 뜻하며 canonical 우선순위가 아니다. 지원하지 않는 provider/kind 조합은 empty observation을 만들지 않는다.

### 3.2 Observation kind

```go
type ObservationKind string

const (
    KindCommunityPage  ObservationKind = "community_page"
    KindVideoList      ObservationKind = "video_list"
    KindShortsList     ObservationKind = "shorts_list"
    KindLiveSnapshot   ObservationKind = "live_snapshot"
    KindChannelProfile ObservationKind = "channel_profile"
    KindChannelPhoto   ObservationKind = "channel_photo"
    KindSchedule       ObservationKind = "schedule_snapshot"
)
```

`channel_profile`은 handle, description, country, joined date 같은 profile 필드를 소유하고, `channel_photo`는 avatar/banner variant를 소유한다. 시청자 표본은 생산·소비·재처리 계약에 포함하지 않는다.

### 3.3 초기 capability matrix

| Provider | Kind | 초기 상태 |
|---|---|---|
| `youtubejs` | community, video, shorts, live, channel profile/photo | fixture로 안정 semantics가 입증된 kind만 enable |
| `holodex` | live, schedule, channel metadata/photo | 실제 API 응답이 제공하고 fixture가 있는 필드만 enable |
| `hololive_official` | schedule | 검증된 Schedule JSON API 범위만 enable |

한 kind를 두 provider가 동시에 지원해도 reducer는 provider 이름을 tie-breaker로 사용하지 않는다.

### 3.4 `!라이브` 채널·영상 확인 관측 (2026-09-26)

방송 탭·Holodex 목록과 absence slot은 LiveQuery의 채널 부재 근거가 아니다. 기존 absence 기반 종료 reducer 정책 자체는 변경하지 않는다.

| 항목 | 채널 확인 | 영상 확인 |
|---|---|---|
| provider / kind | `youtubejs` / `channel_live_check` | `youtubejs` / `video_live_check` |
| schema / generation | `1` / `1` (기존 kind 세대 불변) | `1` / `1` |
| subject / typed coverage | 채널 ID / `{channel_id}` | 영상 ID / `{video_id}` |
| job | `youtubejs_channel_live_check` (`channel_live_check` 전용 독립 lease) | `youtubejs_video_live` |
| RPC | `/v1/channel_live_check` | `/v1/video_live_check` |
| 대상 | 활성 operational roster의 채널 | 해당 roster의 canonical LIVE 중 head의 LIVE positive effective/seen 시각이 신선하지 않은 영상 |
| 재확인 | 모든 결과 2분, 기존 live_snapshot cadence와 동일 | PUBLIC·MEMBERS_ONLY·PUBLIC_UNAVAILABLE·UNKNOWN 모두 2분; 종료 또는 신선한 positive 확보 후 다음 projection에서 제외. 예외(v7.2.9): identity를 확인할 수 없는 UPCOMING은 head의 `unresolvable_since`부터 10분·1시간·24시간 경계에서 기본 주기의 5·15·30배(10·30·60분)로 늦춘다 |
| 만료 | `min(5분, 2×poll_interval+30초)` | 동일; 기본 270초 |
| 물리 요청 상한 | resolve_url 1회 + 선택 영상 player 최대 1회 | player 1회 |
| completeness / continuity | 알려진 결과 COMPLETE, UNKNOWN은 UNKNOWN / NOT_APPLICABLE | 알려진 결과 PARTIAL, UNKNOWN은 UNKNOWN / NOT_APPLICABLE |
| absence 권한 | POSITIVE_ONLY; reducer 호출 금지 | POSITIVE_ONLY; absence slot 생성 금지 |

2026-09-30 수명 정합성 개정은 명시적 사용자 승인에 따라 영상 확인 schema 2/generation 2와 YouTube.js snapshot generation 3을 추가합니다. 위 표는 2026-09-26 최초 계약입니다. 채널 확인 열은 현행입니다. 영상 확인 열의 schema/generation 칸과 대상 칸은 이 개정을 따르며, 그 밖의 영상 확인 칸보다 아래 항목이 우선합니다. 현행 영상 확인 대상은 활성 operational roster 채널의 LIVE 영상과, 검토 결정이 없는(`reviewed_at IS NULL`) UPCOMING 중 예정 시각이 지난 영상 또는 예정 시각이 없는 `legacy_unknown` 영상입니다(`hololive/hololive-api/internal/planes/youtube/runtime/queries/live_check_videos.sql`). positive·가용성 관측의 신선도는 대상 포함 여부가 아니라 확인을 시작할 수 있는 시각(`NotBefore`)을 정합니다. 영상 확인 schema 1/generation 1과 YouTube.js snapshot generation 2는 2026-10-06 운영 저장행을 정리·확인한 뒤 consumer 지원 항목을 제거해 API가 받지 않습니다. 영상 확인 schema 1 decoder도 제거했고, snapshot generation 2 decoder는 현행 Holodex 계약이 쓰므로 남아 있습니다([canonical JSON 계약](../contracts/source-observation-canonical-json-v1.md), [폐기 기록](../plans/2026-10-06-verified-refactoring.md)). 현행 영상 확인 세대의 차이는 아래 항목을 따릅니다. 세대 활성화는 API·DB 준비와 분리한 승인된 cutover이며 채널 확인과 Holodex 세대는 바꾸지 않습니다.

- 새 영상 세대는 지난 UPCOMING·출처 미상도 기존 lease·projection·1,000건 상한 안에서 확인합니다. LIVE가 우선이며 미래 UPCOMING 전수 polling과 새 retry/worker를 추가하지 않습니다.
- 요청 영상·canonical 채널 identity, 신뢰와 현재 사실의 무모순성, 관측 시각 이하의 유효 ended_at, 더 새로운 positive/pending 부재를 확인한 영상별 명시적 종료만 시작 미관측 수명을 정산합니다. LIVE positive clock이 없는 이 시작 미관측 경로는 ended_at 이후의 positive가 grace 안에서 관측된 동안만 종료를 미루고, grace가 지나도록 더 새로운 positive가 없으면 공급자 지연으로 보고 끝냅니다(2026-10-08 개정. 이전의 신선도 없는 ended_at 직접 비교는 1초 송출 뒤 공급자가 잠시 UPCOMING을 유지한 영상을 영구히 남겼습니다). 기존 LIVE positive가 있는 경로는 관측 시각 이후 positive가 없으면 일반 명시적 종료 계약(관측 시각 기준 positive 비교와 grace)을 따릅니다. 수집 예정 시각을 EffectiveAt으로 쓰는 provider positive가 실제 ended_at보다 늦다는 이유로 종료를 거부하지 않습니다. 시작 근거가 없으면 started_at·positive clock은 NULL이며 과거 시작 알림을 만들지 않습니다.
- optional `scheduled_at`과 `waiting_state_confirmed`는 같은 raw player 요청의 실제 예정 시각과 대기 상태를 뜻합니다. 기존 정본 일정으로 보충하지 않습니다. 현재 LIVE·검증된 UPCOMING만 observed/head의 정상 positive 경로로 들어갑니다. UNKNOWN·비공개·목록 누락·예정 시각 경과만으로 종료/취소하지 않습니다.
- snapshot generation 3의 `query`는 실제 `streams` 질의의 channel/status 범위·page_count·exhausted·access_restricted를 증명합니다. 반환 상태 집합과 scope는 독립입니다. 한 페이지의 현행 호출 예산에서 continuation 또는 미확정 종료·접근 제한이 남으면 PARTIAL이며 absence 종료에 사용할 수 없습니다.
- canonical `lifecycle_origin`은 metadata_only/observed/legacy_unknown이며 메타데이터 merge는 출처를 낮추지 않습니다. 실제 head 상태 충돌·LIVE/head 누락·observed UPCOMING/head 누락은 계속 결함입니다. `youtube_live_review_receipts.closed_unresolved`는 정확한 현재 원본 digest CAS로 기록하는 검토 결정으로 원본을 바꾸거나 전송 성공·ENDED를 뜻하지 않습니다. 기록 뒤에는 수명 사실(상태·일정·출처·positive·종료/부재 근거·가용성 판정)이 바뀌면 기존 검토의 면제를 해제하고, 관측·갱신 시각과 무시한 부재 slot 증가만으로는 해제하지 않습니다([services/collector.md](../services/collector.md)).

새 확인 RPC는 전용 단일 시도 transport를 사용한다. 기존 feed·schedule transport의 재시도 정책은 바꾸지 않는다. HTML, 추가 browse, 다른 provider, 자동 재시도로 판정을 보완하지 않는다. 채널 RPC와 기존 live_snapshot fetch는 독립적으로 성공·실패를 기록한다. 한쪽의 실패가 다른 쪽의 유효 관측을 버리거나 completeness를 승격시키지 않는다. 새 확인의 요청 실패도 해당 subject의 UNKNOWN(`request_failed`)으로 관측하여, 이전 공개 불가 판정을 재확인 실패 뒤 계속 적용하지 않는다. 취소·lease 상실 때는 기존 publish fence를 우회하지 않는다.

`youtubejs_channel_live`는 `live_snapshot`만 발행한다. 채널 확인은 별도 job key·lease·scheduled_for로 COMPLETE/DEFERRED를 진행한다. 방송 탭의 같은-slot 재시도가 성공한 확인의 다음 2분 슬롯을 막거나 이미 발행한 확인을 다시 요청하게 하지 않는다. 같은 `channel_live_check`를 두 job에서 발행하는 호환 경로는 없다.

#### 원시 사실과 payload

- `ChannelLiveCheckV1`: `channel_id`, `outcome` (`LIVE_VIDEO`, `UPCOMING_VIDEO`, `CHANNEL_PAGE`, `UNKNOWN`), 선택된 `selected_video_id`(선택 시), `channel_identity_confirmed`, `unknown_reason`(UNKNOWN일 때), `coverage`.
- `VideoLiveCheckV1`: 요청 `video_id`, 응답 `channel_id`(없으면 생략), `identity_confirmed`, optional boolean `is_live`, `is_live_now`, `is_upcoming`, `is_live_content`, `is_private`, `has_live_broadcast_details`, optional RFC3339 `started_at`, `ended_at`, `availability` (`PUBLIC`, `MEMBERS_ONLY`, `PUBLIC_UNAVAILABLE`, `UNKNOWN`), `method` (`player_public`, `player_members_only`, `player_private`, `unknown`), `unknown_reason`, `coverage`. absent와 false를 합치지 않는다.
- UNKNOWN 사유 어휘: `identity_missing`, `identity_mismatch`, `contradictory_fields`, `structure_unrecognized`, `not_waiting_state`, `login_required_unclassified`, `error_unclassified`, `request_failed`, 영상 가용성만 불명확한 `availability_unclassified`. 서로 다른 판정 단계의 실패는 첫 실패 사유로 기록한다.
- 순서는 identity → boolean·시각 사실 → 모순 → 가용성이다. video ID는 요청 subject와 일치하고 channel ID가 있어야 identity가 확인된다. consumer는 다시 canonical session의 channel ID와 대조한다. 미확인·불일치 관측은 수명 상태를 바꾸지 않는다.
- `/navigation/resolve_url`의 정상 `endpoint`가 `WEB_PAGE_TYPE_CHANNEL`이며 `browseEndpoint.browseId`가 요청 채널과 같을 때만 CHANNEL_PAGE다. watch endpoint는 player의 영상·채널 identity를 확인한다. `isUpcoming=true`, `isLiveNow=false`, LIVE가 아님, 유효한 시작 예정 시각과 `LIVE_STREAM_OFFLINE`/offline slate의 대기 상태가 확인될 때만 UPCOMING_VIDEO다. LIVE 사실이면 LIVE_VIDEO, 그 외는 UNKNOWN이다. 음성은 CHANNEL_PAGE와 UPCOMING_VIDEO뿐이다. LIVE_VIDEO 자체를 reducer로 보내지 않는다.
- player의 `isLive=true` 또는 `isLiveNow=true`는 현재 LIVE 사실이다. 둘이 명시적으로 반대이거나, LIVE와 upcoming/종료 시각이 공존하거나, 종료가 시작보다 이르거나 관측 시각보다 미래면 UNKNOWN이다. `isLive` 생략과 `isLiveNow=false`, 유효한 `endTimestamp`는 종료 근거다. `isLiveContent=false`와 liveBroadcastDetails의 공존은 최초공개이며 일반 업로드로 버리지 않는다.
- `UNPLAYABLE`은 LIVE·종료 모두에서 관측되므로 상태 코드로 수명/가용성을 정하지 않는다. 정확한 identity와 구조화된 `playerLegacyDesktopYpcOfferRenderer`는 MEMBERS_ONLY다. 이 renderer와 LOGIN_REQUIRED/ERROR 제한이 없고 원시 `isPrivate=false`가 확인되면 PUBLIC이다. 정확한 identity와 원시 boolean `isPrivate=true`가 확인된 경우만 PUBLIC_UNAVAILABLE(`player_private`)를 수용한다. 이는 pinned parser의 `!!isPrivate`가 아니라 원시 필드 검사다. 2026-10-08 운영 실측에서 익명 응답은 비공개·삭제 영상에 `videoDetails`와 `isPrivate`를 주지 않아 `identity_missing` UNKNOWN만 남겼으므로 익명 수집은 이 분류에 도달하지 않는다. 필드가 없는 비공개·삭제 응답을 이 분류로 승격하지 않는다.
- `LOGIN_REQUIRED`, `ERROR`, `messages`, 일반 error renderer와 번역된 reason 문자열만으로 PUBLIC_UNAVAILABLE을 만들지 않는다. 로봇 확인·identity 부재·미지 구조는 UNKNOWN이다. PUBLIC_UNAVAILABLE은 LIVE로 승격하거나 ENDED로 바꾸는 근거가 아니다. 확인된 현재 LIVE 또는 identity가 맞고 유효한 ended_at만 기존 positive/명시적 종료 경로로 들어간다. 가용성 필드만 없는 `availability_unclassified`는 이미 확인된 수명 사실을 버리지 않으며, 그 밖의 UNKNOWN 사유는 수명 전이를 허용하지 않는다. 유일한 예외는 해소 불가 영상 종료(2026-10-08 개정, v7.2.8)다. 시작을 관측한 LIVE 세션(`LastLivePositiveAt` 존재)의 영상 확인이 `identity_missing`이면 head의 `unresolvable_since`에 첫 관측 시각(EffectiveAt)을 두고(`UNRESOLVABLE_TRACKED`), 그 뒤 ① 첫 관측부터 `YOUTUBE_PLANE_LIVE_UNRESOLVABLE_GRACE_SECONDS`(기본 600초, 0–24h) 이상 `identity_missing`이 이어지고 ② 같은 채널의 `youtube_channel_live_checks` 최신값이 identity 확인된 `CHANNEL_PAGE`·`UPCOMING_VIDEO`이며 effective_at이 마지막 LIVE positive 이후이고 영상 확인 예정 시각 ±5분 안이며 ③ 관측 시각 이후의 positive가 없고 마지막 LIVE positive의 seen_at + 종료 grace가 지났을 때만 `UNRESOLVABLE_VIDEO`로 끝낸다. ended_at은 첫 `identity_missing` 관측 시각(실제 종료의 하한)이고 started_at·positive clock은 유지하며 알림·pending·absence slot을 만들지 않는다. 추적 시작 이후(EffectiveAt ≥ `unresolvable_since`)에 관측된 positive는 `unresolvable_since`를 지우고, 추적 시작보다 이른 관측이 늦게 도착한 positive·시작 미확정 LIVE는 추적을 유지한다(v7.2.10). 추적은 관측 시각 이후의 positive가 없을 때만 시작되고 그 뒤 관측된 positive가 지우므로 저장값은 그대로 지속 시간의 근거다. `identity_mismatch`·`request_failed` 등 다른 UNKNOWN 사유와 UPCOMING 세션은 종료 대상이 아니며(비공개 예약이 공개로 돌아오면 시작 알림이 필요하다), 채널 확인 최신값은 consumer가 읽기만 하고 reducer로 보내지 않는다. UPCOMING은 추적만 한다(v7.2.9): `identity_missing`과 채널 불일치(`identity_mismatch`) 확인이 `unresolvable_since`를 두고(`UNRESOLVABLE_TRACKED`/`UNRESOLVABLE_RETAINED`), positive가 지우며, head가 없는 `metadata_only`·`legacy_unknown` UPCOMING은 미확정 메타데이터가 authoritative head의 근거가 아니므로 추적하지 않고 기존 `IDENTITY_UNCONFIRMED`·`IDENTITY_MISMATCH` 결정을 남긴다(v7.2.10), projection이 `live_check_videos.sql`로 읽은 추적 기간을 UPCOMING 영상 확인 target의 `poll_interval_ms`에 반영한다(10분 미만 2분, 1시간 미만 10분, 24시간 미만 30분, 그 뒤 1시간). cadence 변경은 target membership을 새로 시작하므로 단계는 세 번뿐이다. 시작 감지는 채널 스냅샷 positive가 맡으므로 늦춘 재확인은 시작 알림 지연을 만들지 않는다. positive가 추적을 지워 주기가 다시 짧아지면 collector는 IDLE lease를 이전 긴 주기의 `next_due_at`까지 기다리지 않고 현재 주기의 다음 slot에서 재개한다(§7 lease, v7.2.10). LIVE 영상 확인 주기는 그대로이며 검토 영수증 흐름도 바뀌지 않는다. 근거: 비공개·삭제 전환 영상은 익명 player에 `videoDetails`가 없어 `identity_missing`만 남기고, 로봇 확인은 채널 `/live`를 함께 막아 음성을 만들지 못하므로 두 신호의 동시 성립은 그 채널이 지금 공개 방송 중이 아니라는 독립 증거다.

#### canonical·query·retention 경계

- `youtube_channel_live_checks`: 채널별 최신 `outcome`, 선택 영상, identity, UNKNOWN 사유와 observation ID/hash, scheduled/effective/observed/received 시각을 보존한다. `youtube_video_availability`: 영상별 canonical 채널, availability/method/UNKNOWN 사유와 같은 provenance·시각을 보존한다. 두 테이블은 `(effective_at, observation_id)`가 더 새로운 관측만 반영한다. UNKNOWN도 이전 판정을 대체한다. 원시 evidence FK는 `ON DELETE SET NULL`이며 hash/시각은 남는다.
- 새 kind는 source_event_at을 허용하지 않으며 EffectiveAt은 scheduled_for다. 종료 시각은 payload의 ended_at으로만 전달한다. video consumer는 해당 영상 상태만 lock/load하고, 유효한 종료 시각이 있을 때만 PARTIAL explicit-end를 전달한다. 기존 grace·LastLivePositiveAt/SeenAt·pending 보존 조건을 유지한다. 채널 확인과 수명 사실 없는 공개 불가 관측에서는 Reduce/finalizer/pending을 호출하지 않는다. 해석 불가 UNKNOWN 가운데 해소 불가 추적 대상(시작을 관측한 LIVE의 `identity_missing`, head가 있거나 관측 출처인 UPCOMING의 `identity_missing`·채널 불일치)만 해소 불가 사실로 Reduce에 전달하고(위 예외), 그 밖의 UNKNOWN은 Reduce/finalizer/pending을 호출하지 않는다.
- LiveQuery는 유효 projection과 채널 확인 target을 확인하고 scheduled/effective/observed/received 시각 모두 freshness 범위 안의 음성 결과만 coverage로 쓴다. 영상 공개 불가와, 익명 수집에서 비공개·삭제 영상이 남기는 신선한 `identity_missing` UNKNOWN은 같은 시각 경계에서 head·session identity가 정상인 오래된 LIVE만 제외한다(2026-10-08 개정). 신선한 positive는 가용성·채널 음성보다 우선한다. 근거 만료나 `identity_missing` 밖의 UNKNOWN 사유는 다시 차단한다. session=LIVE/head 없음은 계속 차단한다.
- D1(세션·head 모두 없는 EXPLICIT_END), D2(session=ENDED)는 비차단 진단이다. pending을 삭제하지 않으며 ended/head 불일치와 고아 종료 개수를 `live query incomplete` 운영 로그에 남긴다. reducer는 저장된 ENDED 세션(session 행 존재)에 대한 반복 종료·취소 사실을 pending으로 다시 보관하지 않으므로 기존 D2 행은 갱신·삭제 없이 동결된다. 종료 후보가 남지 않은 ENDED 세션의 D2 행은 consumer·finalizer가 읽거나 잠그지 않고 다시 쓰지도 않는다. ENDED pending의 채널과 canonical session 채널이 다르면 각 관련 조회 채널의 `ended_pending_ends`에 남기고 같은 채널이면 한 번만 센다. 채널 간 합계는 관련 채널별 집계이며 고유 pending 행 수가 아니다. 사용자 문구에는 진단·범위 설명을 붙이지 않는다.
- projection은 기존 5초 refresh·원자 generation 교체를 유지한다. stale 영상 선택의 freshness 기준은 해당 SQL의 DB `statement_timestamp()`이며 API가 refresh 전에 캡처한 시각이나 transaction 시작 시각이 아니다. 영상 확인 대상은 stale 전환 뒤 다음 성공 refresh에서 생성하고 종료 뒤 다음 성공 refresh에서 제거한다. 전역 generation 전환으로 폐기되는 in-flight 수집은 기존 fencing 결과이며 새 retry를 만들지 않는다. stale 재진입은 기존 2분 cadence로 확인하며, identity를 확인할 수 없는 UPCOMING만 추적 기간에 따라 늦춘다(v7.2.9).
- 새 두 kind의 evidence retention 기본값은 각각 7일이다. `YOUTUBE_PLANE_RETENTION_CHANNEL_LIVE_CHECK_DAYS`, `YOUTUBE_PLANE_RETENTION_VIDEO_LIVE_CHECK_DAYS`로 기존 positive-age/승인 검증을 적용한다. 74채널·2분이면 채널 관측은 하루 53,280건, 7일 372,960건이다. 운영 저장 비용은 payload/index를 포함해 릴리스 때 확인한다. canonical 최신값은 evidence 삭제와 별개다.
- migration은 contract/target/consumer-offset kind CHECK, 두 generation 행, canonical 테이블·FK 인덱스·runtime 최소 DML grant를 추가한다. scraper에는 canonical 권한을 주지 않는다. API의 supported set·claim kinds·retention을 먼저 준비하고 migration/API → collector fleet 순으로 전환한다. 기존 live_snapshot 세대와 decoder는 바꾸지 않는다. migration 211의 LIVE coverage 부분 인덱스는 LiveQuery 전환 및 다른 소비자 부재 확인 뒤 별도 CONCURRENTLY drop migration으로 제거한다.

공개 불가 판정이 불가능한 private/deleted LIVE는 신선한 `identity_missing`과 채널 음성이 갖춰지면 LiveQuery가 먼저 빈 결과를 확정하고(v7.2.7), 같은 두 신호가 해소 불가 grace 동안 이어지면 `UNRESOLVABLE_VIDEO`로 끝나 영상 확인 대상에서 빠진다(v7.2.8). 채널별 youtubejs 스냅샷은 `ENDED`까지 scope에 넣어 첫 페이지에 continuation이 남으면 PARTIAL이므로 대부분 채널에서 이런 세션은 부재 종료로는 끝나지 않는다. 시작을 관측하지 못한 UPCOMING의 `identity_missing`·`identity_mismatch`는 끝내지 않고 추적 기간에 따라 재확인 주기를 최대 1시간까지 늦춘다(v7.2.9). 정리는 검토 영수증 흐름이 맡는다. 실제 배포·migration 적용·fleet 반영·운영 비교 관측은 별도 승인 사항이다.

## 4. Observation envelope v2

### 4.1 Envelope contract

이 절과 아래 절의 코드 블록은 2026-08 결정 당시의 타입 초안이다. 현재 타입과 직렬화 정본은 §2의 Rust 파일(`envelope.rs`, `canonical.rs` 등)과 [`source-observation-canonical-json-v1`](../contracts/source-observation-canonical-json-v1.md)이다.

```go
type Completeness string

const (
    CompletenessComplete Completeness = "COMPLETE"
    CompletenessPartial  Completeness = "PARTIAL"
    CompletenessUnknown  Completeness = "UNKNOWN"
)

type Continuity string

const (
    ContinuityContiguous    Continuity = "CONTIGUOUS"
    ContinuityGapUnresolved Continuity = "GAP_UNRESOLVED"
    ContinuityNotApplicable Continuity = "NOT_APPLICABLE"
)

type LeaseProof struct {
    JobKey               string    `json:"job_key"`
    CollectionJobKind    string    `json:"collection_job_kind"`
    OwnerInstance        string    `json:"owner_instance"`
    FenceEpoch           int64     `json:"fence_epoch"`
    ProjectionGeneration int64     `json:"projection_generation"`
    ScheduledFor         time.Time `json:"scheduled_for"`
}

type Envelope struct {
    Provider           Provider        `json:"provider"`
    ObservationKind    ObservationKind `json:"observation_kind"`
    SubjectKey         string          `json:"subject_key"`
    ObservationKey     string          `json:"observation_key"`
    SchemaVersion      int16           `json:"schema_version"`
    ContractGeneration int64           `json:"contract_generation"`

    ScheduledFor  time.Time  `json:"scheduled_for"`
    ObservedAt    time.Time  `json:"observed_at"`
    SourceEventAt *time.Time `json:"source_event_at,omitempty"`

    ScopeSHA256  string       `json:"scope_sha256"`
    Completeness Completeness `json:"completeness"`
    Continuity   Continuity   `json:"continuity"`

    Payload            json.RawMessage      `json:"payload"`
    ScheduleObservedAt map[string]time.Time `json:"schedule_observed_at,omitempty"`
    PayloadSHA256      string               `json:"payload_sha256"`
    EvidenceSHA256 string          `json:"evidence_sha256"`

    CollectorInstance string     `json:"collector_instance"`
    Lease             LeaseProof `json:"lease"`
}
```

`received_at`은 collector가 보내지 않는다. PostgreSQL이 insert 시점에 생성한다. collector wall clock은 domain ordering의 SSOT가 아니다.

### 4.1.1 Canonical JSON identity contract

`scope_sha256`, `payload_sha256`, `evidence_sha256`과 `observation_key`의 JSON input은 [`source-observation-canonical-json-v1`](../contracts/source-observation-canonical-json-v1.md)을 사용한다. 이 profile은 RFC 8785/JCS 출력과 일치하는 safe-integer strict subset이며 Go `encoding/json`의 map ordering, number spelling 또는 HTML escaping을 identity 계약으로 사용하지 않는다.

language conformance 기준은 `hololive/hololive-shared/src/contracts/sourceobservation/canonical/testdata/canonical_json_v1.json` 하나다. 허용된 모든 implementation은 fixture의 canonical bytes와 SHA-256을 동일하게 만들고 rejection case를 fail closed해야 한다. profile 변경은 fixture와 source observation contract generation을 함께 version-up한다.

### 4.2 필드 의미

- `subject_key`: kind가 직접 대상으로 삼는 안정 identity다. channel snapshot은 channel ID, 영상 live check는 video ID, global batch snapshot은 `global:hololive-schedule`처럼 contract가 정의한 namespaced subject key다.
- `scheduled_for`: PostgreSQL job lease가 배정한 수집 슬롯이다. snapshot freshness와 retry identity의 SSOT다. collector의 `time.Now()`를 사용하지 않는다.
- `observed_at`: 실제 외부 응답을 수신한 collector 시각이며 latency와 clock-skew 진단에만 사용한다.
- `source_event_at`: provider가 명시적인 event/revision 시각을 제공할 때만 채운다.
- `scope_sha256`: payload 안의 typed coverage를 canonical JSON으로 직렬화한 SHA-256이다.
- `payload_sha256`: kind payload의 canonical JSON SHA-256이다.
- `evidence_sha256`: payload뿐 아니라 scope, completeness, continuity, source event time 같은 reconciliation 의미를 포함한 semantic evidence hash다.
- `collector_instance`, `job_key`, `fence_epoch`, `projection_generation`은 provenance와 stale writer 차단용이며 provider 우선순위가 아니다.

### 4.3 semantic evidence hash

다음 구조를 canonical JSON으로 직렬화해 `evidence_sha256`을 계산한다.

```go
type EvidenceDigestV1 struct {
    Provider           Provider        `json:"provider"`
    ObservationKind    ObservationKind `json:"observation_kind"`
    SubjectKey         string          `json:"subject_key"`
    ObservationKey     string          `json:"observation_key"`
    SchemaVersion      int16           `json:"schema_version"`
    ContractGeneration int64           `json:"contract_generation"`
    ScheduledFor       time.Time       `json:"scheduled_for"`
    SourceEventAt      *time.Time      `json:"source_event_at,omitempty"`
    ScopeSHA256        string          `json:"scope_sha256"`
    Completeness       Completeness    `json:"completeness"`
    Continuity         Continuity      `json:"continuity"`
    PayloadSHA256      string          `json:"payload_sha256"`
    ScheduleObservedAt map[string]time.Time `json:"schedule_observed_at,omitempty"`
}
```

`schedule_observed_at`은 live snapshot에서 helper가 재사용한 예정 시각을 처음 확인한 슬롯 시각이며, video ID별로 담는다. 이 값은 payload 밖 관측 행(`source_observations.schedule_observed_at`)에 두므로 같은 목록을 본 관측은 payload 행 하나를 공유한다. 값이 없으면 digest에서 빠져 이전과 같은 hash가 된다. 같은 시각을 payload 세션과 관측 행에 함께 싣거나, 목록에 없는 video ID·UPCOMING이 아닌 세션·재사용 창 밖 시각을 실으면 거부한다.

`observed_at`, `received_at`, collector instance, job owner와 lease expiry는 semantic hash에서 제외한다. 동일 수집 슬롯의 network retry가 clock 차이만으로 collision이 되지 않게 하기 위함이다.

동일 identity에서 다음 중 하나라도 바뀌면 collision이다.

- payload
- typed coverage
- completeness
- continuity
- source event time
- schema version 또는 contract generation

### 4.4 Kind별 observation identity

공통 unique identity는 다음과 같다.

```text
(provider, observation_kind, subject_key, observation_key, schema_version, contract_generation)
```

`observation_key` 생성 규칙은 kind별로 고정한다.

| Kind | `subject_key` | `observation_key`의 semantic 입력 |
|---|---|---|
| `community_page` | channel ID | `scheduled_for + scope_sha256` |
| `video_list` | channel ID 또는 global group | `scheduled_for + scope_sha256` |
| `shorts_list` | channel ID | `scheduled_for + scope_sha256` |
| `live_snapshot` | channel ID 또는 global group | `scheduled_for + scope_sha256` |
| `channel_profile` | channel ID | `scheduled_for + scope_sha256` |
| `channel_photo` | channel ID | `scheduled_for + scope_sha256` |
| `schedule_snapshot` | group key | `scheduled_for + scope_sha256` |

snapshot key는 다음 helper만 사용한다.

```go
func SnapshotObservationKey(
    provider Provider,
    kind ObservationKind,
    subjectKey string,
    scopeSHA256 string,
    scheduledFor time.Time,
) string
```

이 helper는 canonical tuple의 SHA-256을 반환한다. `scheduled_for`는 DB가 배정한 slot이므로 임의 poll timestamp가 아니다.

결과적으로 다음 계약이 성립한다.

- 같은 payload라도 다음 수집 slot이면 새로운 observation이다.
- 같은 slot의 동일 retry는 하나의 observation으로 멱등 처리된다.
- payload가 같아도 `PARTIAL -> COMPLETE`, `GAP -> CONTIGUOUS`, scope 변경은 collision로 드러난다.

## 5. Typed coverage와 negative evidence

### 5.1 공통 원칙

coverage는 공용 `map[string]any`로 만들지 않는다. 각 payload V1은 자신의 typed coverage를 포함한다. contract validator는 kind별 payload를 strict JSON decode하고 coverage를 검증한 뒤 `scope_sha256`을 재계산한다.

예시는 다음과 같다.

```go
type ChannelListCoverageV1 struct {
    ChannelID string `json:"channel_id"`
    MaxResults int   `json:"max_results"`
    CursorStart string `json:"cursor_start,omitempty"`
    CursorEnd   string `json:"cursor_end,omitempty"`
    Exhausted   bool   `json:"exhausted"`
    Filters     VideoListFiltersV1 `json:"filters"`
}

type GlobalChannelCoverageV1 struct {
    RequestedChannelIDs []string `json:"requested_channel_ids"`
    GroupKey            string   `json:"group_key,omitempty"`
    Filters             LiveFiltersV1 `json:"filters"`
}
```

모든 ID slice는 trim, validate, sort, deduplicate한 뒤 hash한다. caller가 전달한 순서가 scope identity를 바꾸지 않는다.

`cursor_start`·`cursor_end`는 이미 저장된 observation을 strict decode하기 위해 계약에 남아 있지만, youtubejs provider는 채우지 않는다. InnerTube continuation token은 같은 목록이라도 요청마다 달라질 수 있고 수 KB까지 커진다. coverage는 `scope_sha256`과 observation key에 들어가므로, 이 token을 실으면 같은 slot의 재시도가 서로 다른 observation이 되고 512 byte 상한도 넘는다. helper는 token을 cursor 반복 감지에만 쓰고 helper 응답에는 cursor를 싣지 않는다(2026-10-02 7.2.0 회귀와 7.2.1 수정).

### 5.2 completeness와 continuity

negative evidence가 되려면 다음 조건을 모두 만족해야 한다.

```go
func NegativeEligible(meta EvidenceMeta) bool {
    return meta.Completeness == CompletenessComplete &&
        (meta.Continuity == ContinuityContiguous ||
         meta.Continuity == ContinuityNotApplicable)
}
```

`UNKNOWN`, `PARTIAL`, `GAP_UNRESOLVED`는 positive entity를 포함할 수 있지만 부재를 증명하지 못한다.

### 5.3 Pagination

V1은 한 collection run의 모든 page를 성공적으로 읽고 bounded payload limit 안에 합친 경우에만 `COMPLETE` aggregate observation을 publish한다.

- 중간 page 실패, cursor loop, max-page 도달, payload limit 도달은 `PARTIAL`이다.
- partial aggregate가 empty여도 negative evidence가 아니다.
- collector는 실패한 page를 complete-empty로 변환하지 않는다.
- max page와 max payload는 provider adapter config에서 bounded다.
- chunk/manifest protocol은 V1 비범위다. V1 limit을 초과하는 source는 `PARTIAL`로 남기고 별도 versioned contract 없이 임의 chunking을 추가하지 않는다.

### 5.4 Coverage relation

reconciler가 absence를 적용하기 전에 kind별 relation을 계산한다.

```go
type CoverageRelation uint8

const (
    CoverageDisjoint CoverageRelation = iota
    CoverageEqual
    CoverageCovers
    CoverageCoveredBy
)
```

absence 후보 entity에 대해 `Equal` 또는 `Covers`인 complete evidence만 사용할 수 있다. scope 밖 entity는 무시한다. 서로 다른 filter나 time range는 자동으로 동등하다고 보지 않는다.

### 5.5 Kind capability와 absence 권한

provider/kind fixture가 complete absence semantics를 증명했을 때만 해당 adapter를 `SCOPED_ABSENCE` capability로 등록한다. 나머지는 `POSITIVE_ONLY`다.

```go
type AbsenceCapability string

const (
    AbsencePositiveOnly AbsenceCapability = "POSITIVE_ONLY"
    AbsenceScoped       AbsenceCapability = "SCOPED_ABSENCE"
)
```

- `POSITIVE_ONLY` observation은 `COMPLETE`여도 canonical absence/tombstone/end 입력으로 사용하지 않는다.
- Community V1은 upstream page가 전체 역사나 안정 window를 증명하지 않는 한 `POSITIVE_ONLY`다.
- global batch가 요청 channel subset과 실패 channel을 구분하지 못하면 `SCOPED_ABSENCE`를 선언할 수 없다.
- capability matrix는 typed contract와 fixture test가 소유하며 runtime 설정만으로 격상할 수 없다.
- negative reducer는 `NegativeEligible`뿐 아니라 `AbsenceCapability == SCOPED_ABSENCE`를 확인한다.

## 6. Temporal ordering과 clock 계약

### 6.1 세 시각의 역할

| 시각 | 소유 | 용도 |
|---|---|---|
| `scheduled_for` | PostgreSQL collection lease | snapshot/sample freshness와 동일 run retry identity |
| `source_event_at` | provider | 명시적 upstream event/revision ordering |
| `received_at` | PostgreSQL | 도착·처리 lag, grace elapsed, 운영 audit |
| `observed_at` | collector | 수집 latency·clock skew 진단만 사용 |

### 6.2 Effective time

```go
func EffectiveAt(observation Observation) time.Time {
    if observation.SourceEventAt != nil && SourceEventAtAllowed(
        observation,
        DefaultMaxSourceEventFutureSkew,
    ) {
        return observation.SourceEventAt.UTC()
    }
    return observation.ScheduledFor.UTC()
}
```

`source_event_at` 사용 여부는 kind contract에 명시한다. list snapshot의 arbitrary item time을 전체 snapshot effective time으로 승격하지 않는다.

### 6.3 `source_event_at` 신뢰 경계

`source_event_at`은 provider가 명시적으로 제공했다는 이유만으로 무조건 ordering clock이 되지 않는다. API consumer는 DB `received_at`을 기준으로 다음 predicate를 적용한다.

```go
const DefaultMaxSourceEventFutureSkew = 5 * time.Minute

func SourceEventAtAllowed(
    observation Observation,
    maxFutureSkew time.Duration,
) bool {
    if observation.SourceEventAt == nil {
        return false
    }
    if !KindAllowsSourceEventTime(observation.ObservationKind) {
        return false
    }
    return !observation.SourceEventAt.After(
        observation.ReceivedAt.Add(maxFutureSkew),
    )
}
```

- 초기 default는 `5m`이며 startup validation 범위는 `0..15m`다. 이 값은 correctness budget이므로 무제한 설정을 허용하지 않는다.
- 허용 범위를 넘는 미래 시각은 raw provenance에는 보존하되 canonical ordering에는 사용하지 않고 `scheduled_for`로 fallback한다.
- invalid future event time은 `youtube_observation_clock_skew_total{provider,kind,direction="future"}`와 bounded structured log로 구분한다.
- 과거 event time은 게시 지연을 표현할 수 있으므로 일률적으로 거부하지 않는다. 다만 kind별 domain validator가 허용 범위를 별도로 좁힐 수 있다.
- collector `observed_at`은 이 검증의 대체 기준이 아니다. AP clock이 domain ordering을 결정하지 않게 하기 위함이다.

### 6.4 동일 시각 conflict

- 같은 entity, 같은 effective time, 같은 semantic value는 replay다.
- 같은 effective time의 positive와 negative가 충돌하면 positive가 우선한다. 이는 provider 우선순위가 아니라 안전한 state transition 규칙이다.
- 같은 effective time에 서로 다른 positive 값이 충돌하면 arrival order로 선택하지 않는다. conflict를 기록하고 기존 canonical 값을 유지한다.
- DB observation ID나 collector instance를 canonical tie-breaker로 사용하지 않는다.

## 7. Collection target projection

### 7.1 목표

API는 operational roster, subscription, birthday/live policy를 해석해 collector가 소비할 수 있는 완전한 projection을 만든다. collector는 정책 이유를 해석하지 않는다.

Projection은 generation 단위로 원자적으로 교체한다. refresh 실패가 current target set을 빈 집합으로 덮어쓰면 안 된다.

target source mapping은 다음과 같다.

- notification target: `community_page`, `video_list`, `shorts_list`
- operational roster: `live_snapshot`, `channel_profile`, `channel_photo`
- fixed global operational target: `schedule_snapshot` with `subject_key=global:hololive-schedule`

### 7.2 Schema shape

```sql
CREATE TABLE youtube_collection_projection_generations (
    generation BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    status TEXT NOT NULL CHECK (status IN ('STAGING', 'CURRENT', 'RETIRED')),
    row_count INTEGER NOT NULL CHECK (row_count >= 0),
    projection_sha256 TEXT NOT NULL CHECK (projection_sha256 ~ '^[0-9a-f]{64}$'),
    valid_until TIMESTAMPTZ NOT NULL,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    activated_at TIMESTAMPTZ,
    CONSTRAINT chk_youtube_collection_projection_activation_shape CHECK (
        (status = 'STAGING' AND activated_at IS NULL)
        OR
        (status IN ('CURRENT', 'RETIRED') AND activated_at IS NOT NULL)
    )
);

CREATE UNIQUE INDEX uq_youtube_collection_projection_one_current
    ON youtube_collection_projection_generations ((status))
    WHERE status = 'CURRENT';

CREATE TABLE youtube_collection_targets (
    projection_generation BIGINT NOT NULL
        REFERENCES youtube_collection_projection_generations(generation)
        ON DELETE CASCADE,
    subject_key TEXT NOT NULL,
    observation_kind TEXT NOT NULL,
    priority SMALLINT NOT NULL CHECK (priority BETWEEN 0 AND 100),
    poll_interval_ms BIGINT NOT NULL CHECK (poll_interval_ms BETWEEN 1000 AND 86400000),
    enabled BOOLEAN NOT NULL,
    valid_until TIMESTAMPTZ NOT NULL,
    member_since_generation BIGINT
        CHECK (member_since_generation IS NULL OR member_since_generation BETWEEN 1 AND projection_generation),
    not_before TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (projection_generation, subject_key, observation_kind),
    CHECK (length(subject_key) BETWEEN 1 AND 256)
);

CREATE TABLE youtube_collection_target_reasons (
    projection_generation BIGINT NOT NULL,
    subject_key TEXT NOT NULL,
    observation_kind TEXT NOT NULL,
    reason_kind TEXT NOT NULL,
    reason_key TEXT NOT NULL,
    PRIMARY KEY (
        projection_generation,
        subject_key,
        observation_kind,
        reason_kind,
        reason_key
    ),
    FOREIGN KEY (projection_generation, subject_key, observation_kind)
        REFERENCES youtube_collection_targets(
            projection_generation,
            subject_key,
            observation_kind
        ) ON DELETE CASCADE
);
```

`youtube_collection_target_reasons`는 API 진단용이며 collector에 SELECT grant를 주지 않는다. `subject_key`는 `channel:<id>`뿐 아니라 `global:hololive-schedule` 같은 global target을 표현한다.

API refresh는 `lock_youtube_collection_runtime_bundles()`로 projection 전역 advisory 잠금을 배타 모드로 잡은 뒤 CURRENT를 전환합니다. collector의 `lock_current_youtube_collection_projection()`은 같은 잠금을 공유 모드로 기다린 뒤 별도 statement snapshot에서 유효 CURRENT를 읽습니다. 두 함수는 READ COMMITTED 트랜잭션에서만 동작하며, 그 밖의 격리 수준은 오류로 거부합니다(epoch4 migration 005가 싱글톤 guard 행을 대체). API refresh는 배타 잠금을 `lock_timeout` 2초 안에서만 기다리고, 넘으면 그 refresh를 포기합니다. 멈춘 공유 보유자 뒤에서 배타 대기가 다른 공유 대기까지 막는 시간을 2초로 묶기 위해서입니다. `member_since_generation`은 직전 CURRENT와 subject/kind/priority/poll/enabled가 같은 동안만 이어받습니다. 재등록·의미 변경은 새 generation identity를 받고, 논리적 `created_at`도 이때만 갱신됩니다. 과거 이력의 NULL은 유효 membership이 아니며 heartbeat로 자동 복구하지 않습니다.

collector가 읽을 수 있는 target은 current generation과 유효 기간을 통과한 row뿐이다.

```sql
SELECT target.projection_generation,
       target.subject_key,
       target.observation_kind,
       target.priority,
       target.poll_interval_ms,
       target.valid_until
FROM youtube_collection_projection_generations AS generation
JOIN youtube_collection_targets AS target
  ON target.projection_generation = generation.generation
WHERE generation.status = 'CURRENT'
  AND generation.valid_until > NOW()
  AND target.enabled = TRUE
  AND target.valid_until > NOW();
```

### 7.3 Rebuild algorithm

```go
type TargetProjectionBuilder interface {
    Build(ctx context.Context, tx dbx.Tx, now time.Time) ([]TargetSpec, []TargetReason, error)
}
```

API refresh transaction은 다음 순서를 따른다.

1. 모든 authoritative input을 읽는다. 하나라도 실패하면 rollback한다.
2. normalized `TargetSpec`을 `(subject_key, observation_kind)`로 deterministic sort/dedup하고 projection SHA-256을 계산한다. hash 입력은 subject, kind, priority, poll interval, enabled만 포함한다. `valid_until`, 다음 admission 시각 `not_before`, 진단용 reason은 제외한다.
3. 고정 projection guard를 `FOR UPDATE`로 잠근 뒤 기존 CURRENT를 잠근다. authoritative input 조회는 guard를 잡기 전에 끝낸다.
4. row count와 hash가 같으면 새 generation을 만들지 않습니다. validity heartbeat는 generation header의 `valid_until`·`validity_refreshed_at`만 갱신합니다(migration 261). target은 실제 `not_before`가 바뀐 행만 UPDATE하고, 그런 행이 있으면 같은 transaction에서 header의 `eligibility_version`을 한 번 올립니다. 변경된 reason도 같은 transaction에서 교체합니다. 변경 없는 heartbeat는 target·reason 행을 쓰지 않으며, freshness만 바뀔 때 전체 snapshot INSERT·history 증가는 없습니다.
5. row count 또는 hash가 다르면 새 generation을 `STAGING`으로 insert한다.
6. target과 reason을 bulk insert한다. scheduling identity가 같은 직전 CURRENT target만 `member_since_generation`과 논리적 `created_at`을 이어받으며, 새 대상·변경·ABA 재등록은 이번 generation에서 시작한다.
7. insert row count와 generation row count가 같고 projection hash가 재계산 결과와 같은지 확인한다.
8. 기존 `CURRENT`를 `RETIRED`, 새 generation을 `CURRENT`로 한 transaction에서 전환한다.
9. 성공 후에만 in-memory cache와 metrics를 갱신한다.

5초 refresh는 freshness heartbeat이지 generation clock이 아니다. 동일 projection이 반복된다는 이유만으로 in-flight fetch를 stale 처리하지 않는다. reason-only 변경도 collector fence 입력이 아니므로 generation을 회전시키지 않는다.

LIVE와 지난 일정/시각 없는 legacy UPCOMING은 신선도와 무관한 구조적 membership입니다. 기존 positive/availability(UNKNOWN 포함)의 유효한 두 시각 중 이른 값에 `LiveFreshnessBudget`을 더해 `not_before`를 정합니다. 미래 근거는 신선도로 인정하지 않고, UNKNOWN을 ENDED로 추정하지 않습니다. 현재 snapshot과 맞는 UPCOMING 검토 영수증은 제외합니다. 구조적 후보 1,000개 초과는 절단하지 않고 refresh 실패로 드러내며 last-good만 기존 validity까지 유지합니다.

정상적으로 계산된 빈 target set은 유효하다. input load 실패로 얻은 빈 slice와 구분하기 위해 builder는 error를 반환해야 하며, 실패 시 current generation은 유지된다.

### 7.4 Stale·disabled 계약

- current generation은 `valid_until` 전까지만 acquisition에 사용한다.
- refresh 실패 시 last-good generation을 `valid_until`까지 유지한다.
- `valid_until` 이후 collector는 새 job을 획득하지 않는다.
- target disable은 새 projection generation 활성화로 표현한다.
- 이전 generation의 proof도 자신의 membership이 CURRENT까지 연속되고 acquire 당시 scope/count가 같으면 유효하다. 무관한 target 변경은 수집·renew·발행·checkpoint를 폐기하지 않는다. 자신의 해제/disable/cadence/priority 변경·ABA·계약 변경은 기존 owner/epoch/slot/expiry 및 관측 schema/contract 검사와 함께 거부한다.
- `not_before`는 신규 candidate/acquire에만 적용한다. 획득 뒤 다른 관측이 신선도를 갱신해도 snapshot·renew·complete·publish를 무효화하지 않는다.
- lease는 정렬된 cadence/roster kind 합집합, exact-subject 여부와 acquire 당시 target 수를 보존한다. CURRENT 범위의 유효 target 수가 같고 모든 `member_since_generation`이 proof generation 이하인지 검사한다. RETIRED target의 남은 validity나 삭제될 수 있는 history를 유효성 근거로 사용하지 않는다.
- stale projection은 YouTube plane health를 `degraded`로 만들지만 bot/admin/llm global readiness를 자동 실패시켜 restart loop를 만들지 않는다.

## 8. PostgreSQL monotonically fenced collection lease

### 8.1 Correctness boundary

Collection lease의 소유·renew·완료·발행 fence는 PostgreSQL이 소유한다. 메모리 queue와 provider limiter는 correctness fence를 대신하지 않는다.

```sql
CREATE TABLE youtube_collection_job_leases (
    job_key TEXT PRIMARY KEY,
    provider TEXT NOT NULL,
    job_class TEXT NOT NULL CHECK (job_class IN ('GLOBAL', 'SUBJECT')),
    collection_job_kind TEXT NOT NULL,
    subject_key TEXT NOT NULL,
    projection_generation BIGINT NOT NULL,
    membership_kinds TEXT[] NOT NULL DEFAULT '{}',
    membership_exact_subject BOOLEAN NOT NULL DEFAULT FALSE,
    membership_target_count INTEGER NOT NULL DEFAULT 0 CHECK (membership_target_count >= 0),
    poll_interval_ms BIGINT NOT NULL
        CHECK (poll_interval_ms BETWEEN 1000 AND 86400000),
    slot_state TEXT NOT NULL DEFAULT 'IDLE'
        CHECK (slot_state IN ('IDLE', 'ACTIVE', 'DEFERRED')),
    scheduled_for TIMESTAMPTZ NOT NULL,
    next_due_at TIMESTAMPTZ NOT NULL,
    retry_not_before TIMESTAMPTZ,
    fence_epoch BIGINT NOT NULL DEFAULT 0 CHECK (fence_epoch >= 0),
    owner_instance TEXT,
    lease_expires_at TIMESTAMPTZ,
    last_completed_at TIMESTAMPTZ,
    last_error_code TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT chk_youtube_collection_job_identity CHECK (
        length(collection_job_kind) BETWEEN 1 AND 128
        AND length(subject_key) BETWEEN 1 AND 256
    ),
    CONSTRAINT chk_youtube_collection_job_slot_shape CHECK (
        (slot_state = 'IDLE'
            AND owner_instance IS NULL
            AND lease_expires_at IS NULL
            AND retry_not_before IS NULL)
        OR
        (slot_state = 'ACTIVE'
            AND owner_instance IS NOT NULL
            AND lease_expires_at IS NOT NULL
            AND retry_not_before IS NULL)
        OR
        (slot_state = 'DEFERRED'
            AND owner_instance IS NULL
            AND lease_expires_at IS NULL
            AND retry_not_before IS NOT NULL)
    )
);

CREATE INDEX idx_youtube_collection_job_due
    ON youtube_collection_job_leases (
        slot_state,
        next_due_at,
        retry_not_before,
        lease_expires_at,
        job_key
    );
```

collection job과 observation kind는 같은 개념이 아니다. 한 external fetch가 stats/profile/photo처럼 여러 observation kind를 만들 수 있으므로 lease row는 `collection_job_kind`를 소유하고 단일 `observation_kind`를 강제하지 않는다. `job_class=SUBJECT`는 channel 또는 namespaced subject bundle이며, `GLOBAL`도 안정적인 namespaced `subject_key`를 가진다. compile-time job contract가 각 `collection_job_kind`가 발행할 수 있는 provider/kind 집합을 선언한다. due 판단은 query predicate에서 `NOW()`를 사용하고 index에는 volatile expression을 넣지 않는다.

### 8.2 Acquisition

Acquisition은 row lock 안에서 epoch를 반드시 증가시킨다.

정본 SQL은 collector의 `joblease/queries/repository_lease_acquire_0144_08.sql`이다. transaction은 고정 guard share → candidate lease `FOR UPDATE SKIP LOCKED` → epoch 증가 순서이며, 현재 generation과 job membership scope/count를 함께 기록한다. 마무리 중인 holder의 row lock을 기다려 acquisition을 정체시키지 않는다. 빈 scope/0 count와 NULL membership은 fail closed다.

새 job row 생성과 acquisition을 같은 helper가 소유할 수 있지만, concurrent `INSERT ... ON CONFLICT` 뒤에는 반드시 row lock과 epoch increment를 거쳐야 한다.
Acquisition은 current projection, job target의 enable/validity 및 `not_before`를 검증한다. caller가 전달한 generation만 신뢰해 lease에 기록하지 않는다.
acquire는 같은 row를 다시 읽지 않고 이 UPDATE의 RETURNING `provider`, `job_class`, `collection_job_kind`, `subject_key`로 job identity를 검증한다. 요청한 job spec과 다르면 `ErrInvalidJob`으로 transaction을 롤백한다.

#### Missed-slot coalescing

장기 중단 뒤 missed slot을 무제한 재생하지 않는다. `IDLE` acquisition에서만 `date_bin`이 실효 due를 origin으로 사용해 DB `NOW()` 이하의 가장 최신 due boundary 하나를 `scheduled_for`로 선택한다. 실효 due는 `LEAST(next_due_at, scheduled_for + 현재 target 주기)`다. `next_due_at`은 직전 획득 때의 주기로 계산되므로, target 주기가 줄면 이전 긴 주기의 남은 대기 없이 현재 주기의 다음 slot에서 후보·획득이 재개된다. 실효 due가 직전 slot보다 늦으므로 `scheduled_for`는 단조 증가하고, 주기가 같거나 늘면 기존 `next_due_at`이 그대로 쓰인다(v7.2.10). lease-expired takeover와 `DEFERRED` retry는 기존 `scheduled_for`를 유지한다. 성공 또는 known collision completion은 `slot_state=IDLE`, `next_due_at = scheduled_for + poll_interval`로 전진한다. transient provider failure의 `Defer`는 owner/expiry를 clear하고 `slot_state=DEFERRED`, bounded `retry_not_before`를 설정하며 같은 slot identity를 유지한다. shutdown `Release`도 성공으로 간주하지 않고 같은 slot을 bounded jitter 뒤 재획득할 수 있게 한다.

따라서 한 acquisition은 최대 한 slot만 대표하며 AP 복구가 과거 slot 폭주를 만들지 않는다. poll interval 변경은 새 target membership을 만들고 다음 acquisition이 job row에 반영한다. 이미 acquired된 proof는 자신의 membership 변경으로 거부되며, 무관한 target의 변경은 영향을 주지 않는다.

### 8.3 Renewal과 cancellation

```go
type JobLease interface {
    Proof() contract.LeaseProof
    Renew(ctx context.Context, ttl time.Duration) error
    Complete(ctx context.Context) error
    Defer(ctx context.Context, retryAt time.Time, code string) error
    Release(ctx context.Context) error
}
```

- renewal은 동일 job/owner/epoch/projection-generation/scheduled-for/ACTIVE/미만료 lease와 현재 membership에만 성공한다. renewal의 lease 잠금은 projection guard를 뒤늦게 요청하지 않으므로 publish/refresh와 lock-order 역전을 만들지 않는다.
- owner 손실은 fence lost다. 소유는 남고 CURRENT 또는 자신의 membership이 무효면 superseded로 구분해 callback 취소·join 후에만 fenced release한다. join timeout에는 release하지 않는다. 버퍼에 먼저 도착한 callback 결과의 기존 우선순위는 유지한다.
- lease TTL은 provider request timeout, normalization, DB publish budget보다 커야 한다.
- renew interval은 TTL의 1/3 이하로 bounded한다.
- detached renew task를 만들지 않는다. collection run owner가 renew loop를 start/join한다.

### 8.4 Publish-time fence predicate

Collector publish transaction은 고정 guard를 share-lock한 뒤 lease row를 `FOR UPDATE`하고 다음 소유 조건을 모두 검증한다.

```sql
SELECT collection_job_kind,
       subject_key,
       slot_state,
       fence_epoch,
       owner_instance,
       projection_generation,
       scheduled_for,
       lease_expires_at
FROM youtube_collection_job_leases
WHERE job_key = $1
  AND owner_instance = $2
  AND fence_epoch = $3
  AND projection_generation = $4
  AND scheduled_for = $5
  AND slot_state = 'ACTIVE'
  AND lease_expires_at > NOW()
FOR UPDATE;
```

이후 별도 statement snapshot에서 유효 CURRENT와 저장된 job membership을 검사한다. batch의 **각 observation**은 CURRENT의 `(subject_key, observation_kind)` target이 enabled·미만료이며 `member_since_generation <= proof generation`인지 검증한다. compile-time job contract의 provider/kind emission과 DB의 schema/contract generation도 검증한다. global job도 자신의 scope/count를 확인하며 우회하지 않는다. 이 잠금은 observation·queue·checkpoint·terminal 커밋까지 유지된다.

이 predicate 때문에 다음 race가 차단된다.

```text
A epoch=1 acquire -> lease expires
B epoch=2 acquire -> B publish
A late publish -> epoch mismatch -> zero write
```

## 9. Migration 144와 index migration target schema

Migration `144`는 production 미적용을 확인한 뒤 아래 table, constraint, seed, grant 구조로 직접 재작성한다. `CREATE INDEX CONCURRENTLY`는 migration runner의 single-statement 규칙에 따라 required index마다 migration `145`부터 `155`까지 하나씩 분리한다. 기존 `source_authority_fences`, `mode`, `parity_status`, `legacy/shadow/authoritative` column과 code path는 만들지 않는다.

### 9.1 Contract generation

```sql
CREATE TABLE observation_contract_generations (
    provider TEXT NOT NULL,
    observation_kind TEXT NOT NULL,
    current_schema_version SMALLINT NOT NULL CHECK (current_schema_version > 0),
    current_generation BIGINT NOT NULL CHECK (current_generation > 0),
    updated_by TEXT NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    provider_id SMALLINT NOT NULL,
    observation_kind_id SMALLINT NOT NULL,
    PRIMARY KEY (provider, observation_kind),
    CONSTRAINT uq_observation_contract_generation_ids UNIQUE (provider_id, observation_kind_id),
    CONSTRAINT fk_observation_contract_provider_name
        FOREIGN KEY (provider_id, provider) REFERENCES source_observation_providers(id, name),
    CONSTRAINT fk_observation_contract_kind_name
        FOREIGN KEY (observation_kind_id, observation_kind) REFERENCES source_observation_kinds(id, name),
    CONSTRAINT chk_observation_provider_vocab CHECK (
        provider IN ('holodex', 'youtubejs', 'hololive_official')
    ),
    CONSTRAINT chk_observation_kind_vocab CHECK (
        observation_kind IN (
            'community_page',
            'video_list',
            'shorts_list',
            'live_snapshot',
            'channel_profile',
            'channel_photo',
            'schedule_snapshot'
        )
    )
);
```

collector publish는 current schema version과 generation을 검증한다. generation은 provider authority가 아니라 stale contract binary를 차단하는 fence다.

API claim은 queue row를 current generation만으로 필터링하지 않는다. 이미 발행된 observation은 immutable evidence이므로 consumer가 compile-time `SupportedContractSet`으로 지원 여부를 판단한다. current generation이 증가했다는 이유만으로 이전 generation을 자동 DLQ 처리하면 정상 backlog와 replay 가능성을 잃기 때문이다.

```go
type ContractVersion struct {
    Provider   Provider
    Kind       ObservationKind
    Schema     int16
    Generation int64
}

type SupportedContractSet interface {
    Supports(ContractVersion) bool
}
```

초기 migration `144`는 각 활성 provider/kind를 generation `1`로만 seed한다. 향후 generation 변경은 별도 change wave에서 다음 순서를 지켜야 한다.

1. 새 API binary가 기존 generation과 다음 generation decoder를 모두 지원한다.
2. migration 또는 승인된 internal operation이 current generation을 증가시킨다.
3. 새 collector만 다음 generation을 publish한다.
4. 이전 generation queue가 0이 된 뒤 old decoder를 별도 cleanup change에서 제거한다.

이것은 payload drain 계약이며 provider authority/dual writer 호환층이 아니다. consumer가 지원하지 않는 version만 `unsupported_contract` permanent failure로 DLQ 처리한다.

`live_snapshot` generation `2`는 generation `1`의 identity/status/time 필드에 다음 optional metadata를 추가한다.

- `title`
- `topic_id`
- `thumbnail_url`

generation `2` metadata는 positive evidence일 때만 canonical `youtube_live_sessions`에 반영하며, 빈 후속 관측값은 이미 저장된 metadata를 지우지 않는다. Holodex는 세 필드를, YouTube.js는 upstream에서 확인한 title과 HTTPS thumbnail을 제공한다. 위 4단계 cleanup은 끝났다(2026-09-26 T18에서 current generation `2`·미처리 generation `1` 관측 0건 확인, stack-audit 2026-09-26 T11 C6). API의 supported set은 generation `2`만 담고 generation `1` 관측은 `unsupported_contract`로 처리하며, collector는 current generation이 `2`가 아니면 구성 오류로 수집을 끝낸다. migration `225`는 빈 DB의 `live_snapshot` seed를 generation `2`로 맞춘다.

### 9.2 Collection checkpoint

```sql
CREATE TABLE source_collection_checkpoints (
    provider TEXT NOT NULL,
    observation_kind TEXT NOT NULL,
    subject_key TEXT NOT NULL,
    scope_sha256 TEXT NOT NULL,
    contract_generation BIGINT NOT NULL,
    last_observation_key TEXT NOT NULL,
    last_evidence_sha256 TEXT NOT NULL,
    last_scheduled_for TIMESTAMPTZ NOT NULL,
    last_success_at TIMESTAMPTZ NOT NULL,
    collection_latency_ms BIGINT NOT NULL CHECK (collection_latency_ms >= 0),
    continuity TEXT NOT NULL,
    cursor JSONB,
    last_error_code TEXT,
    last_error_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (provider, observation_kind, subject_key, scope_sha256),
    CONSTRAINT fk_source_checkpoint_contract
        FOREIGN KEY (provider, observation_kind)
        REFERENCES observation_contract_generations(provider, observation_kind)
        ON DELETE RESTRICT,
    CONSTRAINT chk_source_checkpoint_subject CHECK (
        length(subject_key) BETWEEN 1 AND 256
    ),
    CONSTRAINT chk_source_checkpoint_hashes CHECK (
        scope_sha256 ~ '^[0-9a-f]{64}$'
        AND last_evidence_sha256 ~ '^[0-9a-f]{64}$'
    ),
    CONSTRAINT chk_source_checkpoint_cursor CHECK (
        cursor IS NULL OR jsonb_typeof(cursor) = 'object'
    ),
    CONSTRAINT chk_source_checkpoint_error_shape CHECK (
        (last_error_code IS NULL) = (last_error_at IS NULL)
    )
);
```

checkpoint는 duplicate suppression의 SSOT가 아니다. 같은 content의 다음 `scheduled_for` snapshot도 observation으로 발행한다. checkpoint는 cursor, continuity, last success와 collection health만 소유한다.

### 9.3 Immutable evidence와 queue 분리

```sql
CREATE TABLE source_observations (
    id BIGSERIAL PRIMARY KEY,
    subject_key TEXT NOT NULL,
    observation_key TEXT NOT NULL,
    schema_version SMALLINT NOT NULL CHECK (schema_version > 0),
    contract_generation BIGINT NOT NULL CHECK (contract_generation > 0),
    scheduled_for TIMESTAMPTZ NOT NULL,
    observed_at TIMESTAMPTZ NOT NULL,
    source_event_at TIMESTAMPTZ,
    received_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    scope_sha256 BYTEA NOT NULL,
    provider_id SMALLINT NOT NULL,
    observation_kind_id SMALLINT NOT NULL,
    completeness_id SMALLINT NOT NULL,
    continuity_id SMALLINT NOT NULL,
    payload_id BIGINT NOT NULL REFERENCES source_observation_payloads(id) ON DELETE RESTRICT,
    evidence_sha256 BYTEA NOT NULL,
    collector_instance TEXT NOT NULL,
    job_key TEXT NOT NULL,
    collection_job_kind TEXT NOT NULL,
    fence_epoch BIGINT NOT NULL CHECK (fence_epoch > 0),
    projection_generation BIGINT NOT NULL CHECK (projection_generation > 0),
    schedule_observed_at JSONB CHECK (
        schedule_observed_at IS NULL
        OR (jsonb_typeof(schedule_observed_at) = 'object' AND schedule_observed_at <> '{}'::jsonb
            AND octet_length(schedule_observed_at::text) <= 4096)
    ),
    CONSTRAINT uq_source_observation_identity UNIQUE (
        observation_key,
        schema_version,
        contract_generation
    ),
    CONSTRAINT chk_source_observation_text_bounds CHECK (
        length(subject_key) BETWEEN 1 AND 256
        AND length(observation_key) BETWEEN 1 AND 512
        AND length(collector_instance) BETWEEN 1 AND 128
        AND length(job_key) BETWEEN 1 AND 512
        AND length(collection_job_kind) BETWEEN 1 AND 128
    ),
    CONSTRAINT chk_source_observation_hashes CHECK (
        octet_length(scope_sha256) = 32
        AND octet_length(evidence_sha256) = 32
    ),
    CONSTRAINT fk_source_observation_contract_ids
        FOREIGN KEY (provider_id, observation_kind_id)
        REFERENCES observation_contract_generations(provider_id, observation_kind_id)
        ON DELETE RESTRICT,
    CONSTRAINT fk_source_observation_completeness
        FOREIGN KEY (completeness_id) REFERENCES source_observation_completeness_values(id),
    CONSTRAINT fk_source_observation_continuity
        FOREIGN KEY (continuity_id) REFERENCES source_observation_continuity_values(id)
);

CREATE TABLE source_observation_queue (
    observation_id BIGINT PRIMARY KEY
        REFERENCES source_observations(id) ON DELETE CASCADE,
    status TEXT NOT NULL DEFAULT 'PENDING',
    attempt_count SMALLINT NOT NULL DEFAULT 0 CHECK (attempt_count BETWEEN 0 AND 64),
    replay_count SMALLINT NOT NULL DEFAULT 0 CHECK (replay_count BETWEEN 0 AND 16),
    available_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    lease_owner TEXT,
    lease_token TEXT,
    lease_expires_at TIMESTAMPTZ,
    processed_at TIMESTAMPTZ,
    dead_lettered_at TIMESTAMPTZ,
    last_error_code TEXT,
    last_error_detail TEXT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT chk_source_observation_queue_status CHECK (
        status IN ('PENDING', 'PROCESSING', 'PROCESSED', 'DEAD_LETTER')
    ),
    CONSTRAINT chk_source_observation_queue_lease_owner CHECK (
        lease_owner IS NULL OR length(lease_owner) BETWEEN 1 AND 128
    ),
    CONSTRAINT chk_source_observation_queue_lease_token CHECK (
        lease_token IS NULL OR lease_token ~ '^[0-9a-f]{64}$'
    ),
    CONSTRAINT chk_source_observation_queue_error_bounds CHECK (
        (last_error_code IS NULL OR length(last_error_code) BETWEEN 1 AND 128)
        AND
        (last_error_detail IS NULL OR length(last_error_detail) <= 2048)
    ),
    CONSTRAINT chk_source_observation_queue_lease_shape CHECK (
        (status = 'PROCESSING'
            AND lease_owner IS NOT NULL
            AND lease_token IS NOT NULL
            AND lease_expires_at IS NOT NULL)
        OR
        (status <> 'PROCESSING'
            AND lease_owner IS NULL
            AND lease_token IS NULL
            AND lease_expires_at IS NULL)
    ),
    CONSTRAINT chk_source_observation_queue_terminal_shape CHECK (
        (status = 'PROCESSED') = (processed_at IS NOT NULL)
        AND (status = 'DEAD_LETTER') = (dead_lettered_at IS NOT NULL)
    )
);
```

immutable evidence와 mutable delivery state를 분리해 queue retention과 evidence retention을 독립적으로 운영한다.

`provider`, `observation_kind`, `completeness`, `continuity`는 사전 표 `source_observation_providers`, `source_observation_kinds`, `source_observation_completeness_values`, `source_observation_continuity_values`의 `smallint` id로 저장한다. 사전 표는 `(id, name)`을 고정 값으로 두고 `hololive_runtime`과 `hololive_scraper`에 SELECT만 준다. 관측 행에는 이름 열이 없다. collector는 사전 표에서 id를 찾아 쓰고, 소비자 SQL은 id로 거른 뒤 사전 표에서 이름을 읽는다. provider와 kind는 `observation_contract_generations`의 id 쌍을 통해 사전 표를 참조하고, completeness와 continuity는 사전 표를 직접 참조한다. evidence hash와 Go 계약 값은 계속 텍스트 이름을 쓴다.

### 9.4 Collision audit

```sql
CREATE TABLE source_observation_collisions (
    id BIGSERIAL PRIMARY KEY,
    existing_observation_id BIGINT
        REFERENCES source_observations(id) ON DELETE SET NULL,
    provider TEXT NOT NULL,
    observation_kind TEXT NOT NULL,
    subject_key TEXT NOT NULL,
    observation_key TEXT NOT NULL,
    schema_version SMALLINT NOT NULL,
    contract_generation BIGINT NOT NULL,
    existing_evidence_sha256 TEXT NOT NULL,
    attempted_evidence_sha256 TEXT NOT NULL,
    attempted_payload_sha256 TEXT NOT NULL,
    collector_instance TEXT NOT NULL,
    job_key TEXT NOT NULL,
    fence_epoch BIGINT NOT NULL,
    occurred_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
```

collision candidate의 전체 payload를 중복 보관하지 않는다. hash와 provenance만 보관해 PII·payload amplification을 막는다.

### 9.5 Consumer offset, application audit

```sql
CREATE TABLE source_observation_consumer_offsets (
    consumer_name TEXT NOT NULL,
    observation_kind TEXT NOT NULL,
    last_processed_id BIGINT NOT NULL DEFAULT 0,
    last_effective_at TIMESTAMPTZ,
    last_processed_at TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    PRIMARY KEY (consumer_name, observation_kind)
);


CREATE TABLE source_observation_applications (
    id BIGSERIAL PRIMARY KEY,
    observation_id BIGINT NOT NULL
        REFERENCES source_observations(id) ON DELETE CASCADE,
    entity_kind TEXT NOT NULL,
    entity_key TEXT NOT NULL,
    decision TEXT NOT NULL,
    applied_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);
CREATE UNIQUE INDEX uq_source_observation_application_active
    ON source_observation_applications (observation_id, entity_kind, entity_key)
    WHERE observation_id IS NOT NULL;
```

초기 설계의 `source_observation_replay_requests`와 queue 재활성화 경로는 2026-10-28 삭제했다(migration 351). terminal queue 행을 다시 `PENDING`으로 돌리는 현행 경로는 없다.

application 수명은 원본과 동일하며 고아 유예·별도 retention이 없다. 원본의 provider/kind/subject/hash/clock은 JOIN으로 읽는다. 원본 retention은 큐·종료 근거·CURRENT/STAGING generation·ACTIVE lease·LIVE/UPCOMING 세션별 최신 application 근거·pending-end 근거를 보호한다(2026-11-02 개정, migration 361: 같은 세션의 더 새 application이 있는 과거 원본은 보호하지 않는다). 원본과 live/content absence slot의 scope/evidence hash는 32바이트 bytea이며 공개 JSON/Go 표현은 기존 64자 소문자 hex를 유지한다. 다른 audit/checkpoint hash 열의 표현은 바꾸지 않는다.


### 9.6 Reconciliation conflict와 live head

Identity collision과 domain reconciliation conflict는 별도 사건이다. 같은 observation identity의 semantic hash 불일치는 `source_observation_collisions`가, 서로 다른 observation이 같은 entity/effective time에 상충하는 것은 다음 audit가 소유한다.

```sql
CREATE TABLE source_reconciliation_conflicts (
    id BIGSERIAL PRIMARY KEY,
    observation_id BIGINT
        REFERENCES source_observations(id) ON DELETE SET NULL,
    provider TEXT NOT NULL,
    observation_kind TEXT NOT NULL,
    subject_key TEXT NOT NULL,
    observation_key TEXT NOT NULL,
    evidence_sha256 TEXT NOT NULL,
    entity_kind TEXT NOT NULL,
    entity_key TEXT NOT NULL,
    field_name TEXT NOT NULL,
    effective_at TIMESTAMPTZ NOT NULL,
    existing_value_sha256 TEXT NOT NULL,
    attempted_value_sha256 TEXT NOT NULL,
    decision TEXT NOT NULL
        CHECK (decision IN ('KEEP_EXISTING', 'UNRESOLVED')),
    created_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT uq_source_reconciliation_conflict UNIQUE (
        observation_id,
        entity_kind,
        entity_key,
        field_name
    ),
    CONSTRAINT chk_source_reconciliation_conflict_bounds CHECK (
        length(subject_key) BETWEEN 1 AND 256
        AND length(observation_key) BETWEEN 1 AND 512
        AND length(entity_kind) BETWEEN 1 AND 64
        AND length(entity_key) BETWEEN 1 AND 256
        AND length(field_name) BETWEEN 1 AND 128
    ),
    CONSTRAINT chk_source_reconciliation_conflict_hashes CHECK (
        evidence_sha256 ~ '^[0-9a-f]{64}$'
        AND existing_value_sha256 ~ '^[0-9a-f]{64}$'
        AND attempted_value_sha256 ~ '^[0-9a-f]{64}$'
    )
);

CREATE TABLE youtube_live_reconciliation_heads (
    video_id TEXT PRIMARY KEY,
    status TEXT NOT NULL CHECK (status IN ('UPCOMING', 'LIVE', 'ENDED')),
    last_upcoming_positive_at TIMESTAMPTZ,
    last_upcoming_positive_seen_at TIMESTAMPTZ,
    last_live_positive_at TIMESTAMPTZ,
    last_live_positive_seen_at TIMESTAMPTZ,
    last_end_evidence_at TIMESTAMPTZ,
    last_complete_absence_at TIMESTAMPTZ,
    last_absence_scheduled_for TIMESTAMPTZ,
    consecutive_absence_slots SMALLINT NOT NULL DEFAULT 0
        CHECK (consecutive_absence_slots BETWEEN 0 AND 32767),
    end_candidate_kind TEXT
        CHECK (end_candidate_kind IN (
            'EXPLICIT_END',
            'EXPLICIT_CANCEL',
            'SCOPED_ABSENCE'
        )),
    end_candidate_observation_id BIGINT
        REFERENCES source_observations(id) ON DELETE RESTRICT,
    next_end_check_at TIMESTAMPTZ,
    ended_at TIMESTAMPTZ,
    -- 280: UNRESOLVABLE_VIDEO 추가, 제약명 chk_youtube_live_reconciliation_heads_end_reason_vocab
    end_reason TEXT CHECK (end_reason IN (
        'EXPLICIT_END',
        'CANCELLED_BEFORE_LIVE',
        'SCOPED_ABSENCE',
        'UNRESOLVABLE_VIDEO'
    )),
    -- 280: 마지막 LIVE positive 이후 identity_missing이 이어진 첫 관측 시각. positive가 지운다.
    unresolvable_since TIMESTAMPTZ,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    CONSTRAINT chk_youtube_live_head_candidate_shape CHECK (
        (end_candidate_kind IS NULL
            AND end_candidate_observation_id IS NULL
            AND next_end_check_at IS NULL)
        OR
        (end_candidate_kind IS NOT NULL
            AND end_candidate_observation_id IS NOT NULL
            AND next_end_check_at IS NOT NULL)
    )
);

CREATE INDEX CONCURRENTLY idx_youtube_live_reconciliation_due
    ON youtube_live_reconciliation_heads (next_end_check_at, video_id)
    WHERE next_end_check_at IS NOT NULL;
```

`source_observation_collisions`와 `source_observation_replay_requests`는 provider/kind contract FK, 64-character lowercase hash, identifier/reason/error bounds와 terminal shape를 DDL로 강제한다. application은 필수 원본 FK와 entity/decision bounds를 강제하며 부모 identity/hash를 복제하지 않는다. Section 17의 bounded-storage 규칙은 Go validation만으로 대체하지 않는다.

### 9.7 Required indexes

아래 각 문장은 migration `145`부터 `155`까지 순서대로 독립된 single-statement migration으로 적용한다. 앞선 section의 projection current, collection job due, live reconciliation due index를 포함해 한 migration 파일에 둘 이상의 index를 넣지 않는다.

```sql
CREATE INDEX CONCURRENTLY idx_source_observation_queue_claim
    ON source_observation_queue (available_at, observation_id)
    WHERE status = 'PENDING';

CREATE INDEX CONCURRENTLY idx_source_observation_queue_lease_recovery
    ON source_observation_queue (lease_expires_at, observation_id)
    WHERE status = 'PROCESSING';

CREATE INDEX CONCURRENTLY idx_source_observation_queue_terminal_retention
    ON source_observation_queue (status, updated_at, observation_id)
    WHERE status IN ('PROCESSED', 'DEAD_LETTER');

CREATE INDEX CONCURRENTLY idx_source_observations_subject_time
    ON source_observations (
        observation_kind,
        subject_key,
        scheduled_for DESC,
        id DESC
    );

CREATE INDEX CONCURRENTLY idx_source_observations_received
    ON source_observations (received_at, id);

CREATE INDEX CONCURRENTLY idx_source_observations_kind_id
    ON source_observations (observation_kind, id);

CREATE INDEX CONCURRENTLY idx_source_observation_collisions_occurred
    ON source_observation_collisions (occurred_at, id);

CREATE INDEX CONCURRENTLY idx_source_observation_replay_pending
    ON source_observation_replay_requests (requested_at, id)
    WHERE status = 'PENDING';
```

2026-09-26 운영 통계와 현재 SQL 소비자 대조 결과, `idx_source_observation_queue_terminal_retention`,
`idx_source_observations_subject_time`, `idx_source_observations_received`,
`idx_source_observations_kind_id`는 운영 조회가 선택하지 않았습니다. 2026-08-23 통계 초기화 이후
각각 2·98·64·3회만 scan됐고 마지막 사용은 수동 조회였습니다. migration `213`–`216`에서 하나씩
`DROP INDEX CONCURRENTLY`로 제거합니다. 보존 삭제는 `idx_source_observations_kind_id_received_id`를,
shorts claim은 활성 queue partial index를 사용합니다. 현재 live slot 재조회를 위한
`idx_youtube_live_absence_slots_scheduled_for`는 migration `212`가 추가합니다.

### 9.8 Grants

`hololive_scraper`는 로그인할 수 없는 grant group이며, collector는 instance와 같은 suffix의
`hololive_collector_a`/`b`/`c`/`d` login으로만 접속한다. group 최소 권한은 다음과 같다.

- `SELECT`: current contract generation, current target generation과 targets
- `SELECT, INSERT, UPDATE`: collection checkpoint, DB job lease
- `INSERT, SELECT`: immutable observations와 queue insert 결과 확인
- `INSERT`: collision audit
- 필요한 sequence `USAGE, SELECT`
- canonical table, notification outbox, replay request, queue claim/finalize UPDATE 권한 없음

migration 028의 trigger는 collector login을 instance에 묶는다. lease 변경과 provenance·collision 기록은
같은 instance여야 하고, 만료 전인 다른 instance의 lease는 바꿀 수 없다. observation insert는 자기 ACTIVE
lease의 owner·fence·projection generation과, queue insert는 그 observation의 fence와 자기 ACTIVE lease가
맞아야 한다. membership·target·job 계약 검증은 앱이 맡는다. 자기 이름의 새 lease 행 생성, owner가 없는
다른 lease의 일정 열 변경, checkpoint와 payload 기록은 instance에 묶이지 않는다.

`hololive_runtime`은 target generation write, observation read, queue claim/finalize, replay/retention, canonical write 권한을 가진다. `alarm-worker` role에는 observation DML 권한을 추가하지 않는다.

migration은 role이 없을 때 NOTICE로 skip하되 schema golden과 grant test가 role 존재 환경에서 정확한 권한을 검증해야 한다.

## 10. Publish repository contract

### 10.1 API

```go
type PublishBatchInput struct {
    Lease       contract.LeaseProof
    Checkpoint  CheckpointUpdate
    Observations []contract.Envelope
}

type PublishOutcome string

const (
    PublishInserted  PublishOutcome = "INSERTED"
    PublishDuplicate PublishOutcome = "DUPLICATE"
    PublishCollision PublishOutcome = "COLLISION"
)

type PublishedObservation struct {
    ObservationID int64
    Outcome       PublishOutcome
}

type PublishBatchResult struct {
    Results []PublishedObservation
}

func (r *Repository) PublishBatch(
    ctx context.Context,
    input PublishBatchInput,
) (PublishBatchResult, error)
```

같은 metadata fetch가 `channel_profile`, `channel_photo` payload를 만들면 하나의 `PublishBatch` transaction으로 commit한다. 한 payload가 invalid하면 checkpoint를 포함해 전체 batch를 rollback한다.

### 10.2 Transaction sequence

1. 입력 크기, observation 수, payload size와 hash를 메모리에서 검증한다.
2. transaction을 시작한다.
3. DB job lease row를 lock하고 owner, epoch, expiry, scheduled slot, projection generation을 검증한다.
4. current projection과 target enable 상태를 검증한다.
5. 각 provider/kind의 current schema version·generation을 검증한다.
6. batch의 모든 observation identity를 preflight한다.
7. existing identity가 없으면 `INSERTED` 후보, 같은 `evidence_sha256`이면 `DUPLICATE` 후보로 분류한다.
8. 다른 `evidence_sha256`를 가진 identity는 row 단위로 collision audit에 기록하고 해당 identity의 evidence를 덮어쓰거나 queue에 넣지 않는다.
9. collision row를 격리한 뒤에도 독립적인 non-collision row는 자체 outcome에 따라 immutable observation을 insert하고 queue에 넣을 수 있으며, 각 row의 checkpoint를 upsert하고 `INSERTED`·`DUPLICATE`·`COLLISION` 결과를 ordinal별로 반환한다.
10. 하나라도 collision이면 job row에 bounded error code를 기록하고 다음 정상 slot으로 전진한다. known collision은 audit 보존을 위해 오류로 rollback시키지 않으며, 같은 transaction 안의 독립 row side effect는 함께 commit한다.
11. collision이 없을 때도 모든 new immutable observation과 queue row를 insert하고 checkpoint를 upsert한다.
12. job lease를 complete해 `slot_state=IDLE`로 전환하고 owner, lease expiry, retry 시각을 clear한 뒤 `next_due_at = scheduled_for + poll_interval`로 전진시킨다.
13. commit한다.

`PublishCollision`은 충돌한 identity에 대한 fail-closed permanent outcome이다. 같은 external fetch가 만든 stats/profile/photo batch에 collision row가 있어도 독립적인 non-collision row를 억제하지 않는다. collided identity는 기존 immutable evidence를 보존하고 queue에 넣지 않으며, collector는 canonical processing을 기대하지 않고 row outcome별 metric과 bounded log를 남기며 같은 candidate를 무한 retry하지 않는다.

### 10.3 Error classes

```go
var (
    ErrInvalidEnvelope     = errors.New("source observation envelope is invalid")
    ErrStaleContract       = errors.New("source observation contract is stale")
    ErrCollectionFenceLost = errors.New("collection job fence was lost")
    ErrProjectionStale     = errors.New("collection projection is stale")
    ErrTargetDisabled      = errors.New("collection target is disabled")
    ErrClaimLost           = errors.New("source observation claim was lost")
)
```

모든 wrapping은 원인을 보존한다.

```go
return PublishBatchResult{}, fmt.Errorf("publish source observation batch: verify job fence: %w", err)
```

## 11. API queue processing contract

### 11.1 Claim

API worker는 `FOR UPDATE SKIP LOCKED`로 bounded batch를 claim한다. attempts exhausted item을 candidate LIMIT 안에서 분류하되, permanent quarantine가 valid item을 굶기지 않도록 claim query 또는 claim loop가 다음 batch로 즉시 진행할 수 있어야 한다.

claim 후보는 `(available_at, observation_id)` 순서다. PENDING과 lease가 만료된 PROCESSING을 상태별 가지로 나누고, 각 가지는 상위 LIMIT개만 `FOR UPDATE SKIP LOCKED`로 잠근다. 두 가지를 합친 뒤 다시 상위 LIMIT개만 claim하므로 선택 결과는 단일 정렬과 같다. PENDING 가지는 `(available_at, observation_id)` partial index 순서로 LIMIT개까지만 읽으므로 PENDING backlog가 커져도 후보 선택이 backlog 전체를 정렬하지 않는다. 만료 PROCESSING 가지는 그 순서의 index가 없어 lease 만료 partial index로 만료 행을 모두 읽고 `(available_at, observation_id)`로 정렬한 뒤 LIMIT한다. 만료 행은 lease를 잡고 finalize하지 못한 행뿐이므로 PENDING backlog가 아니라 그런 claim 수(claim 1회당 최대 LIMIT개)에 비례한다. 한 claim은 최대 2×LIMIT행을 잠근다. 선택되지 않은 최대 LIMIT개 행도 claim transaction이 끝날 때(commit 또는 probe rollback)까지 잠겨 있으며, 그동안 다른 claimer는 이를 건너뛴다.

claim SQL은 `observation_contract_generations.current_generation`과 불일치한다는 이유만으로 row를 quarantine하지 않는다. consumer의 `SupportedContractSet`에 없는 version만 item 처리 단계에서 `unsupported_contract`로 `DEAD_LETTER` 처리한다.

```go
type ClaimOptions struct {
    ConsumerName  string
    LeaseOwner    string
    Kinds         []contract.ObservationKind
    Limit         int
    LeaseDuration time.Duration
}
```

`Kinds`, `Limit`, lease duration은 bounded validate한다.

### 11.2 Item isolation

한 item 오류로 batch의 뒤 item을 lease expiry까지 방치하지 않는다.

```go
func (c *Consumer) ConsumeBatch(ctx context.Context, batch ClaimedBatch) error {
    var errs []error

    for i := range batch.Observations {
        observation := batch.Observations[i]
        if err := c.repo.EnsureClaimBudget(ctx, observation, c.transactionTimeout); err != nil {
            errs = append(errs, fmt.Errorf("consume observation %d: renew claim: %w", observation.ID, err))
            continue
        }
        if err := c.consumeOne(ctx, observation); err != nil {
            errs = append(errs, err)
        }
    }

    return errors.Join(errs...)
}
```

`EnsureClaimBudget`은 남은 lease가 `2 * transaction timeout`보다 짧으면 해당 observation row만 연장한다. renewal이 실패하면 canonical transaction을 시작하지 않는다. `consumeOne`은 반드시 다음 terminal action 중 하나를 시도한다.

- success: canonical write + notification intent + application audit + `PROCESSED`
- transient: rollback 후 `Retry`로 lease 해제와 bounded delay 설정
- permanent malformed/unsupported: `DEAD_LETTER`
- claim lost: 아무 canonical write도 commit되지 않았음을 보장하고 metric만 증가

### 11.3 Finalize transaction

```go
type ReconcileWrite func(context.Context, dbx.Tx, Observation) (ReconcileResult, error)

func (r *Repository) Finalize(
    ctx context.Context,
    claim Claim,
    reconcile ReconcileWrite,
) (ReconcileResult, error)
```

transaction 순서는 다음과 같다.

1. queue row와 observation row를 lock한다.
2. processing lease token과 expiry를 검증한다.
3. compile-time `SupportedContractSet`의 schema/generation 지원 여부를 검증한다. publish current 여부와 이미 발행된 evidence의 소비 가능 여부를 혼동하지 않는다.
4. typed payload를 strict decode한다.
5. canonical/provenance row를 필요한 최소 범위로 lock한다.
6. reducer를 실행한다.
7. canonical state와 notification intent를 멱등 key로 write한다.
8. 정본 상태를 바꾼 결정만 `source_observation_applications`에 insert한다. 값이 같은 더 새 영상 관측, 바뀐 것이 없는 `REPLAY`, 채널 프로필·사진의 `RAW_RETAINED`는 남기지 않는다. 같은 단계에서 provider·kind·subject·scope별 직전 관측 head(`source_observation_repeat_heads`)를 갱신한다. head보다 새 관측의 payload, `schedule_observed_at`, completeness, continuity, `source_event_at`, contract generation과 결정 집합(entity kind·key·decision)이 모두 head와 같으면 반복 관측으로 보고 `community_window` 결정만 남긴다. 커뮤니티·영상·쇼츠·라이브 스냅샷·채널/영상 live check의 반복 관측은 §12.2 압축 대상으로 `source_observation_repeats`에도 기록한다. 커뮤니티 알림 준비 판정이 head 관측의 이 행을 읽기 때문이다. head보다 오래된 관측은 head를 바꾸지 않고 반복으로 보지 않는다. `youtube_live_session_application_heads`는 반복 여부와 관계없이 모든 `youtube_live_session` 결정으로 갱신한다. 반복 판정은 처리 완료 순서를 따르므로, 가운데 관측이 재시도로 늦게 처리되면 그 뒤 관측이 반복으로 기록될 수 있다. 결정 이름이 같으면 정본 시계만 갱신한 결정과 상태를 바꾼 결정을 구분하지 않는다. 어떤 결정도 남지 않은 관측도 `PROCESSED`가 된다.
9. queue를 `PROCESSED`로 전환한다.
10. consumer offset을 upsert한다.
11. commit한다.
12. AfterCommit metric/log만 실행한다. 필수 correctness side effect를 AfterCommit에 두지 않는다.

## 12. Retention

### 12.1 Lifetime 분리

- `source_observation_queue`: handoff/retry 상태. terminal retention이 가장 짧다.
- `source_observations`: immutable raw evidence. kind별 audit 기간을 보존한다.
- canonical tables는 제품 상태를 보존하고 `source_observation_applications`의 결정 provenance는 원본이 보존되는 동안만 유지한다.
- collision audit: 운영 조사 기간을 보존한다.

초기 implementation에서 retention duration을 SQL에 임의 hardcode하지 않는다. 기존 producer의 동등 데이터 보존 기간을 조사해 settings contract로 옮긴다. 현재 policy가 없는 kind는 production apply 전에 명시적인 bounded duration과 storage estimate를 승인받아야 한다.

### 12.2 Bounded retention worker

```go
type RetentionConfig struct {
    QueueProcessedAge time.Duration
    QueueDLQAge       time.Duration
    EvidenceAgeByKind map[contract.ObservationKind]time.Duration
    CollisionAge     time.Duration
    BatchSize        int
    Interval         time.Duration
}
```

- `BatchSize`는 1..1000 범위로 validate한다.
- 한 tick에서 table별 최대 한 batch만 삭제해 DB burst를 제한한다.
- active queue가 있는 evidence는 삭제하지 않는다.
- `youtube_live_reconciliation_heads.end_candidate_observation_id`가 참조하는 active end candidate evidence는 finalizer가 적용하거나 candidate를 clear하기 전까지 삭제하지 않는다.
- terminal collision audit는 identity와 hash를 자체 보존하므로 evidence 삭제 뒤에도 조사할 수 있다. application은 원본과 동시에 CASCADE 삭제되며 고아 유예가 없다.
- FK가 `SET NULL`인 audit row는 identity/hash를 자체 보존한 뒤 evidence 삭제를 허용한다. FK가 `RESTRICT`인 row가 남아 있으면 audit retention을 먼저 적용한다.
- queue terminal row를 먼저 정리하고 queue 행이 없는 evidence만 정리한다.
- CURRENT/STAGING projection generation과 ACTIVE collection lease가 소유한 원본, LIVE/UPCOMING 세션의 최신 application 원본(세션별 observation id가 가장 큰 것)과 pending-end 원본은 보호한다. 몇 주씩 UPCOMING으로 남는 세션이 스냅샷마다 받은 과거 application까지 보호하면 보관 기간이 무력해지므로 최신 근거만 남긴다(2026-11-02, migration 361).
- 커뮤니티·영상·쇼츠·라이브 스냅샷·채널/영상 live check의 반복 관측(§11 finalize 8단계)은 kind별 기간 대신 `YOUTUBE_PLANE_RETENTION_REPEAT_OBSERVATION_DAYS`(기본 1일) 뒤에 지운다. schedule·채널 프로필·사진의 반복 관측은 application을 남기지 않지만 원본은 kind별 기간(14·30일)을 유지한다. 보존 tick의 마지막 단계에서 `delete_source_observation_repeat_window`가 `source_observation_repeats`를 observation id 순으로 커서를 저장하며 훑고, 위 보호 대상과 반복 판정 head, 커뮤니티 subject head(`source_observation_subject_heads`)가 가리키는 관측은 남긴다. 변화 시점의 관측은 반복으로 기록되지 않으므로 kind별 기간까지 남는다. head는 원본 삭제와 함께 CASCADE로 지워지며, head를 잃은 subject의 다음 관측은 반복으로 보지 않는다. 반복 관측 삭제로 `SET NULL` FK의 audit row(콘텐츠 부재 slot, 채널 live check 기록 등)는 kind별 기간보다 일찍 observation id를 잃고 hash와 시각만 남긴다. 삭제량은 `deleted_total{table="source_observation_repeats"}`로 세고, 반복 관측 순회는 원본 scanned·traversals 지표에 넣지 않는다.
- deletion count, duration, error와 backlog age를 metric으로 노출한다.

### 12.3 Replay(삭제)

초기 설계의 operator replay(요청 audit, terminal queue 재활성화, `replay_count`, replay audit retention)는 운영 생산자 없이 남아 retention 보호 조건만 늘렸으므로 2026-10-28 삭제했다(migration 351). 이 경로를 되살리려면 생산자·권한·retention 계약을 새로 정한다.

## 13. Source-neutral reconciliation

### 13.1 공통 reducer 규칙

모든 reducer는 가능하면 pure function으로 분리한다.

```go
type Reducer[S any, E any] interface {
    Reduce(current S, evidence E, now time.Time) (Decision[S], error)
}
```

- provider 이름으로 branch하지 않는다.
- effective time, scope relation, validity, positive/negative semantics만 사용한다.
- equal-time conflict는 기존 canonical 유지 + conflict audit다.
- arrival order permutation test에서 canonical state와 기준이 확정된 관측의 notification intent가 수렴해야 한다. `video_list` 최초 기준과 늦은 신규성 근거에는 아래 §13.2의 무소급 정책이 적용되며, 이미 발행한 intent를 뒤늦은 기준 관측으로 되돌리지 않는다.
- reducer는 external client나 DB를 호출하지 않는다.

### 13.2 Community, videos, shorts

Canonical identity는 upstream YouTube post/video ID다.

State는 최소 다음 evidence clocks를 보존한다.

```go
type ContentEvidenceClock struct {
    LastPositiveEffectiveAt time.Time
    LastPositiveReceivedAt  time.Time
    LastNegativeEffectiveAt *time.Time
    MissingSinceEffectiveAt *time.Time
}
```

규칙은 다음과 같다.

1. valid positive entity는 `LastPositiveEffectiveAt`보다 새롭거나 같고 값이 일치하면 upsert한다.
2. equal-time conflicting positive는 canonical을 바꾸지 않고 conflict를 기록한다.
3. absence는 complete+contiguous scope가 entity를 cover하고 `negative_effective_at > last_positive_effective_at`일 때만 후보가 된다.
4. 첫 absence는 `missing_since`만 기록한다.
5. tombstone/withdrawn 전환은 기존 제품 계약의 더 엄격한 규칙을 보존한다. 기존 규칙이 없다면 서로 다른 `scheduled_for` slot에서 나온 complete-negative 최소 2개와 DB `received_at` 기반 grace를 모두 요구한다. 동일 observation replay는 횟수에 포함하지 않는다.
6. 더 최신 또는 같은 effective time의 positive는 missing candidate를 지운다.
7. `POSITIVE_ONLY` kind는 `missing_since`도 갱신하지 않는다.
8. 이미 생성된 notification intent를 list absence만으로 삭제하지 않는다.

`video_list` generation 2는 항목별 `publication` 근거를 사용합니다. `PUBLISHED`는 같은 영상·채널의 player `publishDate`가 시간대가 있는 정확한 RFC3339일 때, `UPCOMING_PREMIERE`는 live 콘텐츠가 아닌 예정 영상의 기계가독 예정 시각이 확인됐을 때만 만듭니다. 목록 상대 문자열, 정렬 순서, first-seen 시각을 게시 시각으로 추정하지 않습니다. 근거의 `checked_at`은 envelope observed 시각 이하이고, 공개 시각은 확인 시각보다 미래일 수 없습니다. 항목의 공개/예정 시각과 Premiere 표시는 근거와 일치해야 합니다.

채널의 처음 수락된 비어 있지 않은 목록 또는 COMPLETE 빈 목록은 `earliest_baseline_effective_at`으로 저장하고 알리지 않습니다. PARTIAL은 complete anchor나 부재 근거를 만들지 않습니다. 기존 complete anchor가 더 이르면 이를 유지하고, year-1 레거시 clock·이미 저장된 영상·다른 채널이나 Shorts로 알려진 ID는 새 알림 기준으로 승격하지 않습니다. 기준 이후 처음 본 후보는 신규성 근거가 없으면 canonical과 `novelty_pending`만 보존합니다. 나중에 기준 이후의 유효 공개 시각이 생기면 한 번만 NEW_VIDEO를 만들고 pending을 닫습니다. 기준 이후의 미래 예정 최초공개 근거는 pending만 닫고 NEW_VIDEO를 만들지 않습니다(공개 알림은 아래 최초공개 알림 소유권). 오래된 공개 시각이 확인되면 무알림으로 닫습니다. 첫 기준에 포함된 최초공개와 신규성을 닫은 최초공개의 공개 전환도 NEW_VIDEO를 만들지 않습니다.

`video_list` generation 1은 2026-10-06 운영 저장행을 폐기한 뒤 decoder와 consumer 지원 항목을 제거해 받지 않습니다([폐기 기록](../plans/2026-10-06-verified-refactoring.md)). video_list도 같은 채널의 진행 가능한 앞선 목록을 먼저 claim합니다. 뒤늦게 삽입된 관측·DLQ/replay까지 임의 도착 순서로 재정렬하거나 과거 누락을 자동 backfill하는 보장은 없습니다.

`video_list`의 `is_premiere=true`는 이미 확정된 최초공개(Premiere) positive fact이며, 같은 observation finalize transaction에서 기존 live projection에도 병합한다. 이 교차 projection은 다음 경계를 따른다.

- `youtube_live_sessions.is_premiere`가 live alarm이 읽는 단일 canonical classification이다. `NULL`은 미확정, `true`와 `false`는 각각 확정 최초공개와 확정 일반 방송이다.
- content canonical write와 notification intent를 저장한 뒤 content subject lock에서 같은 channel의 live subject lock 순서로 진입하고, 해당 video ID row만 `FOR UPDATE`로 읽는다. 반대 lock 순서나 별도 writer를 추가하지 않는다.
- live row가 없으면 `UPCOMING`, content channel/title/scheduled time, observation `received_at`, `is_premiere=true`로 생성하되 live reconciliation head는 만들지 않는다. 조회 뒤 다른 writer가 row를 먼저 생성한 conflict에서는 content write mode가 기존 field를 모두 보존하고 classification만 병합한다.
- 기존 row는 `is_premiere=NULL`일 때만 `true`로 채운다. status, metadata, scheduled/started/ended time, `live_first_seen_at`, `last_seen_at`과 live head는 content evidence로 변경하지 않는다.
- 기존 `true`는 replay no-op이고, 기존 `false`와 새 `true`는 기존 값을 유지하면서 `source_reconciliation_conflicts`에 `is_premiere`/`KEEP_EXISTING`을 기록한다. 필드 부재와 `false` content는 live row를 만들거나 변경하지 않는다.
- live snapshot, schedule merge와 due-finalizer가 사용하는 공용 live-session 저장은 잠금 안에서 읽은 행 전체를 비교하는 UPDATE와 행이 없을 때만의 INSERT입니다. 이 reducer들은 읽은 `is_premiere`를 그대로 쓰며, 그 사이 다른 writer가 행을 바꾸면 0행으로 끝나 충돌로 보고합니다. `is_premiere`는 content 경로의 별도 SQL이 `NULL`일 때만 채우므로 최초 non-`NULL`이 보존됩니다. 추가 YouTube 조회, 새 schema/table, alarm-side join이나 renderer 변경은 이 병합에 포함하지 않는다.

#### 최초공개 알림 소유권

v9.3.0부터 구독자 최초공개 알림은 live alarm이 소유한다. 예정 최초공개는 발견 시 `NEW_VIDEO`를 만들지 않고, `youtube_live_sessions.is_premiere=true` 세션도 일반 방송과 같은 live upcoming 분 전 알림·일정 변경 알림과, 분 전 알림을 놓친 방의 live catchup 시작 알림 후보다. `is_premiere`는 알림 후보 제외가 아니라 `선행공개` 문구 분류로 쓰인다. 이 소유권은 기존 `NEW_VIDEO` 소유를 대체한다. content→live premiere 병합은 계속 새 schema/table을 만들지 않으며, 그 병합 범위에는 alarm-side join을 넣지 않는다는 기존 경계를 유지한다. live alarm은 이번 틱의 video_id 집합으로 확정 최초공개 여부를 직접 읽고, `LoadRecentSessions`의 `last_seen` 창에 의존하지 않는다.

### 13.3 Live state

#### LIVE 시작 증거 입장 정책

`LIVE` status는 session이 목록에 존재한다는 사실과 실제 방송 시작을 구분해 입장시킨다.
source-observation adapter는 provider별 upstream 의미를 source-neutral
`LiveStartConfirmed` fact로 정규화하고 reducer는 provider 이름을 보지 않는다.

- YouTube.js가 직접 확인한 `LIVE` status는 시작 확정 증거다.
- Holodex `LIVE`는 `start_actual`이 함께 있을 때만 시작 확정 증거다. Holodex API가
  `status=live`와 nullable `start_actual`을 함께 허용하므로 `start_actual=NULL`인 행은
  session 존재 증거지만 시작 증거는 아니다.
- 미확정 `LIVE`는 새 session을 만들 때 `UPCOMING`으로 보존하고 기존 session에서는
  status, `started_at`, `live_first_seen_at`과 live-positive clock을 전진시키지 않는다.
  Metadata, `last_seen_at`, presence와 더 최신 positive가 해제하는 end candidate는 정상
  positive와 같이 보존한다.
- 이미 `LIVE` 또는 `ENDED`인 session은 미확정 `LIVE` 때문에 역행하지 않는다. 이후
  YouTube.js `LIVE` 또는 `start_actual`이 있는 Holodex `LIVE`가 오면 기존 단조 전이를
  그대로 수행한다.
- 미확정 입장은 `LIVE_START_UNCONFIRMED` application decision으로 기록한다. 새 조회,
  provider 재시도, timer, schema/table, renderer 분기 또는 alarm-side join을 추가하지 않는다.

2026-08-29 운영 24시간 표본에서 Holodex `LIVE`/`start_actual=NULL`은 28개 video, 83개
fact였다. 정상 27개는 YouTube.js `LIVE`와 Holodex non-NULL `start_actual`로 모두 후속
확인됐고 확인 지연은 중앙값 85초, 최대 537초였다. 나머지 1개는 두 provider가
`UPCOMING`으로 정정한 대기방이었으므로 단일 nullable Holodex 신호를 즉시 시작으로
승격하는 기존 동작은 실제 오탐과 독립적인 정상 표본 모두에 비추어 안전하지 않다.

상태는 video/session identity별로 단조 전진한다.

```text
UPCOMING -> LIVE -> ENDED
```

필수 저장 clock은 다음과 같다.

```go
type LiveEvidenceClock struct {
    LastUpcomingPositiveAt      *time.Time
    LastUpcomingPositiveSeenAt  *time.Time
    LastLivePositiveAt          *time.Time
    LastLivePositiveSeenAt  *time.Time
    LastEndEvidenceAt       *time.Time
    LastCompleteAbsenceAt   *time.Time
    ConsecutiveAbsenceSlots int
    EndCandidateKind        *EndEvidenceKind
    EndCandidateObservationID *int64
    NextEndCheckAt          *time.Time
    EndedAt                 *time.Time
}
```

규칙은 다음과 같다.

- 어느 provider의 valid positive라도 `UPCOMING` 또는 `LIVE`로 전진시킬 수 있다.
- equal effective time의 positive와 end/absence가 충돌하면 positive가 이긴다.
- explicit end와 complete scoped absence는 둘 다 end evidence로 정규화하되 provenance를 보존한다.
- `ENDED` 조건은 모두 만족해야 한다.

```go
type EndEvidenceKind string

const (
    EndEvidenceExplicitEnd    EndEvidenceKind = "EXPLICIT_END"
    EndEvidenceExplicitCancel EndEvidenceKind = "EXPLICIT_CANCEL"
    EndEvidenceScopedAbsence  EndEvidenceKind = "SCOPED_ABSENCE"
)

type EndEvidence struct {
    Kind                 EndEvidenceKind
    EffectiveAt          time.Time
    Valid                bool
    EntityMatchesSession bool
    NegativeEligible     bool
    ScopeCoversSession   bool
    HasPositiveAtOrAfter bool
}

func CanEnd(state LiveEvidenceClock, evidence EndEvidence, dbNow time.Time, grace time.Duration) bool {
    if !evidence.Valid || !evidence.EntityMatchesSession || evidence.HasPositiveAtOrAfter {
        return false
    }

    switch evidence.Kind {
    case EndEvidenceExplicitEnd:
        if state.LastLivePositiveAt == nil || state.LastLivePositiveSeenAt == nil {
            return false
        }
        return evidence.EffectiveAt.After(*state.LastLivePositiveAt) &&
            !dbNow.Before(state.LastLivePositiveSeenAt.Add(grace))

    case EndEvidenceExplicitCancel:
        if state.LastLivePositiveAt != nil ||
            state.LastUpcomingPositiveAt == nil ||
            state.LastUpcomingPositiveSeenAt == nil {
            return false
        }
        return evidence.EffectiveAt.After(*state.LastUpcomingPositiveAt) &&
            !dbNow.Before(state.LastUpcomingPositiveSeenAt.Add(grace))

    case EndEvidenceScopedAbsence:
        if !evidence.NegativeEligible ||
            !evidence.ScopeCoversSession ||
            state.LastLivePositiveAt == nil ||
            state.LastLivePositiveSeenAt == nil {
            return false
        }
        return evidence.EffectiveAt.After(*state.LastLivePositiveAt) &&
            !dbNow.Before(state.LastLivePositiveSeenAt.Add(grace)) &&
            state.ConsecutiveAbsenceSlots >= 2

    default:
        return false
    }
}
```

ordering은 effective time을 사용하고 grace elapsed는 DB `received_at` 기반 positive-seen clock을 사용한다. AP clock skew가 end grace를 단축하지 못한다. explicit upstream end fact는 absence capability를 요구하지 않지만 entity match, freshness와 grace를 통과해야 한다. scoped absence만 `NegativeEligible`, scope coverage와 서로 다른 slot의 연속 complete-negative 2개를 요구한다.

LIVE가 된 적 없는 UPCOMING session은 scoped absence만으로 종료하지 않는다. typed explicit cancellation이 마지막 upcoming positive보다 새롭고 grace를 통과하면 canonical status를 `ENDED`로 전진시키고 `end_reason=CANCELLED_BEFORE_LIVE`를 기록한다. 별도 public status vocabulary를 추가하지 않는다.

이미 `ENDED`인 같은 session은 late evidence로 `LIVE`로 되돌리지 않는다. 더 최신 방송은 별도 session identity로 생성한다.

#### DB due-finalizer

end evidence가 먼저 도착하고 grace만 남은 경우, 이후 observation이 없어도 transition이 진행되어야 한다. reducer는 조건이 아직 이르지만 candidate가 유효하면 `NextEndCheckAt`을 저장한다.

API YouTube plane은 다음 contract의 bounded finalizer를 소유한다.

```sql
SELECT video_id,
       NOW() AS db_now
FROM youtube_live_reconciliation_heads
WHERE next_end_check_at IS NOT NULL
  AND next_end_check_at <= NOW()
ORDER BY next_end_check_at, video_id
LIMIT 1;
```

finalizer는 tick마다 최대 batch size번 transaction을 연다. 각 transaction은 위 조회로 due row 하나를 고르고, 같은 transaction에서 다음을 수행한다. due 조회는 head를 잠그지 않는다. 1단계에서 consumer와 같은 session→head→evidence 순서로 잠근 뒤 due 조건을 다시 확인한다.

1. current live head와 candidate observation을 lock한다.
2. candidate 이후 더 최신 positive가 없는지 다시 확인한다.
3. typed explicit end/cancel 또는 서로 다른 slot의 scoped absence 2개 조건을 다시 확인한다.
4. due 조회가 함께 반환한 DB `NOW()`(transaction 시작 시각이라 잠금 대기 뒤에도 같은 값)가 grace를 지났는지 확인한다. 별도 `SELECT NOW()` 왕복은 두지 않는다.
5. 조건이 유지되면 canonical `ENDED`, notification intent, reconciliation head update를 한 transaction에서 commit한다.
6. 조건이 깨지면 candidate와 `next_end_check_at`을 clear하거나 다음 안전 시각으로 이동한다.

finalizer는 in-memory session별 timer를 만들지 않으며 batch size, poll interval, transaction timeout이 bounded다. finalizer transaction rollback은 canonical state와 notification intent를 모두 rollback한다.

### 13.6 Channel profile

profile은 채널 수치 통계를 포함하지 않는다.

```go
type FieldValue[T any] struct {
    Present bool `json:"present"`
    Value   T    `json:"value"`
}

type ChannelProfileV1 struct {
    ChannelID   string             `json:"channel_id"`
    Handle      FieldValue[string] `json:"handle"`
    Description FieldValue[string] `json:"description"`
    Country     FieldValue[string] `json:"country"`
    JoinedDate  FieldValue[string] `json:"joined_date"`
    Coverage    ChannelProfileCoverageV1 `json:"coverage"`
}
```

`Present=false`는 provider가 그 필드를 관측하지 않았다는 뜻이며 clear가 아니다. `Present=true, Value=""`만 explicit empty 후보다.

필드 reducer 규칙:

| 필드 | validity | 새 값 적용 | clear | equal-time conflict |
|---|---|---|---|---|
| handle | trim, bounded, platform 형식 | newer valid | explicit empty를 허용하지 않음 | 기존 유지 + conflict |
| description | bounded UTF-8 | newer valid | 같은 empty가 연속 complete observation에서 안정화된 뒤 | 기존 유지 + conflict |
| country | normalized bounded code/value | newer valid | explicit empty 안정화 후 | 기존 유지 + conflict |
| joined date | parseable date | 최초 valid 또는 동일 값 | clear 금지 | 기존 유지 + conflict |

stability duration과 consecutive count는 settings로 bounded하며 provider 이름별 우선순위를 두지 않는다. Task 7은 기존 제품 규칙을 inventory한 뒤 `ProfileClearMinObservations`, `ProfileClearStability`, `PhotoChangeMinObservations`, `PhotoChangeStability`의 초기값과 validation 범위를 같은 reviewable change에 고정해야 한다. 이 값이 승인되지 않은 상태에서는 raw variant만 저장하고 profile clear 또는 canonical photo change를 enable하지 않는다.

### 13.7 Channel photo

```go
type PhotoVariantV1 struct {
    URL                string `json:"url"`
    Width              int    `json:"width"`
    Height             int    `json:"height"`
    StableMediaID      string `json:"stable_media_id,omitempty"`
    ContentFingerprint string `json:"content_fingerprint,omitempty"`
}
```

- URL은 HTTPS, bounded length, valid host를 검증한다.
- provider adapter만 provider-specific ephemeral query parameter를 제거할 수 있다. reconciler가 임의 query stripping을 하지 않는다.
- `StableMediaID`와 `ContentFingerprint` 중 하나 이상이 있어야 canonical change 후보가 된다. 둘 다 없으면 raw URL variant만 보존하고 canonical을 변경하지 않는다.
- canonical identity는 `StableMediaID`가 있으면 이를 사용하고, 없으면 provider response metadata에서 검증 가능한 content fingerprint를 사용한다.
- fingerprint 생성을 위해 collector가 이미지를 추가 다운로드하는 것은 V1 비범위다. 별도 유료/대역폭/SSRF 검토 없이 URL을 따라가거나 unbounded media fetch를 추가하지 않는다.
- 같은 content identity의 resolution/URL variant는 raw provenance만 갱신하고 change event를 만들지 않는다.
- 다른 identity는 complete observation에서 설정된 안정화 횟수/시간을 만족한 뒤 canonical photo를 변경한다.
- equal-time conflicting identity는 canonical을 유지하고 conflict를 기록한다.

### 13.8 Schedule

schedule entity는 YouTube video ID가 있으면 이를 canonical identity로 사용한다. video ID가 없는 external item은 provider-scoped temporary identity로 보존하되 기존 YouTube session과 임의 merge하지 않는다.

Official `isLive`는 schedule payload의 evidence field일 뿐 `LIVE` canonical truth가 아니다. Live reducer가 지원하는 typed fact로 명시적으로 변환된 경우에만 사용한다.

## 14. API YouTube plane runtime and NFR budget

### 14.1 Config contract

초기 default는 현재 `hololive-api`의 bounded plane 구조와 총 PostgreSQL capacity를 해치지 않는 범위에서 시작한다. 실제 성능 개선은 동일 workload 측정 전에는 주장하지 않는다.

```go
type YouTubePlaneConfig struct {
    Enabled bool

    PostgresPoolMinConns int32
    PostgresPoolMaxConns int32

    ConsumerWorkers      int
    DBOperationConcurrency int
    ClaimBatchSize         int
    ClaimLease      time.Duration
    ClaimInterval   time.Duration
    TransactionTimeout time.Duration

    ShutdownTimeout time.Duration
    Retention       RetentionConfig
    TargetProjection TargetProjectionConfig
    LiveEndFinalizer LiveEndFinalizerConfig
}
```

권장 초기 default와 validation 관계는 다음과 같다.

```text
POSTGRES_POOL_MIN_CONNS = 1
POSTGRES_POOL_MAX_CONNS = 4
CONSUMER_WORKERS         = 2
DB_OPERATION_CONCURRENCY = 3
CLAIM_BATCH_SIZE         = 4
CLAIM_LEASE              = 60s
TRANSACTION_TIMEOUT      = 10s
```

다음 invariant를 startup에서 검증한다.

```go
func (c YouTubePlaneConfig) Validate() error {
    if c.PostgresPoolMinConns < 0 || c.PostgresPoolMaxConns <= 0 {
        return errors.New("youtube plane postgres pool bounds are invalid")
    }
    if c.PostgresPoolMinConns > c.PostgresPoolMaxConns {
        return errors.New("youtube plane postgres pool min exceeds max")
    }
    if c.ConsumerWorkers < 1 || c.ConsumerWorkers > 16 {
        return errors.New("youtube plane consumer workers must be between 1 and 16")
    }
    if c.DBOperationConcurrency < 1 ||
        int32(c.DBOperationConcurrency) >= c.PostgresPoolMaxConns {
        return errors.New("youtube plane DB operation concurrency must leave one pool connection reserved")
    }
    if c.ConsumerWorkers > c.DBOperationConcurrency {
        return errors.New("youtube plane consumers exceed the shared DB operation budget")
    }
    if c.ClaimBatchSize < 1 || c.ClaimBatchSize > 100 {
        return errors.New("youtube plane claim batch must be between 1 and 100")
    }
    if c.TransactionTimeout <= 0 {
        return errors.New("youtube plane transaction timeout must be positive")
    }
    minimumLease := time.Duration(c.ClaimBatchSize)*c.TransactionTimeout + 10*time.Second
    if c.ClaimLease < minimumLease {
        return fmt.Errorf(
            "youtube plane claim lease must be at least %s for the configured batch",
            minimumLease,
        )
    }
    return nil
}
```

기존 bot/admin/llm pool과 합산한 process-wide connection budget을 deployment test에서 검증한다. YouTube pool 추가를 이유로 PostgreSQL max connections를 근거 없이 올리지 않는다. consumer claim/finalize, target projection, live due-finalizer, replay와 retention의 모든 DB operation은 capacity `DBOperationConcurrency`인 plane 공용 semaphore를 통과한다. health ping과 shutdown recovery를 위해 최소 한 pool connection을 예약한다.

### 14.2 Lifecycle

API app owner는 다음 순서로 YouTube plane을 관리한다.

Startup:

1. config validate
2. dedicated pgxpool 생성과 ping
3. target projection state 확인
4. worker supervisor 생성
5. plane 공용 DB operation semaphore 생성
6. claim loop, live end due-finalizer, replay worker, retention worker 시작
7. health component 등록

Shutdown:

1. 새 claim 중단
2. worker context cancel
3. 현재 item이 transaction timeout 안에 종료되도록 join
4. 미처리 claim은 explicit retry/release를 시도
5. live end finalizer, retention, replay loop를 join
6. dedicated pool close

worker, ticker, timer, rows, transaction과 connection의 owner가 명확해야 하며 detached task를 남기지 않는다.

### 14.3 Health와 readiness

Global process readiness를 실패시키는 조건:

- invalid YouTube plane config
- startup dedicated pool 연결 실패
- worker supervisor 비정상 종료
- 필수 migration/schema 불일치

Global process readiness를 자동 실패시키지 않고 `degraded`로 노출하는 조건:

- observation pending age 증가
- provider freshness 저하
- target projection이 last-good grace 안에서 stale
- DLQ 또는 collision 증가

이 구분은 deunhealth/autoheal restart가 backlog를 악화시키지 않기 위한 계약이다.

## 15. Collector runtime NFR

### 15.1 Scheduling

- 동일 collector binary를 AP a/b/c/d 위치에 배치한다.
- instance별 provider role을 고정하지 않는다.
- global job key는 provider와 job kind를 모두 포함합니다. Holodex는 `collector:holodex:holodex_live:global`, `collector:holodex:holodex_schedule:global`, `collector:holodex:holodex_metadata:global`, Official은 `collector:hololive_official:official_schedule:global`입니다.
- YouTube.js job은 `collector:youtubejs:<collection_job_kind>:<subject_key>`다.
- `collection_job_kind`는 compile-time emission contract를 가지며, 같은 fetch/due cadence를 공유하는 observation kind만 한 subject bundle로 묶는다. cadence가 다르면 별도 job으로 유지한다.
- 한 instance의 global job과 YouTube.js worker가 공유하는 total concurrency는 bounded semaphore 하나가 소유한다.
- provider별 request budget과 total worker limit을 모두 통과해야 외부 호출을 시작한다.
- local queue는 bounded channel 또는 scheduler-owned bounded set을 사용한다. target 전체를 무제한 task로 펼치지 않는다.
- YouTube.js channel 목록에서 `UPCOMING`이지만 기계가독 `scheduled_at`이 없는 고유 video ID만 raw `/player`로 순차 보강한다. 한 channel collection의 상세 조회 후보는 최대 32개이며, 목록이 이미 시각을 제공하거나 상태가 `LIVE`/`ENDED`이면 상세 조회하지 않는다. streams 목록에는 취소 표시가 없어 helper는 `CANCELLED` 행을 만들지 않는다. 앞선 lease 슬롯에서 확인한 예정 시각을 helper가 재사용한 행은 그 슬롯 시각을 `schedule_observed_at`으로 싣는다. 이 값은 generation 3에서만 허용되며, 이번 슬롯보다 앞서고 `LiveScheduleObservationMaxAge` 안에 있어야 한다. reducer는 이 시각으로 일정의 최신 여부를 판정하며, 상태 시계보다 늦게 도착한 앞 슬롯의 UPCOMING 관측도 일정만은 이 비교로 반영한다.
- Channel RPC는 필수 `kind=live|metadata`로 요청 범위를 지정한다. metadata는 streams/player를 조회하지 않고 live는 about을 조회하지 않는다. collector binary와 helper의 private RPC 변경은 같은 bundle로 교체한다.
- collector는 Rust로 유지한다. 8개 YouTube.js kind가 실제 활성화된 뒤 helper RPC call 수·latency·CPU 또는 failure amplification이 동일 workload 측정에서 material bottleneck일 때만 TypeScript collector를 검토한다.
- TypeScript 검토의 선행 조건은 Rust와 TypeScript 양쪽이 `source-observation-canonical-json-v1` fixture를 통과하는 것이다. fixture conformance 없이 runtime 언어를 바꾸지 않는다.

### 15.2 Provider failure

- HTTP/client timeout은 context deadline을 보존한다.
- response body는 모든 경로에서 close한다.
- retry budget은 기존 provider policy를 재사용하고 신규 무제한 retry를 만들지 않는다.
- rate limit/429는 bounded retry-after를 존중한다.
- parser drift는 permanent collection error로 metric을 남기고 complete-empty를 publish하지 않는다.
- YouTube.js raw player 보강의 video identity 불일치, 잘못된 boolean/시각 shape 또는 아래의 접근 제한에 해당하지 않는 시각 부재는 `parser_drift`다. 보강 후보가 collector가 요청마다 정한 조회 상한(`max_schedule_lookups`, protocol 최대 32)을 넘으면 player 요청 전에 `response_too_large/RESOURCE_LIMIT`다. 두 경우 모두 해당 collection은 live observation과 checkpoint를 만들지 않으며 다른 provider 호출이나 표시 문자열 파싱으로 전환하지 않는다.
- 관측된 `UNPLAYABLE`/`playerLegacyDesktopYpcOfferRenderer`와 정확한 video ID, `isUpcoming=true`, `isLiveContent=true`가 확인되고 두 기계가독 시각이 모두 없으면 `unavailable_live_sessions`에 ID·채널·`access_restricted`를 기록한다. 제한 행을 제외한 live observation은 PARTIAL이며 빈 sessions도 완전 수집으로 승격하지 않는다. 부재로 종료하지 않고 기존 canonical 상태·확인 시각을 보존하며, 명시적인 종료와 정상 positive는 기존 consumer 규칙을 따른다. poll은 완료하여 다음 기존 slot에서 재관측하고 추가 retry·stale 시각 재사용·provider를 만들지 않는다. 최대 32개 제한 행의 중복·중첩·교차 채널·미지 사유를 거부한다.
- 이 접근 제한 예외의 소유자는 collector다. 구조화된 `youtubejs_live_schedule_unavailable` WARN은 ID·사유를, `youtube_collection_completeness_total`은 PARTIAL 발행을 나타낸다. renderer 변경 또는 다른 제한 유형의 독립 재현 때 범위를 재검토한다.
- 목록과 player 조회 사이에 실제 `LIVE`로 전환된 행은 예정 시각을 발명하지 않고 `LIVE`로 반영해 기존 catch-up admission에 맡긴다. 처음부터 `LIVE`인 목록 행도 상세 조회 없이 같은 경로를 유지한다.
- circuit cooldown 동안 provider/kind freshness와 skip reason을 구분해 노출한다.

### 15.2.1 YouTube.js raw metadata ownership

Collector 로컬 adapter가 raw `/player`의 영상·채널 identity, `isLive`, `isLiveNow`, `isUpcoming`, `isLiveContent`, `isPrivate`, liveBroadcastDetails의 시작·종료 시각 해석을 소유한다. 기존 live schedule/content premiere 경로는 `live-metadata.mjs`의 입장 규칙을 유지하고, §3.4의 채널·영상 확인은 `live-check.mjs`가 UNKNOWN·가용성·종료 사실을 구분한다. `youtubei.js@18.3.0`은 Innertube session, request context, browse/transport와 범용 parser 기반층으로 유지하며 upstream 전체 source를 복사하지 않는다.

Dependency upgrade 때는 upstream release note와 로컬 사용 surface만 검토하고 raw fixture, 전체 helper test와 typecheck를 통과시킨다. 사용 field의 parser 변경만 로컬 adapter에 선택적으로 반영한다. raw Actions 접근 제거로 incident 수정이 막히거나 adapter 밖 upstream parser 지연이 독립적으로 두 번 확인되기 전에는 전체 fork나 더 넓은 vendoring을 검토하지 않는다.

### 15.3 AP failover

Valkey 장애가 발생해도 PostgreSQL lease가 correctness를 보존한다. Valkey bypass 시 DB acquisition 빈도를 bounded jitter로 제한해 thundering herd를 방지한다. PostgreSQL lease를 우회하는 in-memory owner fallback은 금지한다.

## 16. Observability contract

최소 metric은 다음과 같다.

```text
youtube_collection_attempts_total{provider,kind,result}
youtube_collection_duration_seconds{provider,kind}
youtube_collection_last_success_timestamp_seconds{provider,kind}
youtube_collection_freshness_seconds{provider,kind}
youtube_collection_completeness_total{provider,kind,completeness,continuity}
youtube_collection_lease_acquire_total{provider,kind,result}
youtube_collection_lease_lost_total{provider,kind,phase}
youtube_collection_invalid_failure_tuple_total{provider,kind}
youtube_observation_publish_total{provider,kind,outcome}
youtube_observation_collision_total{provider,kind}
youtube_observation_clock_skew_total{provider,kind,direction}
youtube_observation_pending_age_seconds{kind}
youtube_observation_claim_duration_seconds{kind}
youtube_observation_processing_duration_seconds{kind,result}
youtube_observation_retry_total{kind,error_code}
youtube_observation_dlq_total{kind,error_code}
youtube_observation_replay_total{kind,result}
youtube_observation_retention_deleted_total{table,kind,status}
youtube_target_projection_generation
youtube_target_projection_age_seconds
youtube_target_projection_rows{kind}
youtube_reconcile_conflict_total{kind,field}
youtube_live_end_due_total{result}
youtube_live_end_due_age_seconds
```

structured log는 `slog`를 사용하고 최소 다음 field를 가진다.

```text
provider
observation_kind
subject_key
observation_id
job_key
fence_epoch
projection_generation
contract_generation
error_code
retryable
```

payload, message body, token, secret와 전체 description을 log하지 않는다. 필요한 경우 hash와 bounded count만 기록한다.

## 17. Security와 resource lifetime

- collector DB role은 최소 권한으로 제한한다.
- raw API key, DB password, certificate를 log 또는 document artifact에 기록하지 않는다.
- URL, channel ID, cursor, group selector, provider payload는 bounded validation한다.
- SQL identifier를 runtime string interpolation하지 않는다.
- external HTTP는 기존 HTTPS/H3/TLS contract를 유지한다.
- response body, DB rows, transaction, acquired connection, timer, ticker, worker와 renew loop는 owner가 close/join한다.
- payload canonicalization은 최대 1 MiB를 넘지 않는다. provider fetch result가 이를 넘으면 partial로 분류하거나 kind contract를 version-up한다.
- collision audit와 error detail은 bounded text만 저장한다.

## 18. 구현 순서

아래 task의 소유 파일과 검증 명령은 구현 당시 경로입니다. `hololive-shared/pkg/service/youtube/{sourceobservation,community}`는 지금 없으며, 현재 소유는 §2의 파일 경계를 따릅니다.

각 task는 정상·실패·경계 경로를 함께 완료해야 다음 task로 진행한다. 각 kind 전환 wave는 대체된 producer fetch/persist registration을 같은 task에서 삭제한다.

### Task 1 — Migration 144와 contract v2.1 재작성

소유 파일:

```text
hololive/hololive-api/scripts/migrations/001_schema_epoch3_baseline.sql
hololive/hololive-api/scripts/migrations/manifest.txt
hololive/hololive-dbtest/migrations_p1_test.go
hololive/hololive-dbtest/testdata/schema_snapshot.golden
hololive/hololive-shared/pkg/contracts/sourceobservation/*
hololive/hololive-shared/pkg/service/youtube/sourceobservation/*
```

구현:

- provider/kind envelope, scheduled slot identity, typed coverage, payload/evidence hash를 구현한다.
- authority fence, parity, legacy/shadow/authoritative symbol을 제거한다.
- immutable evidence와 queue를 분리한다.
- collision audit, reconciliation conflict, live reconciliation head와 replay/application audit schema를 추가한다.
- 모든 audit table의 text/hash/vocab/FK/terminal-shape bounds를 DDL과 grant/schema golden test로 고정한다.
- direct migration rewrite, single-statement concurrent index migration과 manifest entry를 current manifest 순서에 맞춰 갱신한다.
- old WIP queries를 새 column/transaction contract로 교체한다.

필수 test:

```text
same identity + same evidence -> one observation, one queue row
same identity + different payload -> collision audit, no second observation
same identity + completeness change -> collision audit
same payload + next scheduled slot -> two observations
unknown field / malformed payload -> validation reject
stale schema/generation -> publish reject
current generation bump does not strand old supported queue rows
unsupported contract -> item DLQ with bounded audit
source_event_at future skew -> scheduled_for fallback + metric
checkpoint + observation rollback atomicity
migration replay twice
role grants and schema golden
```

검증:

```bash
go test ./hololive/hololive-shared/pkg/contracts/sourceobservation \
  ./hololive/hololive-shared/pkg/service/youtube/sourceobservation \
  ./hololive/hololive-dbtest/...
```

### Task 2 — Target projection과 PostgreSQL job fence

소유 파일:

```text
hololive/hololive-api/internal/planes/youtube/targetprojection/*
hololive/hololive-youtube-collector/internal/runtime/joblease/*
hololive/hololive-shared/pkg/service/youtube/sourceobservation/*
```

구현:

- generation-based target rebuild를 구현한다.
- target reason과 collector-facing target row를 분리한다.
- DB lease acquire/renew/complete/defer/release를 구현한다.
- publish transaction에 job fence, projection generation, target enabled predicate를 결합한다.
- renewal loss가 fetch context를 cancel하도록 한다.
- Valkey는 optional contention optimization으로만 연결한다.

필수 race test:

```text
A epoch 1 acquire
A fetch blocks
lease expires
B epoch 2 acquire
B publish succeeds
A resumes and publish fails with ErrCollectionFenceLost
checkpoint, queue, observation, next_due_at are unchanged by A
```

추가 test:

```text
projection rebuild input failure preserves current generation
same hash/row count refresh preserves generation and only extends validity
successful empty projection activates zero-row generation
target disable during fetch blocks every emitted observation
multi-kind subject bundle rejects an undeclared or disabled emitted kind
long outage coalesces missed slots to one latest due boundary
lease takeover, Defer와 Release retry preserve the same scheduled_for slot
projection valid_until expiry blocks acquire
renew failure cancels provider request
only one global holder active
YouTube.js channel jobs distribute without duplicate publish
```

검증:

```bash
go test ./hololive/hololive-youtube-collector/internal/runtime/joblease \
  ./hololive/hololive-youtube-collector/internal/runtime/collectorruntime \
  ./hololive/hololive-api/internal/planes/youtube/targetprojection \
  ./hololive/hololive-shared/pkg/service/youtube/sourceobservation
```

### Task 3 — Three-provider collector adapters

구현:

- Holodex external calls를 collector-owned adapter로 이동한다.
- Official Schedule JSON API adapter를 collector-owned `schedule_snapshot` publisher로 이동한다.
- YouTube.js helper를 fixture가 있는 kind부터 확장한다.
- provider fetch 한 번이 여러 kind를 만들면 `PublishBatch`로 commit한다.
- complete/partial/continuity와 typed coverage를 adapter에서 명시한다.
- parser failure/timeout/cursor gap은 complete-empty를 만들지 않는다.
- metrics와 bounded logs를 추가한다.

필수 fixture test:

```text
input ordering change -> canonical payload/hash unchanged
missing page -> PARTIAL + GAP_UNRESOLVED
empty successful exhausted page -> COMPLETE
POSITIVE_ONLY complete-empty cannot become negative evidence
timeout/parser error -> no observation publish
scope requested IDs sorted/deduplicated
Official isLive remains schedule evidence only
```

검증:

```bash
go test ./hololive/hololive-youtube-collector/internal/runtime/... \
  ./hololive/hololive-shared/pkg/contracts/sourceobservation
(cd hololive/hololive-youtube-collector/youtubejs && npm test)
```

### Task 4 — API YouTube plane과 Community ownership 이전

구현:

- dedicated pool과 lifecycle-owned worker supervisor를 추가한다.
- Community observation claim/reconcile/finalize를 API plane으로 이동한다.
- detection/effective time에 `time.Now()`를 사용하지 않고 observation clocks를 전달한다.
- per-item failure isolation을 구현한다.
- Community canonical write, notification intent, application audit, queue completion을 한 transaction에 둔다.
- producer Community poller, consumer wiring, persist helper registration을 삭제한다.

필수 test:

```text
API shutdown stops claim and joins workers
transaction failure rolls back canonical, notification, application, processed state
one invalid item DLQ while later batch item processes
replay does not duplicate notification intent
same evidence permutations yield same Community artifacts
producer package has no live Community registration/import
```

검증:

```bash
go test ./hololive/hololive-api/internal/planes/youtube/... \
  ./hololive/hololive-shared/pkg/service/youtube/community \
  ./hololive/hololive-shared/pkg/service/youtube/sourceobservation
```

### Task 5 — Videos와 Shorts

구현:

- provider-neutral content reducer를 추출한다.
- typed coverage relation과 negative eligibility를 적용한다.
- canonical YouTube video identity와 notification identity를 보존한다.
- raw provider provenance/application audit를 남긴다.
- producer videos/shorts/backfill registration과 direct writer를 삭제한다.

필수 permutation test:

```text
positive A -> complete negative B
complete negative B -> positive A
partial negative -> positive
late positive after negative
narrow scope negative
one complete-negative slot only records missing candidate
two distinct complete-negative slots plus grace may tombstone
replayed negative does not increment consecutive count
same evidence set의 모든 순열
```

모든 순열은 같은 canonical row, missing state와 notification intent를 만들어야 한다.

### Task 6 — Live, schedule

구현:

- monotonic live reducer, persisted end candidate와 bounded DB due-finalizer를 구현한다.
- explicit end, complete absence, positive live evidence를 typed fact로 정규화한다.
- schedule entity merge와 Official evidence boundary를 구현한다.
- birthday/live-session/outbox identity와 recipient behavior를 보존한다.
- Holodex-primary/YouTube-fallback branching과 producer live/schedule registration을 삭제한다.

필수 test:

```text
UPCOMING -> LIVE -> ENDED normal path
partial/gap/timeout cannot end
complete absence before grace cannot end
one scoped absence after grace still cannot end
two distinct scoped absence slots after grace can end
explicit end after freshness/grace can end without absence capability
explicit cancellation can end never-live UPCOMING after upcoming freshness/grace
scoped absence cannot end never-live UPCOMING
late positive at same/newer effective time prevents end
future-skewed source event falls back to scheduled slot
collector clock skew does not shorten grace
A stale publish after B epoch cannot create end evidence
already ENDED session never returns LIVE
same live evidence permutations converge
alarm-worker remains sole egress owner
```

### Task 7 — Channel profile, photo

구현:

- `Present` semantics와 field reducer를 구현한다.
- photo content fingerprint, stability, resolution-only no-event rule을 구현한다.
- raw variants와 conflict audit를 보존한다.
- stability settings inventory와 승인 전에는 profile clear와 canonical photo change를 disabled로 유지한다.
- producer profile/photo sync와 registrations를 삭제한다.

필수 test:

```text
profile absent field does not clear
explicit empty requires stability
joined date conflict is rejected/recorded
same photo identity with new URL/resolution creates no change event
photo without stable ID/fingerprint cannot change canonical state
different photo identity requires stability threshold
collector does not fetch media bytes to synthesize fingerprint
provider arrival permutations yield same projection
```

### Task 8 — Retention과 replay

구현:

- current producer/evidence table retention 정책을 inventory한다.
- queue/evidence/collision/replay duration settings를 추가한다.
- bounded cleanup query와 worker를 구현한다.
- replay request, queue reactivation, audit와 duplicate notification protection을 구현한다.

필수 test:

```text
one tick deletes at most batch size
active/pending replay evidence is not deleted
processed and DLQ durations differ
replay of processed observation is idempotent
unsupported old schema replay is rejected with audit
shutdown joins retention and replay workers
```

### Task 9 — `youtube-producer` 완전 제거

삭제 및 수정 범위:

```text
hololive/hololive-youtube-collector/
go.work
.env.example
README.md
CHANGELOG.md
deploy/compose/**
scripts/deploy/**
scripts/architecture/**
scripts/ci/**
internal/workspace/**
.github/**
docs/current/PROJECT_MAP.md
docs/current/SERVICE_OWNERSHIP.md
docs/current/CODEBASE_OVERVIEW.md
docs/current/DEPLOYMENT_BASELINE.md
docs/current/services/**
docs/current/runbooks/**
PGO/perf inventories and source revision provenance fixtures
```

AP a/b/c/d service identity는 `youtube-collector`로 교체하되 host별 port, TLS, DB role, health/readiness와 deploy completion contract를 명시적으로 이전한다.

repository 전체 tracked current surface를 검사한다.

```bash
git grep -nE \
  'hololive-youtube-producer|youtube-producer|AuthorityMode|source_authority_fences|legacy|shadow|authoritative' \
  -- .
```

historical document와 unrelated API vocabulary는 exact allowlist로만 제외한다. broad directory exclusion을 사용하지 않는다.

### Task 10 — Final verification와 merge-readiness

focused test를 통과한 final state에서 다음을 실행한다.

```bash
./build-all.sh --build-only --no-bump
(cd hololive/hololive-youtube-collector/youtubejs && npm test)
PRE_PUSH_MODE=full ./scripts/ci/pre-push-gate.sh
git diff --check
```

full gate를 임의 command 묶음으로 대체하지 않는다. Stage 3 lint, NilAway, race, architecture/function budget, perf/PGO, workflow/security shell, vulnerability와 tidy drift는 blocking이다.

workflow, CI script, DB access policy 또는 stack-wide contract를 변경했고 stack checkout이 있으면 다음도 실행한다.

```bash
cd /home/kapu/work/iris-stack
bash tools/check-ci-consistency.sh
bash tools/check-stack-db-access-policy.sh
```

## 19. Test matrix

| Surface | 정상 경로 | 실패 경로 | 경계/회귀 |
|---|---|---|---|
| Identity | same-run replay dedup | semantic collision audit | same payload next slot preserved |
| Coverage | complete covered absence | partial/gap rejected | disjoint/narrow scope ignored |
| Fence | current epoch/multi-kind bundle publish | stale epoch rejected | target disabled mid-fetch, missed-slot coalescing |
| Queue | claim/process/finalize | retry/DLQ/claim lost | one item failure isolation |
| Transaction | canonical+notify+processed commit | rollback all | replay no duplicate intent |
| Live | upcoming/live/end + due-finalizer | false end/rollback blocked | late positive, equal-time positive, no-new-observation grace |
| Stats | append snapshot | malformed/hidden values | equal values in consecutive slots |
| Profile | valid newer field | invalid/equal-time conflict | absent vs explicit empty |
| Photo | stable content change | invalid URL/transient | resolution-only no event |
| Projection | atomic changed-generation swap | input load failure | same-hash no churn, valid empty, expiry, re-enable |
| Retention | bounded delete | DB error retry | replay/collision FK protection |
| Lifecycle | start/drain/close | worker/pool failure | cancellation/race/leak |
| Architecture | collector/API/alarm ownership | forbidden import | producer references removed |

DB/concurrency 변경에는 동시 실행을 재현하는 시험과 실제 lease/transaction invariant test를 모두 포함한다. 성능은 existing benchmark의 동일 workload 전후 측정 없이는 개선됐다고 보고하지 않는다.

## 20. NFR gate

| NFR | 구현 계약 | 필수 검증 |
|---|---|---|
| 성능·용량 | dedicated pool, bounded workers/batch/payload, batch publish | pool capacity test, query count, perf budget |
| 동시성·정합성 | PostgreSQL fence epoch, SKIP LOCKED, item isolation, order-independent reducer | lease-loss race, transaction rollback, 동시 실행 시험 |
| 복원력 | bounded timeout/retry, last-good projection, replay audit, fail-closed collision | timeout/cancel, stale projection, replay tests |
| 보안 | least-privilege grants, strict payload validation, secret/body redaction | grant/schema test, invalid URL/payload tests |
| 자원 수명 | joined workers/renewers, closed rows/body/pool/timers | shutdown/leak tests |
| 관측성 | provider/kind failure, freshness, lag, collision, saturation 구분 | metric/log contract tests |
| 호환성·운영 | existing canonical/outbox IDs 보존, producer 완전 제거, no compatibility layer | parity tests, architecture scans, rollback doc |
| 비용 | request budget, no duplicate calls, bounded DB/network amplification | request-unit tests, queue/pool metrics |

## 21. Tech debt gate

최종 touched scope에는 다음을 남기지 않는다.

- 미완료 표식, skipped test, dead code
- authority compatibility type/table/path
- producer wrapper binary 또는 package alias
- untyped universal observation payload
- provider precedence branch
- test-only production bypass
- broad lint/race/NilAway/perf/architecture exclusion
- unbounded task, queue, retry, payload
- temporary duplicate canonical writer
- 직렬화 라이브러리의 암묵적 number spelling, map ordering 또는 HTML escaping에 의존하는 observation identity

기존 범위 밖 부채가 blocking gate에서 드러나면 위치, 실패 command, 영향과 권장 후속 조치를 보고하되 gate를 낮추지 않는다.

## 22. Completion criteria

다음을 모두 만족해야 구현 완료다.

1. provider/kind typed observation contract, Canonical JSON v1 fixture와 migration replay가 통과한다.
2. same payload next collection slot의 별도 관측이 보존된다.
3. metadata-only semantic conflict가 collision audit로 fail closed된다.
4. stale collection holder가 PostgreSQL fence로 observation/checkpoint/job state를 변경하지 못한다.
5. target generation refresh 실패·same-hash stability·empty·disable·expiry 계약과 multi-kind per-observation target 검증이 통과한다.
6. source-order permutation, clock-skew와 no-new-observation due-finalizer test가 canonical state/outbox invariance를 증명한다.
7. profile, photo의 기존 user-visible behavior가 API plane에서 보존된다.
8. API pool/worker/shutdown/readiness NFR가 검증된다.
9. retention/replay가 bounded하고 auditable하다.
10. standalone `youtube-producer`와 authority compatibility layer가 repository current surface에서 제거된다.
11. `./build-all.sh --no-bump`와 `PRE_PUSH_MODE=full ./scripts/ci/pre-push-gate.sh`가 final state에서 통과한다.
12. production migration/deploy는 별도 승인 전까지 수행되지 않는다.

## 23. 검증 경계

이 문서는 제공된 local snapshot과 그 안에 포함된 code/migration evidence를 바탕으로 작성한 replacement contract다. 2026-08-25 final state에서 migration, fencing, target generation, source-order, channel stats, API plane, retention/replay와 producer retirement 구현을 확인했고 focused Go, Node, PostgreSQL과 producer-retirement 검증을 통과했다. 전체 local CI와 canonical pre-push gate도 통과했으며 active image는 build-only/no-bump mode로 빌드했다.

현재 달성 상태는 다음과 같다.

```text
document current
implementation complete
migration replay verified locally
race/NilAway/perf/security/canonical pre-push verified locally
production operations not authorized
```
