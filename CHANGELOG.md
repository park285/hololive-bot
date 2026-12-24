# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- X 스페이스 수집기에서 과도한 CPU·메모리 사용과 호출 스택 초과 문제가 보고된 `domutils` 3.2.2를 제거했습니다. 이제 HTML 파싱과 요소 검색 모두 4.1.2를 사용합니다.
- 관리자 화면에서 바꾼 멤버 이름, 별칭, 채널 ID, 졸업 여부와 사진 동기화 결과를 봇 명령, 공개 페이지, 카드 미리 렌더링이 다음 조회부터 반영합니다. 이전에는 최대 5분 늦게 보일 수 있었습니다.
- 종료할 때 새 명령은 바로 받지 않고 실행 중인 명령은 기존 종료 기한 안에서 마칠 시간을 줍니다. 그때까지 끝나지 않은 명령은 `outcome_unknown`으로 기록합니다. 명령이 실행 중이면 종료가 최대 25초쯤 걸릴 수 있습니다.
- 비정상 종료로 끝나지 않은 명령은 재시작 후 메시지를 다시 넘겨받는 즉시 `outcome_unknown`으로 닫고 다시 실행하지 않습니다. 같은 방의 다음 명령은 약 5분을 기다리지 않습니다. 닫은 명령은 `bot_durable_command_outcome_unknown_total`에 집계합니다.
- `alarm_dispatch`가 공식 카카오 방에 보낸 알림이 `attempt_timeout` 안에 확인할 수 있는 결과를 받지 못하면 다시 보내지 않고 격리합니다. Iris 방의 재시도 규칙은 그대로입니다.
- 알림을 여러 묶음으로 저장하다가 뒤쪽 묶음이 실패해도 이미 저장한 알림의 발송을 바로 깨웁니다. claim 응답을 기다리는 중에 발송이 취소돼도 claim 키가 최대 24시간 남지 않습니다.
- 만료된 이벤트 등급 요청은 주기마다 지역별로 최대 100건씩 정리합니다.
- alarm-worker의 `/ready`와 `/internal/ready`가 PostgreSQL과 Valkey를 동시에 확인합니다. 두 곳이 모두 응답하지 않을 때 걸리는 시간이 최대 4초에서 2초로 줄고 응답 본문은 같습니다.
- 유튜브 수집에서 DB 연결 대기나 접속 시간이 초과되면 `collection_timeout`으로, 커서를 읽을 때 연결이 거부되거나 끊기면 `collection_failed`로 기록합니다. 이전에는 모두 `collection_internal_invariant`였습니다.
- 유튜브 수집 실패의 `error_detail` 로그와 DB에 저장하는 마지막 실패 내용에 같은 원인을 한 번만 적습니다. 이전에는 `collection job fence was lost: collection job fence was lost`처럼 원인이 되풀이돼, 2048바이트에서 자를 때 뒤에 있는 PostgreSQL `DETAIL`과 `HINT`가 빠질 수 있었습니다.
- 유튜브 plane의 상태 관측이 실패하면 `youtube plane observation failed` 경고에 작업 이름과 원인을 남깁니다. 합방 멤버 조회 실패 로그에도 원인을 남기고, 알람 목록 조회 실패는 오류 로그로 남깁니다.
- 라이브, 예정, 일정, 일정표, 기념일 달력, 방송 이력, 방송 시간, 방송 썸네일, 알람 명령이 조회, 변경, 내려받기에 실패해 오류 답장을 보내면 `command execution succeeded` 대신 `command failed after error reply` 경고를 남기고 `error_key`에 답장 종류를 적습니다. 이름 누락처럼 입력을 안내하는 답장은 전과 같이 성공으로 기록합니다. 사용자가 받는 답장은 같습니다.
- 라이브, 예정, 알람, 기념일 달력, 일정표, 이벤트 등급 명령과 달력 미리 렌더링의 실패 로그가 `error` 필드에 `postgres: pool is closed` 같은 실제 원인까지 남깁니다. 멤버 조회나 일정표 그리기에 실패한 명령의 `command execution failed` 로그도 같습니다. 이전에는 `read live query snapshot`처럼 실패한 단계만 남았습니다.
- 일정표를 제한 시간 안에 그리지 못한 명령의 로그는 `render schedule card: deadline exceeded`로 적습니다. 이전에는 앞의 `render schedule card`가 두 번 들어갔습니다.
- 시작할 때 운영체제의 신뢰 인증서를 읽지 못하면 hololive-api와 alarm-worker가 남기는 오류에서 `holodex: config: load Holodex TLS trust roots:` 부분이 빠집니다. 그 앞의 단계 이름(hololive-api의 `build Holodex TLS config`, `build official schedule TLS config`, `build schedule poster TLS config`, `netguard: load platform tls`와 alarm-worker의 `provide holodex service: TLS`)과 그 뒤의 실제 원인은 그대로입니다. collector의 `load provider TLS trust roots:`도 바뀌지 않습니다.
- alarm-worker가 YouTube 알림을 보낸 뒤 결과를 DB에 기록하는 작업(발송 완료, 발송 실패)은 재시도와 결과 재조회를 합쳐 5초 안에 끝냅니다. 요청 재발급은 5초 안에 한 번만 기록하고 재시도와 결과 재조회를 하지 않습니다. 이전에는 단계마다 30초씩 따로 기다려, DB가 느리면 다음 YouTube 알림 발송까지 2분 넘게 밀릴 수 있었습니다. 5초 안에 기록하지 못한 알림은 `SENDING`으로 남고 `youtube_delivery.lock_timeout_ms`가 지나면 격리되며 다시 보내지 않습니다. 재시도할 수 있는 발송 실패와 요청 재발급도 기록하지 못하면 같은 방식으로 격리됩니다. 요청 재발급을 커밋했지만 응답만 받지 못한 알림은 이미 재시도 대기로 바뀌어 있어 평소대로 처리합니다. 본문을 만들지 못한 것처럼 보내기 전에 난 실패의 기록도 5초 안에 끝냅니다. 이 실패를 기록하지 못한 알림은 보낸 적이 없으므로 선점된 `PENDING`으로 남고, `youtube_delivery.lock_timeout_ms`가 지나 선점이 풀리면 다시 처리합니다.
- alarm-worker가 YouTube 알림의 상태 변경을 DB에 기록했는지 확인하지 못할 때 남기는 `YouTube delivery lifecycle transition was not confirmed` 오류에 `delivery_ids`, `request_base_id`, `generation`, `room_id`, `send_state`를 추가합니다. `send_state`는 발송이 받아들여졌으면 `accepted`, 보내지 않은 것이 확실하면 `not_sent`, 거절됐지만 방에 도착했을 수 있으면 `uncertain`입니다. 발송 실패 원인을 적는 `Failed to send per-room delivery`와 `Failed to send grouped delivery` 경고는 실패를 DB에 기록하지 못해도 남깁니다. 이전에는 기록에 성공했을 때만 남겼습니다.
- alarm-worker의 YouTube grouped 발송 로그에 `delivery_ids`, `follower_delivery_ids`, `request_base_id`, `generation`을 추가합니다. 로그 한 줄로 `youtube_notification_delivery` 행을 바로 찾을 수 있습니다. 이전에는 방, 건수, 시각을 맞춰 추정해야 했습니다. 원인만 적던 `Failed to prepare grouped fallback`, `Failed to freeze grouped fallback`, `Invalid persisted provider request`, `Failed to freeze delivery request; preserving preparation`, `Invalid frozen delivery request`에는 `room_id`도 추가합니다. `follower_delivery_ids`는 같은 게시물·방송과 방의 별칭 행이며, `SENDING`으로 바꾸기 전의 로그에는 없습니다. `request_base_id`와 `generation`은 요청을 고정하기 전의 로그에는 없습니다. `YouTube delivery lifecycle transition was not confirmed` 오류에도 `follower_delivery_ids`를 추가합니다.
- alarm-worker가 YouTube 발송 완료나 `SENDING`에 오래 머문 알림의 격리를 커밋했는지 알 수 없어 DB를 다시 읽다가 시간 초과나 DB 오류로 확인하지 못하면 `hololive_youtube_delivery_commit_adjudication_total`의 `result`를 `mixed`가 아니라 `indeterminate`로 집계합니다. 발송 완료와 이 격리의 `mixed`는 다시 읽은 기록이 서로 맞지 않을 때만 셉니다.
- alarm-worker가 방송을 확인할 때 한 채널에서 오류가 나도 다른 채널의 방송 시작 알림은 그 주기에 보냅니다. 이전에는 한 채널만 실패해도 그 주기에 고른 시작 알림을 모두 버렸습니다. 여러 채널이 실패하면 `alarm scheduler loop iteration failed` 경고의 `error`에 채널마다 한 줄씩 원인을 남깁니다. 또 Holodex 응답에 같은 예정 방송이 두 번 들어 있거나 예정 알림의 채널이 맞지 않아 저장할 수 없어도 다음 주기의 확인이 멈추지 않습니다. 이전에는 워커를 다시 시작할 때까지 모든 채널의 확인이 멈췄습니다.
- YouTube 관측을 처리하다가 DB 접속 시간이 초과되면 `source_observation` 워커의 시도 결과를 `failed`가 아니라 `timeout`으로 집계합니다. 재시도 규칙은 같습니다.
- 주간 일정표 사진이 붙은 변경 글은 사진을 끝까지 읽고 나면 대응 모델이 실패해도 다음 주기에 사진을 다시 읽지 않습니다. 이전에는 대응이 성공할 때까지 주기마다 그림 판정, 기간 읽기, 행 추출을 다시 호출했습니다.
- X 게시물 수집이 도중에 끊긴 주기에도 일정 변경 글의 첫 시도 시각과 계산해 둔 대응 결과를 유지합니다. 이전에는 이 기록을 지워 모델을 다시 호출하고 6시간 종단 기준도 처음부터 다시 셌습니다.
- 수집 일정을 번역한 뒤 저장이 실패하면 다음 주기에 저장만 다시 합니다. 이전에는 저장에 성공할 때까지 1분마다 번역 모델을 다시 호출했습니다. 관리자가 다시 뽑기를 새로 누르면 전과 같이 다시 번역합니다.
- 일정표 행 추출 세 번 중 일부가 Vertex에 닿지 못하고 나머지가 500 같은 오류로 끝나면, HTTP 400이 없는 한 `extraction_failed`로 닫지 않고 다음 주기에 다시 추출합니다. 변경 글에 붙은 주간 일정표 사진도 같은 경우에 그 주기를 멈추고 6시간 종단 없이 다시 시도합니다.
- 관리자 화면에서 방 접근 제어를 이미 적용된 값으로 다시 저장하거나 이미 있는 방을 다시 추가해도 DB에 기록합니다. 저장 결과를 확인하지 못했을 때 원하는 값으로 다시 저장하면 DB도 그 상태로 맞춰집니다. 이전에는 메모리 값이 같으면 DB에 쓰지 않고 성공으로 응답해, 재시작한 뒤 다른 설정이 적용될 수 있었습니다. 이제 DB 기록이 실패하면 같은 값을 저장하는 요청도 500으로 응답합니다.
- 기념일이 없는 달의 `prism_daylight` 달력은 제목을 `{월}월 기념일 달력`으로, 표시를 `기념일 없음`으로 씁니다. 이미 캐시된 달력은 그 달의 항목이 바뀌거나 캐시가 만료될 때까지 이전 문구를 유지합니다.
- `BOT_DURABLE_STORE_PATH=/`는 시작할 때 거부합니다.
- `alarm-dispatch-outbox-retention.sh`가 워커와 같은 삭제 SQL을 씁니다. handoff 확인이 남은 발송 묶음은 지우지 않으며, 실행하려면 `scripts`와 함께 `crates/alarm-core/src/ledger/queries`가 있어야 합니다.
- `alarm-dispatch-outbox-requeue.sh`는 발송 묶음 전체를 다시 등록하거나 아무것도 바꾸지 않습니다. 결과를 `requeued_rows=<n>`으로 출력하고 0건이면 종료 코드 1을 반환합니다.
- `hololive-po-broker`는 연결 수신이나 처리에 실패해 종료할 때 기존 종료 줄 앞에 `cause=`로 원인을 남깁니다.
- 일일 로그 정리는 디스크가 가득 차 사본을 다 쓰지 못하면 원본 로그를 비우지 않고 실패합니다. 원본을 비우기 시작한 뒤 복사나 압축이 실패하거나 복사가 강제 종료되면 사본을 남기고 그 위치를 출력합니다. 강제 종료된 실행이 남긴 잠금 디렉터리는 다음 실행을 막지 않습니다. 새 스크립트는 정상 종료해도 이 디렉터리를 남기므로, r1.2.92 이하로 되돌릴 때는 실행 중인 로그 정리가 없는지 확인한 뒤 `.tmp/daily-rollup/lock`(`LOG_ROLLUP_STATE_DIR`을 지정했다면 그 아래의 `lock`, `LOG_ROLLUP_LOCK_DIR`을 지정했다면 그 경로)을 한 번 지우세요. 지우지 않으면 이전 스크립트가 `already running` 오류로 계속 실패합니다.
- 방송 예정 알림의 최근 전송 기록이 손상돼 해석할 수 없으면 방송 시작 알림을 보내고 `upcoming event marker undecodable` 경고를 남깁니다. 이전에는 그 방의 시작 알림을 건너뛰었습니다. 예정 알림을 이미 받은 방은 시작 알림을 한 번 더 받을 수 있습니다. Valkey에서 기록을 읽지 못한 경우에는 이전처럼 건너뛰고 다음 확인 주기에 다시 판정합니다.
- 이벤트 등급 관측을 새로 발행할 때 alarm-worker가 이미 적용했고 발행한 지 30일이 지난 관측을 지역별로 최대 100건씩 지웁니다. 적용하지 않은 관측은 오래돼도 남습니다. DB 변경 `023_epoch4_event_grade_observation_retention`이 필요하므로 승인된 정비 창에서 배포합니다. r1.2.92 이하로 되돌리려면 먼저 별도 승인을 받아 `revert/023_epoch4_event_grade_observation_retention.sql`을 실행해야 합니다. 실행하지 않으면 이전 버전의 migration 도구가 원장의 023 기록을 거부해 배포가 멈춥니다. 이 SQL은 삭제를 멈추고 023 기록을 지우지만, 이미 지운 관측은 복원하지 않습니다.
- 멤버 사진 동기화에서 일부 사진을 저장하지 못하면 저장한 사진은 바로 반영하고, 저장하지 못한 멤버만 5초와 10초 남짓 기다려 두 번까지 다시 시도합니다. 이전에는 다음 주기인 7일 뒤까지 옛 사진이 남았습니다. 세 번 모두 실패하면 `Photo sync failed after all retries` 오류 로그를 남기고 7일 뒤에 다시 실행합니다. 한 멤버라도 계속 실패하면 Holodex 채널 목록을 주기마다 최대 두 번 더 조회합니다.
- alarm-worker가 `HOLODEX_DISTRIBUTED_RATELIMIT_ENABLED`, `HOLODEX_DISTRIBUTED_RATELIMIT_LIMIT`, `HOLODEX_DISTRIBUTED_RATELIMIT_WINDOW_MS`, `HOLODEX_DISTRIBUTED_RATELIMIT_KEY_PREFIX`, `HOLODEX_DISTRIBUTED_RATELIMIT_BUCKET_BASE`를 hololive-api와 같은 규칙으로 읽습니다. 이전에는 이 값을 무시하고 항상 기본 한도를 썼습니다. 값의 형식이 잘못됐거나 `HOLODEX_MAX_CONNS_PER_HOST`에 값이 있으면 alarm-worker가 시작하지 않습니다. 한도를 켠 상태에서 한도나 창이 양수가 아니면 hololive-api와 alarm-worker 모두 시작할 때 거부합니다. 배포 전에 alarm-worker 환경에 이 여섯 이름이 있는지 확인하고, `HOLODEX_MAX_CONNS_PER_HOST`는 지우고 나머지는 hololive-api와 같은 값인지 확인하세요. 이 변수들이 없으면 동작은 이전과 같습니다.
- 쓰기만 하고 읽는 코드가 없던 세 표 `youtube_community_shorts_source_posts`, `source_observation_consumer_offsets`, `youtube_channel_profiles`에 더 이상 기록하지 않습니다. 표와 기존 행은 그대로 남지만 새 값이 들어가지 않으므로, 이 표를 직접 조회하는 대시보드나 수동 쿼리가 있으면 배포 전에 바꿔야 합니다. YouTube 관측 처리 상태는 `source_observation_queue`에서, 채널 사진은 `youtube_channel_photo_heads`에서 확인합니다. `source_observation_consumer_offsets.last_processed_at`이 멈춰 있어도 관측 처리가 멈췄다는 뜻이 아닙니다. 이벤트 등급이 쓰는 `event_grade_consumer_offsets`는 바뀌지 않습니다.
- 쓰지 않는 코드와 중복 구현을 정리했습니다. handoff 판정, 준비 상태 검사, 수집 대상 조회 SQL, 알람 서비스 연결은 각각 한 구현을 함께 씁니다. 정리한 부분의 동작은 같습니다.
- `hololive/hololive-api/scripts/bot.sh`를 삭제했습니다. 이 스크립트는 저장소에 정의가 없는 `holo-valkey` 컨테이너를 요구해 현재 구성에서는 봇을 시작하지 못했습니다. 중앙 API의 상태는 `systemctl status hololive-api`로 확인하고, 이미지는 `scripts/deploy/quadlet-redeploy-service.sh`로 교체하세요.
- `scripts/logs/logs.sh`에서 `dump`, `stream`, `canary`, `canary-cron` 명령을 삭제했습니다. 기본 서비스 이름을 스크립트가 스스로 거부해 제대로 동작하지 않던 명령입니다. `ENABLE_LOG_MIRROR`는 더 이상 읽지 않습니다. `query`, `tail`, `backfill`, `prune`은 그대로이며, `prune`은 삭제한 명령이 `logs/mirror`, `logs/canary`, `logs/runtime/pids`에 남긴 파일도 전과 같은 기준으로 정리합니다.
  - 대신 쓸 명령: 로그를 계속 복사하려면 `hololive-main-log-mirror@<central|osaka|seoul>.timer`를, 한 번 저장하려면 `ENABLE_LOG_AUX_FILES=1 ./scripts/logs/logs.sh backfill <service>`를 사용하세요. canary가 읽던 발송 요약은 `./scripts/logs/logs.sh query hololive-alarm-worker --since 30m --limit 5000 --grep 'Outbox per-room'`으로 확인합니다. 실패율을 기준값과 비교해 종료 코드로 알려 주는 명령은 없습니다.
  - 호스트를 올리기 전 확인: `pgrep -af 'logs\.sh (stream|_stream-worker)'`에 나오는 프로세스가 없고, 각 사용자의 crontab, `/etc/cron.d`, systemd 유닛에 `logs.sh dump`, `logs.sh stream`, `logs.sh canary`, `logs.sh canary-cron`을 실행하는 항목이 없어야 합니다. 프로세스가 남아 있으면 `stream daemon`을 먼저 종료한 뒤 이전 버전의 `logs.sh stream stop`을 실행하고, 예약 항목은 지우세요.
