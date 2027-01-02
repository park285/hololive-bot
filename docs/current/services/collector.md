# Service: collector

## Runtime identity

| Field | Value |
|---|---|
| Module | `hololive-collector` |
| Binary | `collector` |
| Execution | Central `c`: Podman Quadlet `hololive-collector-c.service` (fleet service `collector`); Seoul `b`: iris-seoul Podman Quadlet `hololive-collector-b.service`; kapu `d`: Podman Quadlet `hololive-collector-d.service`; Osaka `a`: host-native systemd `hololive-collector@collector-a.service` |
| Ports | `a` 30005, `b` 30015, `c` 30025, `d` 30015 (kapu loopback) |
| Health endpoint | `https://127.0.0.1:<port>/health` over H3 |
| Ready endpoint | `https://127.0.0.1:<port>/ready` over H3 |
| DB role | slot-bound `hololive_collector_a`/`b`/`c`/`d`; inherited grants through non-login `hololive_scraper` |
| TLS | `POSTGRES_SSLMODE=verify-full`; container CA (Quadlet `c`·`b`·`d`) `/run/hololive-bot/certs/postgres-ca.pem`, native CA `/etc/stack-secrets/hololive-bot/certs/postgres-ca.pem` |

## Role

collector는 Rust 크레이트 `hololive/hololive-collector`(`src/`, 설정·runtime·바이너리)와 이를 받치는 `hololive-collector-core`·`hololive-collector-lease`·`hololive-collector-youtubejs`·`hololive-collector-providers` 크레이트입니다.
순수 job 계약·target snapshot·수집 입력/결과·retry 값은 `crates/collector-core/src/collection`이 소유하며 SQL adapter에 의존하지 않습니다.
`collector-lease`는 `collector-core`의 수집 계약·오류 분류·행 변환만 사용합니다. Holodex와 공식 일정 클라이언트는 `provider-http`, 로컬 헬퍼는 `helper-process`가 필요합니다. YouTube.js 어댑터는 후자만 사용합니다.
단독 빌드의 의존성은 `cargo tree --locked -p hololive-collector-lease -e normal`처럼 패키지별로 확인합니다. 여러 패키지를 함께 검사하면 기능이 합쳐지며, 시험용 DB는 메시지 템플릿도 준비합니다.
Lease 전이·membership 판정은 `crates/collector-lease/src`, observation publish/checkpoint는 같은 크레이트의 `src/publish`가 소유하고, 두 쪽 SQL은 `crates/collector-lease/src/queries`와 `crates/collector-lease/src/publish/queries`에서 `include_str!`로 읽습니다.
발행의 lease terminal(완료·충돌 완료·PARTIAL defer)은 `src/publish`가 고르고, 발행 트랜잭션 안에서 lease 전이 함수로 실행합니다.
공용 envelope·canonical JSON·hash·lease 값은 `crates/model/src/contracts/sourceobservation`, consume·canonical/replay/retention과 private reducer는 `hololive-api`가 링크하는 `crates/youtube-observation/src/`·`crates/youtube-canonical/src/`·`crates/youtube-reconcile/src/`에 있습니다.
YouTube.js pagination은 `crates/collector-youtube-js/src/youtubejscollector.rs`, RPC DTO와 로컬 요청 pacing은 같은 크레이트의 `src/lib.rs`가 소유합니다.
YouTube observation 교차 시험(`crates/youtube-observation/src/tests/support.rs`)은 dev-dependency `hololive-collector-lease`(`crates/youtube-observation/Cargo.toml:25`)로 실제 publisher를 부릅니다.

`src/runtime/failure.rs`의 `decide_failure`·`decide_lease_run`은 callback 오류와 lease 감독 결과로 행동·fatal 보고 여부를 순수 판정하고, executor는 release·defer·로그·지표를 실행합니다.
callback 합류 전에는 수집 결과를 읽지 않으며, 감독 결과와 join된 fatal 근거의 우선순위를 유지합니다.

YouTube.js의 `rpc-execution.mjs`는 공통 실행·오류 응답·인코딩 후 byte 상한을, `rpc-errors.mjs`와 `rpc-validation-primitives.mjs`는 오류 타입과 공통 검증을 소유합니다.
collection과 live-check의 요청·응답 검증은 각각 `rpc-collection-validation.mjs`, `rpc-live-check-validation.mjs`에 있습니다.
wire 필드·실패 tuple·retry hint·엄격한 unknown-field 검증은 같은 계약입니다.

AP fleet collector입니다.
Holodex, Official Schedule, YouTube.js fetch/normalize와 PostgreSQL collection lease/checkpoint/`source_observations` Publish만 소유합니다.
Canonical persist와 notification intent는 `hololive-api` YouTube plane이 소유합니다.
`members.photo` product path는 hololive-api admin PhotoSync가 소유합니다.

## Owns

- Provider adapters and bounded collection under `collection.executor.enabled`
- DB job lease/fence and `Repository::publish` (checkpoint + observation insert)
- Slot-bound collector DB roles inheriting the non-login `hololive_scraper` grant group

## 라이브 채널·영상 확인

