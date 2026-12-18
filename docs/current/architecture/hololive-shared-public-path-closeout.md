# hololive-shared Public Path Closeout

## Decision boundary

public path closeout은 `hololive/hololive-shared/src` 전체 삭제가 아닙니다. 단일 runtime 실행 구현은 해당 크레이트의 `src/`에 두고, cross-runtime 계약·진성 다중 소비자·producer/consumer 양측 계약면만 shared에 남기는 것이 완료 조건입니다.

## Current state

- YouTube outbox dispatcher는 `hololive/hololive-alarm-youtube/src/youtube`가 소유합니다.
- YouTube 수집 scheduler는 Rust `hololive-collector/src/runtime`, provider별 수집기는 `src/{holodexcollector,officialcollector,youtubejscollector}`가 소유합니다.
- shared `hololive/hololive-store/src/iris/sender.rs`에는 요청·결과·`Sender`와 Iris transport 호출만 남습니다.
- runtime 설정 집계는 API `hololive/hololive-api/src/config`(`BotPlaneConfig`·`ApiWorkerProfile`, `hololive/hololive-admin/src/config.rs`의 `AdminPlaneConfig` 적재)와 worker `hololive/hololive-alarm-core/src/config`(`RuntimeConfig`·`AlarmWorkerProfile`)가 소유하고, shared `hololive/hololive-shared/src/settings.rs`에는 설정 구획 타입·loader·순수 검증만 남습니다. shared provider는 `hololive/hololive-db/src/database.rs`, `hololive/hololive-holodex/src/lib.rs`, `hololive/hololive-store/src/iris.rs`만 둡니다.
- YouTube 발송 원장 SQL과 감사 로그 값 도우미는 alarm-worker가 링크하는 `hololive/hololive-alarm-youtube/src/youtube/{store,queries}`가 소유합니다. shared `hololive/hololive-model/src/youtube`에는 API와 worker가 함께 쓰는 `tracking`·`contentid`, API·collector와 shared 내부가 쓰는 `timestamp`, worker와 shared `tracking`이 쓰는 `hololive/hololive-shared/src/alarmtiming.rs`만 남습니다. YouTube store·render와 dispatch 설정·결과(`youtube/engine.rs`)는 `hololive-alarm-youtube` 크레이트가 소유합니다.
- alarm HTTP provider(handler·route registrar·binding DTO)는 alarm-worker `hololive/hololive-alarm-sources/src/subscription/routes.rs`로 이관을 마쳤습니다. client는 hololive-api bot/admin이 쓰는 `hololive/hololive-api-shared/src/alarmhttp.rs`에 있습니다.
- `repository-ownership.allowlist`는 table owner/writer/reader 정본이고 import graph로 재해석하지 않습니다.

## Validation

2026-08-25 최종 tree에서 다음 검증을 수행했습니다.

```bash
bash scripts/architecture/check-repository-ownership.sh
```

다섯 명령과 수정한 shell script의 `bash -n`, 관련 경로의 `git diff --check`가 모두 통과했습니다. 관련 current 문서와 gate의 역할 구분이 일치하며, 이 변경은 runtime, schema, queue, retry, fallback, deploy 또는 production data를 변경하지 않습니다.