- `ap-host-native-deploy.sh`의 `--prepare-profile`과 `worker-profile-pair.py`의 `prepare-native`를 삭제했습니다. `--apply`로 배포하면 릴리스마다 `worker-profile.json`과 `SHA256SUMS`를 함께 고정하므로 별도 준비가 필요 없습니다. `verify-native`와 Quadlet용 `prepare`, `capture`는 그대로입니다.
  - 호스트를 올리기 전 확인: 오사카 호스트의 `/opt/hololive-bot/collector/current`와 `/opt/hololive-bot/collector/previous`가 가리키는 릴리스에 `worker-profile.json`이 모두 있어야 합니다. 이 파일이 없는 릴리스는 전환과 복구 단계에서 거부합니다. `current`에 없다면 r1.2.92 도구의 `--prepare-profile`을 먼저 실행하세요.
- mekPark 방송자 실험의 공개 제목 수집 스크립트 `fetch-public-titles.mjs`를 삭제했습니다. 옮겨진 모듈 경로를 참조해 실행되지 않던 스크립트입니다. `public-titles.json`은 2026-09-06에 수집한 고정 스냅샷으로 유지하므로 다시 수집하지 말고 저장된 파일로 실험을 재현하세요.
- `iris-shared-healthprobe`를 0.3.5로 올려 컨테이너 점검 리스너가 연결 수락에 실패해도 끝나지 않고 1초 뒤 다시 받습니다. 이전에는 열린 파일 한도에 한 번만 걸려도 리스너가 끝나, 서비스가 정상이어도 이후 컨테이너 점검이 모두 실패했습니다. 표준 오류 메시지는 `container healthcheck listener stopped`에서 `container healthcheck accept failed`로 바뀝니다.
- `iris-shared-kakaoformat`을 0.2.2로, `iris-client-rs`의 고정 커밋을 `4f90005`로 올렸습니다. 마크다운 이스케이프, 답장 종류와 상태 문자열 변환, 응답 JSON의 끝을 찾는 내부 구현만 바뀌었으며 메시지 출력과 동작은 같습니다.