[관측 계약 §3.4](../architecture/youtube-three-provider-convergence-contract-v2-20260814.md#34-라이브-채널영상-확인-관측-2026-09-26)를 따릅니다.
`youtubejs_channel_live`는 `live_snapshot`만, 별도 lease의 `youtubejs_channel_live_check`는 `/v1/channel_live_check`의 `channel_live_check`만 발행합니다.
snapshot 재시도는 성공한 채널 확인의 다음 슬롯을 막지 않습니다.
영상 확인은 구조적 LIVE/검토 대상 UPCOMING membership을 유지하고 `not_before`가 지난 대상만 `youtubejs_video_live` → `/v1/video_live_check` → `video_live_check`로 확인합니다.
두 확인 kind는 youtubejs 전용이며, 채널 확인은 schema 1/generation 1, 영상 확인은 아래 개정의 schema 2/generation 2입니다.

수명 정합성 개정의 collector는 `live_snapshot` schema 1/generation 3과 `video_live_check` schema 2/generation 2를 발행합니다.
`channel_live_check`와 Holodex 세대는 그대로입니다.
API는 YouTube.js snapshot generation 2와 영상 확인 schema 1/generation 1을 받지 않습니다.
snapshot generation 2 decoder는 현행 Holodex 계약이 쓰므로 남아 있습니다([폐기 기록](../plans/2026-10-06-verified-refactoring.md), [canonical JSON 계약](../contracts/source-observation-canonical-json-v1.md)).
새 DB의 세대는 epoch-5 기준선의 `observation_contract_generations` 초기 행이 정합니다.

generation 3 snapshot의 `query`는 helper의 `streams` 질의 범위·페이지 수·종료·접근 제한을 증명합니다.
반환 영상 상태나 빈 배열에서 coverage를 추정하지 않습니다.
현행 한 페이지 호출 예산에서 continuation이 남거나 종료 플래그가 없으면 PARTIAL이며 부재 종료에 사용하지 않습니다.
접근 제한 영상도 positive 결과와 분리합니다.

영상 확인 대상은 LIVE를 먼저 확보하고 기존 1,000건 상한의 남은 자리에서 지난 UPCOMING과 예정 시각 없는 legacy_unknown을 선택합니다.
미래 UPCOMING은 전수 확인하지 않습니다.
최근 실제 영상 확인은 UNKNOWN이어도 재확인 빈도를 제한하며 positive clock을 만들지 않습니다.
신규 UPCOMING 검토 target의 우선순위는 기존 영상 확인보다 한 단계 낮고 최초 discovery도 기존 LIVE를 앞서지 않습니다.
요청·worker·retry 상한은 변경하지 않습니다.

`lifecycle_origin`은 일정·Premiere·시작 미확정 메타데이터의 `metadata_only`, 실제 수명 사실의 `observed`, 증거 미확정 기존 행의 `legacy_unknown`입니다.
열 기본값은 없어(migration 352) writer는 출처를 반드시 명시하고, 빠뜨리면 NOT NULL 위반으로 실패합니다.
메타데이터 병합은 observed/legacy_unknown을 낮추지 않습니다.
schema 2 영상 확인은 canonical 채널 identity·신뢰·무모순 시각·관측 순서를 확인한 명시적 종료에 한해 시작 미관측 UPCOMING을 정산합니다.
시작 clock과 과거 알림은 만들지 않습니다.
UPCOMING positive에는 새 요청의 `scheduled_at`과 `waiting_state_confirmed`가 필요하며 과거 정본 일정은 대체 증거가 아닙니다.

bot 방송기록 표시 보정은 `legacy_unknown`에 기댑니다.
`lifecycle_origin='legacy_unknown'`이고 `times_source`가 `provider`가 아닌 ENDED 세션은 수명 추적 도입 전 기록이라 `started_at`이 실제 시작보다 수 시간 늦을 수 있어, 시작 시각과 방송 길이 대신 저장 시각을 표시합니다(`crates/bot-commands/src/handlers/broadcast_history.rs`의 `trusted_started_at`).
이 보정 분기는 해당 조건의 세션이 0건이 되면 지우며, 0건 여부는 운영 DB 읽기 집계로 확인합니다.
종료 시각 검증(`verified_ended_at`)도 `lifecycle_origin='observed'`를 확인하므로 방송기록 조회의 `lifecycle_origin` 열은 분기를 지운 뒤에도 남습니다.

검토 영수증 `closed_unresolved`는 ENDED·전송 성공이 아닙니다.
UNKNOWN 확인 이후 운영자가 정확한 현재 원본 digest CAS(`youtube_live_review_snapshot.snapshot_sha256`, 무시한 부재 slot 배열 포함 전체 원본)로 기록하는 append-only 결정이며 canonical/head/dispatch를 바꾸지 않습니다.
저장 snapshot은 head의 무시한 부재 slot 배열을 개수·SHA-256 요약으로 바꿔 256 KiB 상한 안에 둡니다(migration 262).
기록 뒤 면제 판정은 `youtube_live_review_current_receipt`가 소유합니다.
영수증 쪽 수명 사실은 기록 시 trigger가 `youtube_live_review_receipt_facts`에 한 번 고정 저장하고, 판정은 현재 원본의 수명 사실을 이 저장값과 비교하며, runtime은 이 표를 조회만 합니다(migration 279).
원본이 현재도 검토 가능하고, 영수증 digest가 같거나 기존·신규 형식 모두에서 뽑은 수명 사실이 같을 때만 적용됩니다.
수명 사실은 session 상태·일정·출처·제목·시작/종료, head 상태·positive·종료·부재 근거·종료 후보, pending end, 가용성 판정입니다.
관측·갱신 시각, thumbnail, 무시한 부재 slot, 가용성 재확인 시각·관측 ID·evidence hash만 바뀐 경우는 기존 면제를 유지하고, 수명 사실이 바뀌면 면제를 무효화합니다.
집계와 영상 확인 대상 선택은 같은 함수를 씁니다.
미래 일정의 `legacy_unknown` UPCOMING은 `legacy_unreviewed`와 `legacy_not_due`에 남고 `unresolved_unreviewed`에서는 빠집니다.
head와 충돌하면 `state_mismatch`로 계속 셉니다.
runtime은 영수증과 snapshot·판정 함수의 조회 권한만 가지며 기록 함수는 운영자가 READ COMMITTED 트랜잭션(psql 기본)에서 사용합니다.

판정 변경은 재검토 대상이며, 같은 판정의 재확인도 기록 **전**에는 전체 원본 CAS를 무효화합니다.
기존 영수증에 없던 진단 메타데이터는 추정해 채우지 않습니다.
지속 판정은 필요한 head 수명 사실만 투영하며 큰 `ignored_absence_scheduled_for` 배열을 직렬화하거나 hash하지 않습니다.
전체 snapshot·배열 digest는 운영자가 영수증을 기록하는 CAS 경로에서만 씁니다.

기본 cadence는 2분, evidence freshness는 270초입니다.
채널 확인은 resolve_url 1회와 선택 영상 player 최대 1회, 영상 확인은 player 1회이며 초기화용 config 조회·HTML·browse 보완·transport retry·자동 redirect를 사용하지 않습니다.
기존 목록 실패로 인한 job-level PARTIAL/defer는 아래 Atomic publish 계약을 유지하며, 새 확인의 UNKNOWN 자체를 추가 재시도의 이유로 삼지 않습니다.

원시 영상·채널 identity, isLive/isLiveNow와 시작·종료 시각을 먼저 판정합니다.
UNPLAYABLE은 LIVE/종료 모두에 올 수 있습니다.
회원 offer renderer는 MEMBERS_ONLY, 명시적인 isPrivate=false는 PUBLIC, identity와 isPrivate=true가 함께 확인된 경우만 PUBLIC_UNAVAILABLE입니다.
LOGIN_REQUIRED·ERROR·messages·번역 문구만으로 공개 불가를 추정하지 않습니다.
모순·해석 불가와 요청/응답 계약 실패는 UNKNOWN으로 기록하여 과거 음성을 유지하지 않습니다.
취소·lease 상실·설정/내부 불변식 오류는 publish하지 않습니다.
Collector는 canonical 테이블에 접근하거나 종료를 직접 적용하지 않습니다.

## 시청자 수 전용 수집

시청자 표본의 생산·소비·재처리 계약은 없습니다.
YouTube.js의 전용 작업과 RPC, 공유 viewer payload·identity, canonical reducer와 저장 경로를 제거했으며 `holodex_live`는 `live_snapshot`만 발행합니다.
Holodex의 기존 `/live` 조회와 방송 상태·일정·채널 메타데이터는 유지합니다.

사용자용 라이브 템플릿과 미리보기에는 `ViewerCount`가 없습니다. 미지원 변수는 기존 템플릿 오류로 거절하고 0명으로 대체하지 않습니다. 별도 Holodex 조회를 쓰는 Stream API의 `viewer_count`는 그대로입니다.

Holodex live/schedule 작업은 채널 통계·사진 payload를 만들지 않습니다. 요청한 metadata 작업에서의 충돌은 계속 오류이며, 무관한 metadata 충돌이 방송·일정 관측을 중단시키지 않습니다.

## Atomic publish

`Publisher::publish_complete`는 `COMPLETE` terminal을 유지합니다.
Scheduler는 `PARTIAL` output에 `Publisher::publish_partial`을 사용하여 observation/checkpoint/queue와 typed `last_failure_*`를 같은 PostgreSQL transaction에서 기록합니다.
충돌이 없는 PARTIAL은 `DEFERRED`로 같은 슬롯을 재시도합니다.
하나라도 `COLLISION`이면 PARTIAL도 `observation_collision/DATA_CONTRACT`로 완료하여 `IDLE`과 다음 due 슬롯으로 전진합니다.
기존 불변 evidence를 덮어쓰지 않으며 독립 관측은 함께 확정합니다.
성공한 `COMPLETE`/`PARTIAL` terminal commit 뒤에는 별도 defer를 수행하지 않습니다.
collision complete는 `observation_collision/DATA_CONTRACT` durable diagnostic을 남기고, 성공 complete는 `last_error_code`만 지웁니다.
Release는 `shutdown_release`/`renew_failed_release`/`superseded_release` shape이며 `last_failure_*`는 보존합니다.
기존 행의 `legacy_collector` 값은 이력으로 남습니다.

Runner input의 `TargetSnapshot`은 canonical job contract가 요청한 kind를 한 번에 읽는 immutable view입니다.
요청 kind가 누락되면 fail-closed로 오류를 반환하며, 최종 authority는 계속 publish transaction의 lease fence/current projection/enabled target 검증입니다.
Snapshot은 fallback이나 publish 검증 대체 경로가 아닙니다.

membership 개정(migration 259)은 CURRENT guard를 잡은 뒤 lease·현재 target의 연속성을 검증합니다.
lease 취득 시 전체 job scope의 kind·정확한 subject 여부·개수를 저장하며, `member_since_generation`으로 무관한 projection 교체를 허용하되 자기 target 제거·재추가(ABA)와 policy 변경을 거부합니다.
취득 generation·owner·epoch·scheduled_for·expiry fence는 유지합니다.
`not_before`는 새 취득에만 적용하며 이미 진행 중인 작업을 취소하지 않습니다.
갱신은 guard를 역순으로 잠그지 않습니다.
superseded는 실행 취소·합류 후 fenced release하며 합류 실패 때 lease를 풀지 않습니다.

수집 결과는 immutable 관측과 latency만 보관합니다.
`Publisher`(`crates/collector-lease/src/publish/publisher.rs`)가 관측을 한 번 복사해 같은 순서·identity의 checkpoint와 저장 입력을 만듭니다.
Repository의 독립 payload·cursor·binding 검증과 방어적 복사는 유지합니다.
Job 계약 definition은 불변 handle을 공유하되 호출자에게 주는 kind slice와 확장 가능한 계약 map은 독립 소유입니다.

현재 publish SQL은 migration 317의 provenance 사전과 bytea observation key를 사용합니다.
공개 envelope·checkpoint·충돌·claim/replay 키는 계속 기존 소문자 hex와 출처 문자열이며 payload·dedup 의미는 바꾸지 않습니다.
사전 행은 resolver로 만들며 migration 028·030의 trigger가 연결 role과 collector instance를 고정합니다.

Payload는 raw/canonical JSON과 PostgreSQL `jsonb::text` 각각 기존 1MiB 상한을 만족해야 합니다.
문자열 내부 구분자·escape와 canonical 정수 규약을 구별하여 저장 크기를 판정하며, 임의 slack·절단·DB 상한 확대는 없습니다.
초과 원인은 `Error::PayloadTooLarge`(`crates/collector-lease/src/publish/error.rs`)로 보존하고 기존 `response_too_large/RESOURCE_LIMIT`의 bounded DEFER를 사용합니다.
scope/cursor 오류를 이 분류로 바꾸거나 INTERNAL fatal로 승격하지 않습니다.

정규화·크기 제한·digest 계산은 `Prepared::new`(`crates/collector-lease/src/publish/prepare.rs`) 한 곳이 맡습니다.
`Prepared`는 만든 뒤 바꿀 수 없으므로 Repository는 그 bytes를 다시 검증하지 않고 그대로 저장합니다.
envelope 구조 오류는 `Error::Envelope`, 그 밖의 입력 오류는 `Error::Invalid`(`crates/collector-lease/src/publish/error.rs`)로 배치 전체를 거부하며, identity·checkpoint binding·중복/충돌 guard와 배치 전체 rollback은 유지합니다.

Discovery는 due-only입니다.
GLOBAL job도 lease due predicate를 통과한 경우에만 candidate가 되며 매 cycle 무조건 enqueue하지 않습니다.
Local queue FULL은 성공이 아니라 explicit `Enqueue::Full`(`hololive/hololive-collector/src/runtime/scheduler/queue.rs`)이며 해당 discovery cycle의 남은 admission을 중단합니다.
Scheduler instance는 single-use입니다.
Start는 NEW에서만 성공하고 Stop 또는 fatal 이후 STOPPED instance는 재사용하지 않습니다.

만료 계약 개정(migration 261)은 generation header의 `valid_until`만 만료 근거로 사용합니다.
API는 같은 세대의 `not_before`가 실제로 바뀔 때 header의 `eligibility_version`을 transaction당 한 번 증가시키며, collector는 현재 header·target·lease를 직접 조회합니다.
reasons·canonical·방 정보는 읽지 않습니다.

후보 조회는 관계형 bundle·due 필터·정렬과 기존 `LIMIT+1`을 유지합니다.
같은 statement의 DB 시각으로 IDLE/DEFERRED/ACTIVE due와 `not_before`를 검사하고, 신규 대상 우선·영상 LIVE 우선·subject tie-break·queue exclusion을 적용한 뒤 제한된 후보만 전송합니다.
collector의 cadence 검증·job key 생성·runner capacity/rotation은 유지합니다.
전체 key 전송, 전체 target 캐시, eligibility delta 및 전체 lease 사실의 AP 정렬은 비용 회귀로 채택하지 않았습니다.
조회 오류나 만료는 빈 성공이나 오래된 캐시로 대체하지 않습니다.

각 runner의 성공 조회가 `jobs < limit`이고 truncated가 아니면 다음 due 힌트와 조회 시작 시각+10초 중 이른 시각까지 후보 조회를 건너뜁니다.
힌트가 NULL이면 10초이며, 꽉 찬 page·truncated·오류에는 대기하지 않습니다.
`collection.acquisition_cadence_ms=1000`과 cycle별 CURRENT generation 조회는 그대로입니다.
generation 교체는 모든 대기를, 이 프로세스의 작업 종료(성공·실패·DEFERRED·superseded release·acquire 실패)는 해당 runner의 대기를 무효화합니다.
조회 도중 끝난 작업의 무효화도 보존하며 재시작 시 대기는 비어 있습니다.

힌트는 제외 키가 아닌 enabled bundle마다 `max(최초 not_before 입장 시각, lease effective due)`를 구한 뒤 지금보다 미래인 값의 최솟값입니다.
지금 due인 bundle은 힌트에 포함하지 않습니다.
10초 상한은 다른 프로세스의 `not_before` 앞당김이나 ACTIVE 만료보다 이른 DEFERRED 전환의 반영 지연을 제한합니다.
실제 조회는 다음 acquisition tick에서 실행되므로 tick 정렬·스케줄링 지연이 별도로 더해질 수 있습니다.
lease 선점·fence·publish 권한을 캐시하지 않습니다.

후보 조회는 선점권이나 발행권이 아닙니다.
acquire는 guard 이후 target bundle statement에서도 header 만료를 확인하며 DB lease·slot·fence·membership 검증을 유지합니다.
Publish/renew/snapshot도 현재 header 만료를 사용하고 `not_before`로 이미 입장한 작업을 취소하지 않습니다.
재시작은 기존 DB lease/checkpoint/retry 상태에서 복구하며 로컬 내구 저장소나 새 fallback은 없습니다.

`collection.queue.max_age`의 fixed 상한을 넘긴 로컬 항목은 dequeue 시 lease 취득 전에 폐기합니다.
stale discard·경고를 기록하고 queue 표식을 해제한 뒤 다음 항목을 계속 처리하며, DB terminal이나 즉시 재시도는 만들지 않습니다.
Collector `hololive/hololive-collector/src/config`는 CLI 사전 점검과 runtime에 같은 profile 수치 정책·환경 관계·무접속 DB 옵션 검증을 적용합니다.

Scheduler가 queue·discovery·lifecycle과 worker·queue·batch·cadence 정책을 소유하고, executor는 단일 collector 설정과 검증된 retry bounds로 수집·발행을 실행합니다.
Provider gate는 lease 취득 뒤 snapshot 조회와 수집 동안만 점유하며, 수집 함수가 반환하면 검증·DB publish 전에 정확히 한 번 반환합니다.
반환하지 않은 수집 함수는 계속 슬롯을 점유합니다.
Admission timeout의 durable 실패·retry 정책은 그대로입니다.
Typed defer는 직접 실패와 PARTIAL 발행에 같은 `joblease` defer 문장을 쓰며, 두 경로 모두 저장 adapter에서 진단 detail을 마스킹합니다.

일반 오류의 재시도는 DB 시계 기준 `retry_min`·`retry_max`(`hololive/hololive-collector/src/config/collector.rs`) 범위로 보정합니다.
`cooldown/COOLDOWN` 진단에 유효한 명시적 retry hint가 있으면 별도의 not-before schedule로 전달하여 서버가 요구한 시각을 `retry_max`로 앞당기지 않습니다.
HTTP 429 및 `Retry-After`가 있는 503의 초·HTTP 날짜, helper의 명시적 cooldown이 이에 해당합니다.
DB 최소 대기는 계속 적용하며, 직접 defer와 PARTIAL의 발행·checkpoint·defer transaction 모두 같은 규칙을 사용합니다.
기준 시각은 lease 행 잠금 이후의 DB 시각이며 같은 전이의 `last_failure_at`과 같습니다.
다른 실패 진단은 not-before 모드를 사용할 수 없습니다.
저장된 대기는 같은 job의 다른 AP와 재시작에도 적용되지만 다른 job이나 공용 API 클라이언트 전체의 요청 예산으로 전파되지는 않습니다.

Fatal은 first-wins이며 명시적으로 분류된 INTERNAL/PROTOCOL 오류와 runner panic·result invariant·불가능한 queue 상태가 대상입니다.
Ordinary provider failure, timeout, cooldown, parser drift는 fatal이 아닙니다.
Lease-run join의 `CLEANUP_TIMED_OUT`은 callback이 실제로 합류하지 못한 경우이며, 자체 request timeout을 반환하고 끝난 callback과 구분합니다.
Lease supervision timeout만으로 process fatal을 보고하지 않는 기존 정책을 유지하며 함께 보존된 classified fatal 원인은 보고합니다.
아래 helper process cleanup timeout은 별도의 fatal shutdown 경계입니다.

Official Schedule의 mixed-invalid 응답은 유효한 row만 담은 envelope을 PARTIAL로 발행하고 Warn 로그 `official schedule rows failed to parse; publishing a partial snapshot`(`dropped`, `rows`)을 남기며, 모든 row가 잘못된 응답만 parser drift로 처리합니다.
주소가 YouTube(`youtube.com`·`*.youtube.com`·`youtu.be`)가 아닌 row는 수집 대상이 아니므로 건너뛰고 잘못된 row로 세지 않습니다.
YouTube 주소인데 영상 ID·시각·제목을 읽지 못한 row와 형식이 맞지 않는 row만 잘못된 row입니다.
envelope의 PARTIAL은 job을 미루지 않고(`Publisher::publish_partial`은 수집 결과의 부분 실패만 고릅니다) `youtube_collection_completeness_total{completeness="PARTIAL",kind="schedule_snapshot"}`으로 드러납니다.
COMPLETE는 잘못된 row가 하나도 없었다는 뜻입니다.
API schedule reducer는 관측한 row를 적용하며 응답에 없는 기존 일정의 삭제 근거로 사용하지 않습니다.

## 일반 영상 신규성 수집

`video_list` generation 2는 항목별 `publication` 증거를 사용합니다.
목록 두 RPC를 먼저 완료하고 기존 limiter를 통과하는 player RPC 최대 두 번으로 신뢰 가능한 게시 시각 또는 새 최초공개 일정을 확인합니다.
목록 helper 내부의 항목별 player 호출과 상대 게시 날짜 추정은 사용하지 않습니다.
네 RPC의 실행 시한은 기존 profile로 계산하며 fleet rate·worker·retry 상한을 늘리지 않습니다.

같은 슬롯에서 이미 수락된 목록은 재수집하지 않습니다.
후속 슬롯의 확인 진척과 최근 증거는 observation/checkpoint와 같은 transaction의 bounded cursor에 보존합니다.
최근 cache 밖의 긴 목록도 순환하며 새 head를 우선합니다.
현재 generation의 손상 cursor는 `parser_drift/DATA_CONTRACT`로 드러내고 과거 없음으로 초기화하지 않습니다.
generation 1 cursor는 새 증거 형식으로 재해석하지 않습니다.

player 근거가 부족하거나 허용된 lookup이 실패하면 목록 자체는 명시적 UNRESOLVED로 보존합니다.
취소·lease 상실·fatal 오류를 성공으로 바꾸지 않습니다.
알림 기준과 과거 영상 억제는 [API 정책](youtube-observation.md#일반-영상최초공개-신규성)이 소유합니다.

## 이벤트 등급 수집 (collector c 전용)

collector c는 `!이벤트등급` 판정에 쓰는 게임 자료를 수집해 `event_grade_observations`에 발행합니다.
다른 slot은 이 기능을 켤 수 없습니다.
worker profile의 `collection.settings.event_grade_enabled`가 `true`이고 `COLLECTOR_EVENT_GRADE_SECRET_FILE`(절대 경로)이 있을 때만 동작하며, 둘 중 하나만 있거나 `COLLECTOR_INSTANCE_ID`가 `collector-c`가 아니면 기동 오류입니다.
모든 collector profile의 `collection.settings`에는 이 키가 있어야 하고, a·b·d는 `false`입니다.
활성화하면 기동 시 DB 로그인이 `hololive_collector_c`인지 확인한 뒤 인증 파일을 읽고 프로세스 내부 Rust HTTP/2 클라이언트를 초기화합니다.
인증 파일 검증이나 TLS 초기화에 실패하면 collector가 시작하지 않습니다.

클라이언트(`crates/collector-providers/src/eventgrade`)는 고정된 JP·US·AS HTTPS origin만 호출하고 계정 발급 요청은 하지 않습니다.
지역 요청은 한 번에 하나씩 처리하며 호출당 8초 예산과 종료 시 비밀 메모리 zeroize를 적용합니다.
예산을 넘겼거나 전송이 실패했거나 응답이 크기 한도를 넘은 호출의 연결은 다시 쓰지 않고, 다음 호출이 새로 연결합니다.
종료한 뒤의 호출은 게임 서버로 보내지 않고 거절합니다.

1분마다 지역별로 catalog 한 건과 cutoff 최대 3건을 수집합니다.
각 수집은 먼저 DB 함수(`event_grade_claim_catalog`·`event_grade_claim_cutoffs`)로 60초 lease를 잡고, 클라이언트 응답을 `event_grade_publish`로 발행합니다.
발행 함수는 lease 소유자(`<instance>:<process token>`), fence epoch, 만료, 대상 세대를 지역 잠금 아래에서 다시 검사합니다.
발행할 때마다 그 지역에서 가장 오래된 관측 100건을 살펴, worker가 적용했고 발행한 지 30일이 지난 행을 지웁니다(epoch 4 migration 023).
삭제가 실패하면 그 발행도 함께 취소됩니다.
실패하면 lease를 바로 반납합니다.
catalog 충돌 chapter의 클라이언트 격리 해제는 발행이 커밋된 뒤에만 요청합니다.
collector는 방·사용자·요청을 읽지 않으며, 판정과 알림은 alarm-worker가 맡습니다.

인증 파일은 JSON(`app_version`, `api_secret`, `credentials.jp/us/as`, 세 값은 서로 달라야 함)이고 읽기 전용 일반 파일(0400 또는 0440)이어야 합니다.
중앙 배포는 `compose.env`의 `HOLOLIVE_EVENT_GRADE_ENABLED=1`일 때 `optional/event-grade` drop-in으로 `/etc/stack-secrets/hololive-bot/event-grade/secret.json`을 collector c에 mount합니다.
값은 환경 변수·로그·이미지·명령 인자에 넣지 않습니다.
앱 갱신 때는 기존 세 지역 인증 값을 유지한 채 승인된 출처의 `app_version`과 필요하면 `api_secret`을 새 읽기 전용 파일로 원자 교체하고 collector c를 재시작합니다.

**운영 제한:** [게임 서비스 약관](https://www.hololive-dreams.com/en/terms/)은 자동화·역공학·접근 제한 우회를 제한합니다.
클라이언트는 Play Integrity 요구를 우회하지 않고 해당 지역 수집 실패로 남깁니다.
활성화 전에 수집·결과 재전송 권한과 인증 값 취득 경로를 공급자에게 확인해야 합니다.

## X 타임라인 수집

collector는 `hololive-api`가 요청한 X 계정의 게시물을 로그인된 X 계정으로 읽어 `x_timeline_posts`에 저장합니다.
어느 slot이든 켤 수 있고, collector 하나는 X 계정 하나만 씁니다.
계정을 둔 collector끼리는 외부 IP가 달라야 합니다. 같은 IP에서 두 계정이 같은 대상을 읽으면 X가 서로 연관된 계정으로 볼 수 있기 때문입니다.
2027년 1월 1일 기준 collector b·c·d는 같은 외부 IP로 나가고 a(Osaka)만 다른 IP로 나가므로, 계정은 c와 a에 하나씩 둡니다.
`COLLECTOR_X_TIMELINE_SECRET_FILE`(절대 경로)이 있을 때만 동작하며 worker profile 설정은 쓰지 않습니다.
기동 시 DB 함수 `x_timeline_claim`을 대상 0건으로 호출해 DB 로그인(collector slot 역할)과 epoch-5 migration 004 적용 여부를 확인한 뒤 쿠키 파일을 읽습니다.
확인이나 파일 검증, TLS 초기화에 실패하면 collector가 시작하지 않습니다.

클라이언트(`crates/collector-providers/src/xtimeline`)는 X 웹이 쓰는 내부 GraphQL `ProfileTimeline`(`https://api.x.com`) 하나만 호출합니다.
공식 API가 아니므로 X가 질의 ID나 응답 형식을 바꾸면 수집이 실패합니다.
요청에는 쿠키 두 개(`auth_token`, `ct0`)와 X 웹의 공개 bearer를 싣고, redirect는 따르지 않으며, 응답은 2MiB까지만 읽고, 요청 하나에 20초를 씁니다.
실패한 요청을 같은 계정으로 바로 다시 보내지 않습니다. 다음 시도는 그 대상의 다음 수집 시각이고, 예외는 아래 [collector 간 분담](#collector-간-분담과-요청-상한)의 인계 하나입니다.

요청 헤더는 Windows의 Chrome 한 대가 x.com에서 보내는 값으로 고정합니다.
`User-Agent`와 `sec-ch-ua`는 Windows Chrome 159(2027년 1월 1일 기준 Windows 안정 버전)가 보내는 값을 상수로 둡니다.
함께 보내는 값은 `accept`, `accept-language`(한국어 우선), `origin`·`referer`(x.com), `sec-ch-ua-mobile`·`sec-ch-ua-platform`, `sec-fetch-*`, `x-twitter-active-user`, `x-twitter-client-language`입니다.
Chrome 안정 버전이 여러 단계 올라가면 그 버전의 Chrome이 보내는 두 값을 함께 옮겨 적습니다. `sec-ch-ua`는 버전마다 순서와 가짜 브랜드가 달라서 숫자만 바꾸면 안 됩니다.
위 헤더만 브라우저와 같습니다. `accept-encoding`은 `gzip`만 보내고, TLS와 HTTP/1.1 연결 특성은 Chrome과 다르고, `ProfileTimeline`은 브라우저가 아니라 X 앱이 쓰는 질의이며, 쿠키는 두 개만 보냅니다.

수집 대상은 `hololive-api`의 일정 포스터가 `x_timeline_targets`에 등록합니다.
일정 포스터 수집 주기(`poll_seconds`)마다 대상 계정별로 `wanted_from`을 8일 전으로, `wanted_until`을 주기의 두 배 뒤로 갱신합니다.
`wanted_until`이 지난 대상은 읽지 않으므로, 일정 포스터를 끄면 수집도 멈춥니다.
일정 포스터는 X 게시물을 이 표에서만 읽습니다. 수집이 30분 넘게 멈추면 일정 포스터의 후보 수집과 변경 감지가 불완전 수집으로 바뀝니다([X 타임라인 읽기](schedule-poster.md#x-타임라인-읽기)).

`x_timeline_claim`으로 기한이 된 대상을 하나씩 가져옵니다(한 번 깨어날 때 최대 20개).
가져오는 순간 그 대상의 다음 시도 시각이 10분 뒤로 밀립니다. collector가 중간에 종료되거나 결과 기록에 실패해도 같은 대상을 10분 안에 다시 읽지 않습니다.
수집 시작 시각은 가져올 때 받은 DB 시각으로 기록합니다. collector 서버의 시계가 DB와 달라도 기록이 거부되지 않습니다.
대상마다 최신 글부터 20개씩 읽고, 지난번에 읽은 가장 새 항목에 닿거나 `wanted_from`보다 오래된 글에 닿거나 목록이 끝나면 멈춥니다.
목록이 끝났다는 응답은 한 번만으로는 믿지 않습니다. 연달은 두 번의 수집이 같은 글에서 끝났을 때만 `wanted_from`까지 덮은 것으로 기록하고, 그 전에는 실제로 읽은 가장 오래된 글까지만 덮은 것으로 기록합니다. X가 목록을 잠깐 짧게 준 것을 전부 읽은 것으로 기록하지 않기 위해서입니다. 글이 8일 치보다 적은 새 계정은 그래서 두 번째 수집부터 완전 수집이 됩니다. 이 확인은 프로세스 메모리에 있어 collector가 다시 뜨면 처음부터 다시 셉니다. 계정을 둔 collector가 둘이면 각자 따로 세므로 확인까지 수집이 한두 번 더 걸립니다.
한 번에 최대 20쪽까지 읽습니다. 20쪽으로 `wanted_from`에 닿지 못하면 WARN 로그를 남기고 읽은 범위까지만 기록합니다. 그 뒤로는 지난번 항목에 닿으면 멈추고 더 깊이 읽지 않습니다. 같은 20쪽을 매번 다시 읽어도 범위가 늘지 않기 때문입니다. 기록된 범위가 그때보다 짧아지면(지난번 항목에 닿지 못한 수집, 다른 collector의 짧은 수집) 다시 깊이 읽습니다. 2027년 1월 1일에 확인한 대상 계정 4개의 8일 범위는 4~10쪽이었습니다.
`x_timeline_publish`는 글과 수집 범위(`covered_from`부터 `collected_at`까지)를 한 트랜잭션으로 기록합니다. 30일 지난 글은 저장하지 않고, 기록할 때마다 모든 계정의 30일 지난 글을 지웁니다. 수집이 끝난 계정의 글도 그래서 30일 뒤에는 남지 않습니다.
이미 저장한 글은 내용이 달라졌을 때만 갱신합니다.
X에서 지운 글은 알아내지 못하므로 30일이 지날 때까지 남고, 일정 포스터도 그 글을 읽습니다.
수집 범위는 대상 계정이 쓴 글과 리포스트로만 계산합니다. 다른 계정의 글이 목록에 섞여 와도 범위를 넓히지 않습니다.
전에 글이 있던 계정의 첫 쪽이 비어 오면 "다 읽었다"로 기록하지 않고 `timeline_emptied` 실패로 남깁니다.

### 요청 간격

요청 시각이 일정한 주기로 반복되지 않도록 모든 간격을 범위 안에서 매번 무작위로 고릅니다.

| 간격 | 범위 |
| --- | --- |
| 기한이 된 대상을 확인하러 깨어나는 간격 | 40~80초 |
| 한 대상의 다음 수집까지 | 3~5분 |
| 같은 대상의 쪽과 쪽 사이 | 2~6초 |
| 한 대상을 마치고 다음 대상을 읽기 전 | 6~25초 |
| 보류가 끝난 뒤 다시 시작하기까지 더하는 시간 | 5~90초 |

collector가 시작하면 첫 간격만큼 기다린 뒤에 처음 읽습니다.
한 대상의 수집 간격은 깨어나는 간격이 더해져 평균 약 4분 30초입니다.
수집이 한 번 실패하면 다음 성공까지 보통 길어야 약 14분입니다. 같은 주기에 깊이 읽는 대상이 많으면 더 걸릴 수 있습니다. 일정 포스터의 최신 기준 30분은 이 값보다 길어야 하므로 수집 간격의 상한을 올릴 때는 그 기준도 확인합니다.

### collector 간 분담과 요청 상한

collector 하나는 쿠키 파일의 X 계정 하나로만 읽습니다.
계정을 둔 collector가 여럿이면 `x_timeline_claim`의 임대(10분)로 대상을 나눕니다. 기한이 된 대상을 먼저 가져간 collector가 읽고, 그동안 다른 collector는 같은 대상을 가져가지 못합니다. 어느 collector가 어느 대상을 읽는지는 고정하지 않습니다.
계정 하나는 1시간 구간마다 120번까지만 요청합니다. 다 쓰면 읽은 데까지 발행하고 그 구간이 끝날 때까지 쉽니다. 구간은 고정이라 경계를 사이에 두면 짧은 시간에 최대 240번이 될 수 있고, collector가 다시 뜨면 처음부터 셉니다. 대상 5개를 계정 하나로 읽을 때의 평소 요청 수는 1시간에 약 70번입니다. 대상이 8개를 넘으면 계정 하나로는 이 간격을 지키지 못하고 상한에 닿아 쉬게 됩니다.
계정이 세션 거부나 요청 한도로 보류되면 그 collector는 보류가 끝날 때까지 대상을 가져오지 않습니다. 이때 실패한 대상은 1분 뒤 다시 기한이 되어 계정을 둔 다른 collector가 가져갑니다(인계). 다른 collector가 없으면 보류가 끝난 뒤 같은 collector가 읽습니다.

저장하는 글은 대상 계정이 직접 쓴 글입니다. 자기 글에 단 답글은 `reply`로 표시해 함께 저장하고, 리포스트는 저장하지 않습니다.
고정 글은 저장하지만 수집 범위 계산에는 쓰지 않습니다.
본문은 t.co 주소를 원래 주소로 바꾸고, 남은 t.co 주소를 지우고, HTML entity 다섯 가지를 되돌립니다. 긴 글은 전체 본문을 씁니다. jsonb가 담지 못하는 NUL 문자는 본문·이름·사진 주소에서 공백으로 바꿉니다.
사진 주소는 `pbs.twimg.com`의 `?name=orig` 형식입니다. 행 형식은 `hololive_model::contracts::xtimeline::Post`(schema version 1)입니다. 인용한 글을 해석하지 못하면 WARN 로그 `X quoted post is unreadable`에 게시물 번호와 원인을 남기고 인용 없이 저장합니다.

실패하면 `x_timeline_fail`이 사유(`last_error`)를 남기고 연속 실패 횟수(`failures`)를 올립니다.

| 사유 | 뜻 | 다음 시도 |
| --- | --- | --- |
| `session_rejected` | HTTP 401·403 또는 X 오류 코드 32·64·89·215·326·353 | 그 계정을 30분 쉽니다. 거부가 이어질 때마다 두 배로 늘려 최대 6시간까지 쉬고, 쪽을 하나라도 받으면 30분으로 돌아갑니다 |
| `rate_limited` | HTTP 429 또는 X 오류 코드 88 | 그 계정을 `x-rate-limit-reset`까지 쉽니다(1분 이상 1시간 이하, 값이 없으면 15분) |
| `upstream_http_<코드>`, `transport`, `timeout`, `response_limit` | X 응답 또는 전송 문제 | 그 대상만 다음 수집 간격 뒤 |
| `decode_json`, `decode_post`, `timeline_missing` | 응답 형식이 다르거나 계정을 읽을 수 없음 | 그 대상만 다음 수집 간격 뒤 |
| `timeline_emptied` | 전에 글이 있던 계정의 첫 쪽이 비어 있음 | 그 대상만 다음 수집 간격 뒤 |
| `publish` | DB 기록 실패 | 그 대상만 다음 수집 간격 뒤 |

성공한 응답의 남은 요청 한도(`x-rate-limit-remaining`)가 50 미만이면 읽은 데까지 발행하고 한도가 초기화될 때까지 그 계정을 쉽니다.
계정이 쉬기 시작하면 사유를 WARN 로그 `X timeline account is on hold`로 남깁니다. `request_budget`은 X의 남은 한도가 적거나 위 1시간 상한을 다 쓴 경우입니다. 두 조건이 겹치면 더 늦은 시각까지 쉽니다.
`session_rejected`가 이어지면 쿠키가 만료됐거나 계정이 잠긴 것이므로 쿠키 파일을 교체해야 합니다.
요청 수와 응답 코드는 `hololive_http_client_requests_total{client="x_timeline"}`로 볼 수 있습니다.

쿠키 파일은 JSON(`{"auth_token":"…","ct0":"…"}`, 다른 키는 허용하지 않음)이고 읽기 전용 일반 파일(0400 또는 0440)이어야 합니다.
중앙 배포는 `compose.env`의 `HOLOLIVE_X_TIMELINE_ENABLED=1`일 때 `optional/x-timeline` drop-in으로 `/etc/stack-secrets/hololive-bot/x-timeline/cookies.json`을 collector c에 mount합니다.
Osaka의 collector a는 호스트에서 바로 실행되어 mount가 없습니다. 그 호스트의 `/etc/stack-secrets/hololive-bot/collector.env`에 `COLLECTOR_X_TIMELINE_SECRET_FILE=/etc/stack-secrets/hololive-bot/x-timeline/cookies.json`을 두고, 파일은 서비스 계정(`hololive`, 그룹 `opc`)이 읽을 수 있게 둡니다. 이 줄을 지우고 collector a를 재시작하면 꺼집니다.
값은 환경 변수·로그·이미지·명령 인자에 넣지 않습니다.
collector는 시작할 때만 파일을 읽습니다. 쿠키를 바꿀 때는 새 읽기 전용 파일로 원자 교체하고 그 collector를 재시작합니다.
[X Spaces](x-spaces.md)는 쿠키를 파일로 두지 않지만 이 기능은 파일로 받습니다.
두 기능은 서로 다른 X 계정을 씁니다. 한 계정이 잠겨도 다른 기능이 멈추지 않게 하기 위해서입니다.
외부 IP는 호스트의 경로 설정에 달려 있습니다. 경로를 바꾸면 계정을 둔 collector끼리 IP가 겹치지 않는지 다시 확인합니다.
Osaka의 외부 IP는 VPN 출구입니다. 그 계정의 쿠키는 같은 출구에서 로그인해 만드는 편이 안전합니다.

**운영 제한:** [X 이용약관](https://x.com/en/tos)은 사전 서면 동의 없는 crawling·scraping을 금지합니다.
계정이 잠기거나 정지될 수 있으며, 그때 그 계정의 수집은 `session_rejected`로 멈춥니다.
요청 간격을 줄이거나, 쪽 수 상한과 계정당 요청 상한을 올리거나, 실패한 요청을 같은 계정으로 다시 보내도록 바꾸지 않습니다.
하루 내내 같은 빈도로 읽는다는 점은 그대로입니다. 일정 변경 글을 밤에도 놓치지 않기 위해서입니다.

## Provides

| Contract | Type | Path/Event/Queue | Consumers |
|---|---|---|---|
| Source observations | PostgreSQL | `source_observations` / `source_observation_queue` | `hololive-api` YouTube plane |
| Collector health/ready | H3 | `/health`, `/ready` | Podman/Compose/systemd healthcheck |

## Consumes

| Dependency | Purpose | Failure impact |
|---|---|---|
| PostgreSQL | lease/checkpoint/observation insert over `verify-full` TLS | collection handoff fails |

## Must not own

- Canonical community/content/live/stats/profile/photo tables
- Notification outbox / observation claim/finalize
- Proactive notification egress owned by `alarm-worker`

## Startup requirements

- PostgreSQL availability
- slot-specific strict `STACK_WORKER_PROFILE_FILE` with the `collection` worker
- `COLLECTOR_RUNTIME_ALLOWED=true`
- `COLLECTOR_INSTANCE_ID=collector-{a,b,c,d}`
- `POSTGRES_USER=hololive_collector_<slot>` matching `COLLECTOR_INSTANCE_ID`
- `POSTGRES_SSLMODE=verify-full` and `POSTGRES_SSLROOTCERT` set to the container/native CA path above
- Central startup uses the Quadlet units `hololive-collector-c.container` and `hololive-youtube-po-c.container` (`deploy/quadlet/hololive-bot/`) for fleet member `c` and its issuer. iris-seoul uses the Quadlet units in `deploy/podman/iris-seoul/` for `collector-b` and issuer `hololive-youtube-po-b`.
  kapu uses the Quadlet units in `deploy/podman/kapu/` for `collector-d` and issuer `hololive-youtube-po-d`.
  Osaka `a` runs only as a native systemd unit.
  All deployments follow the [paired collector/issuer procedure](../runbooks/collector.md#isolated-po-token-lifecycle).

## Shutdown behavior

- Stop the collector scheduler and YouTube.js helper.
- Do not claim or update observation queue rows.

YouTube.js helper는 `runtime_base_dir`(`crates/collector-youtube-js/src/config.rs`) 아래 unique `0700` directory의 private UDS만 사용하고, socket unlink와 directory cleanup은 collector(Rust)가 단독 소유합니다.
Collector는 helper를 `--max-old-space-size=192`로 띄워 V8 old space를 collector 메모리 상한 안의 Node 몫으로 제한합니다.
지정하지 않으면 V8 기본 한도가 cgroup 크기를 따라 커집니다.
정상 종료는 SIGTERM 뒤 drain을 기다리며 configured timeout에만 SIGKILL을 쓰고, `Close`가 `CLEANUP_TIMED_OUT`이면 runtime은 fatal shutdown입니다.
`/ready`는 helper `Healthy`(READY), PostgreSQL queue probe, scheduler RUNNING, 첫 collection terminal commit, processed observation handoff를 증명합니다.
provider freshness stale이나 local queue full은 `/ready` 503 조건이 아닙니다.

Canonical success-response ceiling env는 `COLLECTOR_MAX_SUCCESS_RESPONSE_BYTES`입니다. 없으면 documented default입니다. 명시적 empty는 startup fail입니다.

Helper bootstrap(`/v1/bootstrap`)은 `protocol_version`과 `limits`만 받고, bootstrap·`/health` 응답에는 proxy 항목이 없습니다.
Bootstrap은 READY 전에 공유 수집 Innertube와 단일 시도 transport에 묶인 라이브 확인용 Innertube를 요청 context 밖에서 upstream config 조회 없이(`retrieve_innertube_config: false`) 만들고, 라이브 확인용 세션의 user agent로 PO 발급 controller도 함께 만듭니다.
생성에 실패하거나 라이브 확인용 세션의 user agent가 client context와 다르면 helper는 FAULTED로 종료하며, 실패한 생성을 RPC에서 다시 시도하지 않습니다.
그래서 READY helper의 `/health`에는 첫 라이브 확인 전부터 PO 발급 상태가 실립니다.
Helper는 proxy 없이 Node 내장 `fetch`로만 YouTube에 접속하며 upstream proxy 설정 경로는 없습니다.
Collection RPC는 `protocol_version`과 `max_success_response_bytes`를 전달하며 `proxy_url`이나 `max_aggregate_bytes`를 받지 않습니다.
Success와 error envelope는 분리되고 unknown field, trailing JSON value, HTTP status/error tuple mismatch는 protocol mismatch로 fail-closed됩니다.
collector의 request cancellation이나 client disconnect는 해당 RPC의 `AbortSignal`에만 전파됩니다.

YouTube.js upstream 오류 분류는 helper의 공통 분류기가 소유합니다.
라이브러리 HTTP 401/403은 `configuration_error/CONFIGURATION`, 429는 `cooldown/COOLDOWN`이며 본문 연결 종료와 일반 upstream 실패는 `collection_failed/TRANSIENT`입니다.
탭 없음은 파싱 전 원문 목록이 비어 있지 않고 모든 항목의 경로가 확인된 경우에만 확정합니다.
파서가 진단 없이 제거하는 null·빈 객체나 경로 불명 항목이 있으면 부재로 판단하지 않습니다.
요청 탭이 확인된 성공 경로에서는 무관한 탭의 선택적 URL 누락을 허용하며, URL의 query·fragment·후행 slash는 탭 경로 비교에 영향을 주지 않습니다.
반환된 요청 탭의 유일한 선택 상태·본문·제공된 채널 식별자를 검증하고 해당 본문만 수집합니다.
채널 홈 응답에서 선택된 Home(`featured`) 탭 본문은 수집하지 않으므로 파싱하지 않으며, 그 영역의 파서 오류는 실패로 보고하지 않습니다.
홈 응답의 header·metadata·탭 목록·alerts와 다른 탭이 선택된 응답의 본문은 그대로 파싱합니다.
라이브러리가 파싱 오류를 기록한 뒤 노드를 제거하는 경우도 호출별 오류를 보존하여 `parser_drift/DATA_CONTRACT`로 거부합니다.
본문과 continuation 페이지의 원문 행 수(continuation 항목 제외)와 SDK 영상·게시물 목록의 길이가 다르면 같은 코드로 거부합니다.
SDK는 미지 renderer, `contentType` 없는 lockup, null 행을 진단 없이 목록에서 빼고 중첩 shelf 항목은 더하므로, 이 비교가 조용한 누락·추가를 막습니다.
공유 게시물 안에 다시 파싱된 원본 게시물은 이 채널의 행이 아니므로 목록에서 빼고 대조합니다.
streams 행의 상태는 SDK의 `is_live` 추정값이 아니라 원문의 구조화된 표시로만 정합니다.
lockup은 `THUMBNAIL_OVERLAY_BADGE_STYLE_LIVE` 배지가 LIVE, `Upcoming` 배지가 UPCOMING, 재생 시간 배지가 ENDED이고 legacy videoRenderer는 LIVE_NOW 배지·time-status overlay·`upcomingEventData`를 씁니다.
표시가 없는 행과 제목 노드가 없는 lockup은 종료나 빈 제목으로 추정하지 않고 `parser_drift`입니다.
세션은 `generate_session_locally`로 `hl=en`이 고정되어 배지 문자열이 지역화되지 않습니다.
채널 404·파싱·네트워크 실패를 빈 성공으로 바꾸지 않습니다.
continuation 단계에서는 연결·본문 수신 실패, transport가 분류한 upstream 5xx, 시간 초과만 앞 페이지까지의 부분 결과(`continuation_transient`)로 남기고, HTTP 4xx는 기존 분류로 실패하며 그 밖의 SDK 처리 예외는 `parser_drift/DATA_CONTRACT`입니다.
SDK의 endpoint 호출, 초기 browse 이동, continuation과 요청 취소 동작을 유지하며 새 재시도나 fallback은 추가하지 않습니다.
Helper 자체 불변식·프로그래밍 결함은 INTERNAL, helper 프로토콜 불일치는 PROTOCOL로 유지하며 parser drift는 DATA_CONTRACT입니다.
초기화 중 drain은 늦게 생성된 자원까지 정리한 뒤 bootstrap을 거부하며 READY로 되돌아가지 않습니다.

Channel live snapshot RPC는 시각 없는 예정 영상마다 raw player를 한 번 조회합니다.
같은 helper가 앞선 lease 슬롯에서 확인한 먼 예정 영상의 시각은 최대 10분 재사용하고 조회 수에서 뺍니다.
재사용 행은 원래 슬롯 시각을 관측 행의 `schedule_observed_at`으로 실어 API가 더 새 일정과 비교하게 합니다(runbook의 YouTube.js live schedule metadata 절).
Collector는 live 요청마다 조회 상한 `max_schedule_lookups`(`CHANNEL_LIVE_MAX_SCHEDULE_LOOKUPS`=32, protocol 최대값, `crates/collector-youtube-js/src/limits.rs`)를 보내고, 후보가 상한을 넘으면 helper가 player 요청 전에 `response_too_large/RESOURCE_LIMIT`로 거부합니다.
Helper는 성공 응답(`live_query`와 함께)과 실패 응답에 실제 조회 수 `schedule_lookups`를 싣고, collector는 RPC 뒤 그 수만큼 기존 limiter 예약을 하나씩 기다려 다음 RPC가 같은 간격을 두게 합니다.
그래서 `youtubejs_channel_live`의 호출 예산은 RPC 1회와 조회 32회입니다.
실행 프로필이 호출마다 요청 시한을 곱하므로, RPC 하나를 HTTP 시한 하나가 묶는 이 경로의 수집 시한은 실제 최악(약 5분)보다 넉넉합니다.
조회 수 보고는 같은 image의 collector와 helper가 exact-key로 맞추는 짝 변경이며, collector는 `live_query`가 있으면 `schedule_lookups`가 반드시 있어야 하고 오류 본문의 명시적 0은 거부합니다.
지불 대기 중 수집 문맥이 끝나면 남은 조회는 기다리지 않고 limiter에 예약해 다음 RPC가 그만큼 기다립니다.
helper에 요청을 다 보냈는데 검증된 helper 본문을 받지 못하면(HTTP 시한 초과·취소·연결 끊김·잘못된 본문) 보낸 조회 수를 알 수 없으므로 요청한 상한(32)만큼 같은 방식으로 예약합니다.
helper는 요청이 끊기면 진행 중인 조회를 중단하므로 상한이 실제 조회 수의 상한입니다.
요청을 보내기 전에 실패했거나, 검증된 helper 오류 본문이 조회 수를 생략(0건)했으면 예약하지 않습니다.
transport의 player 1회 재전송은 조회 1건으로 셉니다.

Channel live snapshot은 정규화 중 출력 크기의 하한을 검사하고, 예정 영상의 metadata가 해결될 때마다 scheduled/LIVE/unavailable 표현으로 하한을 갱신합니다.
한도 초과가 확정되면 다음 player 요청을 중단합니다.
미해결 restricted 중복은 고유 identity로 축소될 수 있으므로 원문의 큰 제목을 그대로 예산에 넣어 거절하지 않습니다.
최종 RPC 검증이 전체 응답 크기를 확인하며 raw upstream 응답의 최대 메모리까지 이 예산으로 제한하지는 않습니다.

## Provider HTTP

Holodex와 Official Schedule fetch는 collector-owned `providerhttp` transport만 사용합니다.
Redirect는 follow하지 않습니다.
Holodex base URL은 clean path prefix(`/api/v2`)를 허용하고 Official Schedule은 origin-only입니다.
Request ceiling은 `HOLODEX_TIMEOUT_SECONDS`와 `OFFICIAL_SCHEDULE_TIMEOUT_SECONDS`이며 0/음수는 startup에서 거절합니다.
HTTP 401/403은 `configuration_error/CONFIGURATION`이고, 429와 Retry-After가 있는 503은 `cooldown/COOLDOWN`입니다.

## Observability

- Logs: `sudo journalctl -u hololive-collector-c.service -f` (central `c`)
- Health: `https://127.0.0.1:30025/health`
- Ready: `https://127.0.0.1:30025/ready`
- Metrics: each slot serves `:30096` (Quadlet `c` publishes it on `HOLOLIVE_METRICS_PORT_BIND_IP`)
- 취득·갱신·publish의 `superseded`는 phase별로 구분합니다. empty 결과는 durable terminal commit 뒤에만 성공으로 셉니다.
- `youtube_observation_publish_duration_seconds{provider,kind}`는 job kind별 발행 트랜잭션(fence 확인·관측 저장·lease 종료) 한 번의 소요 시간이며 결과와 무관하게 모든 발행 시도를 기록합니다.
  `youtube_observation_publish_encoded_bytes{provider,kind}`는 commit된 발행이 SQL에 보낸 관측 JSON 크기이며, 상단 버킷(6·7·8 MiB)으로 8 MiB 배치 상한 근접 빈도를 봅니다.
- `youtube_observation_accept_interval_seconds`는 checkpoint가 실제 전진한 두 수락 사이 간격입니다.
  첫 관측·중복·collision은 표본을 만들지 않습니다.
  `youtube_observation_last_accepted_timestamp_seconds`는 마지막 실제 수락을 기록합니다.
- `youtube_collection_discovery_cycles_total{result}`는 후보 탐색 cycle 결과(`ok`, `candidate_load_failed`)입니다.
  투영 세대 교체(superseded)만 있는 cycle은 `ok`입니다.
  탐색 실패 WARN `YouTube collection candidate discovery failed`는 job 필드 없이 runner 실패에만 `provider`·`job_kind`를 붙이며, 같은 대상의 연속 실패 동안 첫 건과 1분 간격 요약(`since`, `suppressed_cycles`)만 남깁니다.
  복구되면 `YouTube collection candidate discovery recovered` INFO 한 건을 남깁니다.
- 종료나 fatal로 scheduler context가 취소된 뒤 생긴 `CANCELED`는 `YouTube collection job canceled by shutdown`(후보 탐색은 `YouTube collection candidate discovery canceled by shutdown`) INFO로 기록합니다.
  attempt metric과 durable 진단은 그대로 canceled이며, 바깥 context가 살아 있는 취소(renew 실패 등)는 실패 WARN입니다.
- 연결 거부·호스트/네트워크 경로 없음(DB와 provider HTTP 공통)과 PostgreSQL SQLSTATE class `08`·`57P01`~`57P03`은 `collection_failed/TRANSIENT`, 연결 dial 타임아웃과 DB pool 연결 대기 시한 초과는 `collection_timeout/TIMEOUT`입니다.
  인증 실패나 TLS 검증 실패 같은 그 밖의 연결 오류는 미분류 `collection_internal_invariant/INTERNAL`로 남습니다.
  두 분류 모두 fatal이 아닙니다.
- `youtubejs_po_proof_state{state}`·`youtubejs_po_proof_last_error{code}`·`youtubejs_po_proof_*_total`은 scrape마다 helper `/health`의 PO 발급 진단을 읽은 값입니다.
  READY helper는 첫 라이브 확인 전에도 발급 controller가 있어 `COLD`부터 보고하며, `NONE`은 bootstrap 전처럼 controller가 없는 상태입니다.
  발급 실패는 helper READY와 `/ready`를 바꾸지 않으므로 무토큰 저하(`UNAVAILABLE` 지속)는 이 지표로 봅니다.
  읽기 실패는 상태를 추정하지 않고 `youtubejs_helper_health_scrape_success` 0으로만 남깁니다.
- API target 지표는 여섯 collection job의 baseline 수요와 due/eligibility를 표현합니다.
  freshness 때문에 잠든 `video_live_check`는 누락된 필수 metric으로 간주하지 않습니다.
  `/ready` 성공은 수집 지연이나 queue full 부재의 증명이 아닙니다.

## Related docs

- `../runbooks/collector.md`

## Discovery 오류의 진행 범위

후보 조회에서 명시적인 runner/target 계약 오류(`joblease::Error::CandidateContract`, `crates/collector-lease/src/error.rs`)가 발생하면 그 runner의 페이지를 거절하고 독립 runner 조회를 계속합니다.
mixed poll interval bundle은 실행하지 않습니다.
실제 조회 지점과 잔여 capacity를 기준으로 cursor를 진행시키되 cycle 실패와 runner 진단은 유지합니다.
취소·stale projection·DB/조회 스트림 오류는 전역 중단하며, local 오류 표식으로 완화하지 않습니다.
기존 queue capacity·enqueue dedup·projection generation·lease/fence·원자적 publish 예산은 그대로 적용합니다.

Holodex metadata는 `channel_photo`만 발행하며 `channel_profile`은 YouTube.js가 소유합니다.
DB는 Holodex profile의 신규 발행을 거부하고, 보존 관측의 replay는 `unsupported_contract` DEAD_LETTER로 종결합니다.
퇴역 profile을 다시 발행하는 image는 사용할 수 없으며 fix-forward합니다.

커뮤니티 좋아요·댓글 표시는 영문 K·M·B, 만·万, 억·億과 정수 쉼표 묶음을 문자열 전체로 해석합니다.
`likes`·`comments` 접미어도 허용하고 소수 자릿수를 문자열로 이동해 `1.001K`를 1001로 보존합니다.
표시값이 있는데 비었거나 지원하지 않는 단위·본문이 붙으면 `parser_drift/DATA_CONTRACT`로 거절합니다.
원천 필드 자체가 없는 경우의 기존 정수 0 기본값과 wire 형식은 유지합니다.