## r1.2.92 - 2026-12-21

- 이미지와 앨범은 발송 대기열에 원본 바이트로 저장합니다. 시작할 때 기존 대기 건을 순서대로 옮기며, 인계 결과를 확인할 때까지 원본을 보관합니다. 이관 뒤에는 이전 바이너리로 DB를 열 수 없습니다.
- 빈 이미지가 포함된 앨범은 저장하지 않습니다. 기존 발송함의 이미지 종류나 개수, 원본이 손상된 경우 발송 시도나 재발송 허가를 쓰기 전에 차단합니다. 발송 중 발견한 손상 건은 원본을 보존해 수동 검토로 보내고 다른 답장은 계속 처리합니다. 폐기하면 남은 원본도 함께 지웁니다.
- 일정 포스터를 수동으로 올릴 때 그림 원본을 그대로 보냅니다. 기존 JSON 업로드는 지원하지 않으므로 Console과 함께 전환하세요.
- 발송함 이관 후 이전 API 이미지로 잘못 되돌리지 않도록 복구 검사와 적용 단계에서 원본 저장 형식 지원 여부를 확인합니다.
- 달력과 일정표가 같은 썸네일을 동시에 불러올 때 한 번만 내려받고 디코딩합니다. 대기 기한은 요청마다 따로 적용합니다. 마지막 대기자가 취소하면 큐에 남은 디코딩을 건너뜁니다. 이후 같은 사진을 미리 불러와도 취소된 요청의 우선순위를 물려받지 않습니다.
- 사진 원본과 완성 이미지의 캐시 크기, 용량과 개수 제한으로 밀려난 항목 수를 함께 갱신합니다. 기존 지표 이름과 라벨은 그대로입니다.

## r1.2.91 - 2026-12-21

- 채팅 명령 라우터가 명령 17개를 포괄 분기 없는 한 `match`에서 각 핸들러로 연결합니다. 그룹별 하위 분배 함수 네 개와 `unreachable!` 분기를 지워 새 명령의 처리 누락을 컴파일러가 검출합니다. 응답과 오류 처리는 같습니다.
- `libc` 0.2.192와 Rust 빌드 단계 이미지 다이제스트 갱신(#1090)을 함께 반영했습니다. 이번 배포는 `hololive-api`만 교체합니다.

## r1.2.90 - 2026-12-20

- `worker-profile-pair.py`의 `hololive-api templates check` 사전 검사 컨테이너에 비공개 쓰기 가능 `/tmp` tmpfs(`--tmpfs /tmp:rw,size=64m,mode=1777,noexec,nosuid,nodev`)를 연결해 실행 중인 `hololive-api`가 WAL 모드로 열어 둔 `templates.db`를 읽기 전용 마운트에서 검사할 때 `Read-only file system`으로 실패하던 문제를 고쳤습니다.
