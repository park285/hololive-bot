# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- **운영 문서 정정:** rollback runbook의 대상에서 collector가 없는 osaka2를 빼고, iris-seoul collector b의 backup 경로 예시를 `po-central-cutover.sh`가 받는 `backups/card-po-b-<TIMESTAMP>`로 고쳤습니다. Fallback delta: none.
- **공유 라이브러리 버전 상향:** `iris-client-rs` 0.3.1(웹훅 서명 검증과 서명 헤더 복사 축소), `iris-shared-logging` 0.2.2(로그 필드 병합 복사 축소), `iris-shared-httputil` 0.2.1(aws-lc-rs 상수 시간 비교)로 올렸습니다. Fallback delta: none.
- **durability 쓰기 SQL 컴파일 재사용과 hex 변환 통일:** `bot/durability.rs`의 쓰기 트랜잭션이 `execute`·`query_row`를 연결의 prepared statement cache로 실행해, inbox claim·settle, reply outbox claim·handoff 같은 SQL을 호출마다 다시 컴파일하지 않습니다. 쓰기 SQL이 60개 남짓이라 기본 캐시 용량 16에서는 캐시가 계속 밀려날 수 있으므로(chat-bot-rs 스키마에서 용량이 모자라면 캐시를 쓰지 않을 때보다 느려지는 것을 쟀고, hololive 스키마로는 재지 않음) 쓰기 연결의 용량을 128로 잡습니다. 바이트마다 `write!`로 포맷하던 hex 변환 사본(alarm-worker `dispatch`·`ledger`, `privacylog`)은 `hololive_shared::youtube::hex`·`push_hex`의 표 조회 구현 하나로 합쳤고, 출력 문자열은 같습니다. 캘린더 캐시 키(`render/calendar/key.rs`)는 항목·멤버 필드마다 SHA-256에 조각을 넣던 방식 대신 같은 바이트를 버퍼에 모아 한 번 해시하며, 키 값은 같습니다. Fallback delta: none.
- **Go 퇴역 잔재 정리:** 메타에서 동기화하는 ast-grep 규칙 `.ast-grep/rules/no-comments.yml`에서 Go 블록(`no-comments-go`)을 지웠습니다. PO 배포 스크립트(`po-central-cutover.sh`, `ap-completion-check.sh`, `lib/po-central-remote.sh`)가 collector manifest의 `.go.goarch` 대체 조회를 버리고 `architecture`만 읽습니다. 운영 collector 네 곳(osaka1·iris-seoul·hololive-seoul·kapu)의 manifest에는 `go` 키가 없습니다. `bot.sh`, `.gitignore`·`.dockerignore`, CI의 `GOCACHE`·`GOTMPDIR`, collector-c Quadlet의 Go 시절 메모리 주석을 정리했습니다. hololive-api runbook의 종료 로그 표를 Rust 로그 문구(`supervised task ended`, `hololive-api stopped with error`, `shutdown deadline exceeded`)로 고쳤습니다. 다음 문서도 현재 Rust 구현에 맞췄습니다: collector runbook, compose README, admin API 계약, YouTube egress lifecycle 결정·계약, three-provider 계약의 파일 경계, PostgreSQL 19 get-or-create 기록. 완료한 Go 시절 설계·계획·분석 문서 53개를 지웠습니다(Git 이력에 남음). 남은 Go 시절 계획·결정·리뷰 문서에는 현재 Rust 위치와 당시 경로 표기를 붙였습니다. Fallback delta: none.

## r1.2.57 - 2026-12-09

- **hololive-api 렌더 뒤 RSS 계단 상승 해소:** 이미지가 `GLIBC_TUNABLES=glibc.malloc.mmap_threshold=131072`로 기동합니다. 131072(128KiB)는 glibc 기본값이고, 값을 명시하면 mmap·trim 기준의 자동 상향이 꺼집니다. 자동 상향이 켜져 있으면 23.7MiB 렌더 캔버스를 한 번 해제한 뒤 mmap 기준이 그 크기로, trim 기준이 그 두 배(약 47MiB)로 올라갑니다. 그 뒤 렌더 버퍼는 arena에서 할당되고 arena마다 최대 약 47MiB의 빈 메모리가 OS로 돌아가지 않아, RSS가 렌더 묶음마다 올라갔습니다(운영 322MiB, 2코어에서 arena 최대 16개). 2코어·glibc 2.41(distroless cc-debian13) 재현에서 달력 42쪽과 orbit 14쪽을 4번 렌더한 뒤 유휴 RSS는 386MiB에서 35MiB로, 최대 RSS는 423MiB에서 174MiB로 줄었습니다. 같은 부하의 호스트 2코어 측정에서 렌더 시간은 늘지 않았습니다. 런북에 이 값의 이유를 적었습니다.
- **prewarm이 잃어버린 공유 렌더 캐시를 메모리에서 되살림:** 달력·일정 카드 prewarm은 메모리 캐시에 있는 앨범을 따뜻하다고 보고 넘어갔습니다. 그래서 Valkey 재시작이나 TTL 만료로 공유 키가 사라져도 프로세스가 살아 있는 동안 다시 채워지지 않았고, 다음 API 재시작에서 모든 쪽을 다시 렌더했습니다(2026-12-08 23:19Z 41쪽). 이제 prewarm은 메모리 적중 때 Valkey 안의 Lua 스크립트로 공유 기록의 앞 32바이트(항목 해시)를 비교해, 같으면 TTL만 갱신합니다. 키가 없거나 쓰기 실패 뒤 남은 옛 기록이면 다시 렌더하지 않고 메모리의 앨범을 현재 세대로 기록합니다. 사진 일부를 받지 못해 메모리에만 둔 달력 앨범은 공유하지 않고, prewarm이 사진을 다시 받으면 새로 그려 공유합니다. 쓰기가 실패하면 복원 로그를 남기지 않습니다. 스크립트가 쓰는 `EVAL`·`GET`·`EXPIRE`는 `hololive-api` Valkey 허용 목록에 이미 있습니다.
- **중앙 Valkey AOF 문서:** compose README와 PROJECT_MAP이 hololive `valkey-cache`의 `aof` 단계(`appendonly yes`, named volume `hololive-bot_valkey-cache-aof`)와 새 호스트 준비 순서를 적습니다. 단계 정본은 메타 저장소 `deploy/valkey-ha/stage.py`입니다.
- Fallback delta: none.
- **Go 흔적이 남은 문구 정리:** `panicguard`가 회복한 백그라운드 패닉의 로그 메시지를 `background goroutine panic recovered`에서 `background task panic recovered`로 바꿨습니다. 이 문구를 조회하는 경보·로그 규칙은 없습니다. 스케줄 포스터 매칭 프롬프트는 날짜가 없는 이동 기록을 Go zero time `0001-01-01` 대신 `unknown day`로 적습니다.
- **Go 흉내 내부 코드 정리(동작 변화 없음):** `db-migrate` 역할 bootstrap SQL 템플릿의 Go `fmt` 식 `%s`·`%d` 자리표시자와 그것만 쓰던 `Template::with_positional`을 지우고, 저장소의 다른 템플릿과 같은 `{{name}}` 자리표시자로 바꿨습니다. alarm-worker 스케줄러가 0 간격을 1분으로 바꾸던 분기와 0 간격 정렬 분기도 지웠습니다. 설정 로드가 이미 0 간격을 거부하므로 도달할 수 없는 코드였습니다. Go 동작을 근거로 적은 `#[expect]` 사유는 실제 근거로 고쳤습니다.
- **원격 스크립트 시험의 skip 금지 복원:** Go 시험 시절 원격 `script-tests` job은 예상 밖 skip을 실패로 처리했습니다. Rust 이전 뒤 skip 조건(quadlet 생성기 없음, POSIX ACL 미지원, root 소유 기준 파일 없음)이 메시지만 남기고 통과하던 것을 고쳐, harness의 `skip()`이 `SCRIPTTEST_FORBID_SKIP`가 설정된 환경에서는 실패하게 했고 `ci.yml`이 이 값을 설정합니다. 로컬 실행은 계속 skip을 허용합니다.
- **스크립트 동작 시험을 Rust로 이전:** 배포·로그·빌드 스크립트 동작 시험(Go 모듈 `scripts/scripttest`)을 Rust 시험 크레이트 `hololive/hololive-scripttest`로 옮겼습니다. 시나리오와 단언은 그대로입니다(Go 시험 169개를 모두 옮김). 새 작업공간 멤버이므로 api·collector·po-sandbox·alarm-worker 이미지 빌드 문맥(`Dockerfile`·`.dockerignore`)에 크레이트 manifest와 `src/`를 넣었습니다. `run-script-tests.sh`는 `cargo test -p hololive-scripttest`를 실행하고 `local-ci.sh`·`script-tests` job은 이 크레이트에 `cargo fmt --check`와 clippy 게이트를 적용합니다. `rust-gate.sh`의 작업공간 시험은 이 크레이트를 제외합니다. 변경 범위 변수는 `LOCAL_CI_GO_SCOPE`에서 `LOCAL_CI_SCRIPTTEST_SCOPE`로 바뀌었습니다.
- **저장소에서 Go 제거:** `.golangci.yml`·`.tool-versions`·`scripts/ci/go-tooling.sh`·`check-gofmt.sh`·`check-go-test-json.py`, Go 전용 ast-grep 규칙 `no-real-sleep-in-go-tests`와 CI의 `actions/setup-go`를 지웠습니다. `hololive-api/scripts/bot.sh`는 사라진 Go 진입점 대신 Rust `hololive-api` 바이너리를 빌드합니다. `verify-epoch4-lineage.sh`는 과거 epoch2·epoch3 `db-migrate`를 빌드하지 않고, 그 러너가 만든 DB 8개를 고정한 `hololive/hololive-dbtest/testdata/epoch4-lineage.sql.gz`(533KB)를 복원해 비교합니다. 운영 원장이 epoch3 계보이므로 그 계보의 검사는 그대로 둡니다.
- Fallback delta: none.
- **collector 배포 도구가 healthcheck CA 전환을 따라감:**
  - osaka native 배포의 host env 고정 검사가 `HEALTHCHECK_CA_CERT_FILE`을 H3 leaf에서 `iris-ca.pem`으로 옮기는 줄을 허용합니다. r1.2.56의 Rust healthcheck는 leaf를 신뢰 앵커로 받지 않는데, 이 검사가 그 전환을 거부해 a를 배포할 수 없었습니다.
  - `po-central-cutover.sh b deploy`는 설치된 collector unit이 staging 후보와 바이트 단위로 다르면 전환 전에 멈춥니다. 이전에는 옛 unit으로 후보를 띄워 healthcheck가 실패하고 결과 불명으로 끝났습니다.
- **암호 primitive를 aws-lc-rs로 통일:** SHA-256·HMAC·난수의 직접 사용을 RustCrypto `sha2`·`hmac`과 `getrandom`에서 `aws-lc-rs`로 옮겼습니다. SHA-256은 `hololive_shared::sha256`으로 모았습니다. SCRAM 저장 검증기의 PBKDF2는 직접 짠 반복 대신 `aws_lc_rs::pbkdf2`를 씁니다. 해시 출력과 SCRAM 검증 결과는 바뀌지 않습니다. `deny.toml`은 `aes`·`cbc`·`sha1`을 더 금지합니다. SCRAM 비교는 `subtle` 대신 `aws_lc_rs::constant_time::verify_slices_are_equal`을 써서 직접 의존 `subtle`을 지웠습니다. 쓰지 않는 `redis` `script` 기능을 꺼 `sha1_smol`도 그래프에서 빠졌습니다. 전이 의존인 `sha2`·`hmac`·`md-5`(`postgres-protocol`)와 `subtle`(`rustls`, `iris-shared-httputil` 0.2.0)은 그래프에 남습니다. Fallback delta: holodex 재시도 지터는 난수를 얻지 못하면 지터 0으로 진행하던 분기를 지웠습니다. aws-lc는 엔트로피를 얻지 못하면 프로세스를 중단하므로 그 분기는 실행될 수 없었습니다.
- **Valkey 시험을 운영 ACL 그대로 실행:** CI의 임시 Valkey가 운영과 같은 `hololive-api`·`hololive-worker` 사용자를 같은 명령·key 접두어·채널 권한으로 만들고, api·alarm-worker 시험은 각 서비스의 사용자로 접속합니다(`testvalkey::service`). 이전에는 두 서비스의 명령을 합친 사용자 하나가 모든 key에 접근해서, 한 서비스에만 허용된 명령이나 접두어 밖의 key를 쓰는 코드도 시험을 통과했습니다. alarm-worker의 Valkey 어댑터(`ValkeyKv`)의 모든 호출을 worker 사용자로 실행하는 시험을 추가했습니다. r1.2.56 전환 창에서 알림 스케줄러를 멈춘 `NoPerm` 같은 결함을 배포 전에 잡기 위해서입니다. shared의 기본 연산 시험은 기존 공용 시험 사용자를 그대로 씁니다. 허용 목록의 정본은 메타 저장소 `deploy/valkey-ha/stage.py`입니다.
- **eventgrade cutoff claim 해석 실패 시험:** 한 번에 받은 cutoff claim 중 한 행을 해석하지 못해도 나머지 claim을 수집하고, 해석하지 못한 claim의 lease는 만료까지 남는다는 것을 DB 시험으로 고정했습니다.
- **중앙·iris-seoul 이미지 적재의 쓰기 대역폭 제한:** `po-central-remote.sh`와 release 런북의 `podman load`를 `systemd-run --scope -p 'IOWriteBandwidthMax=/var/lib/containers 20M'`로 실행합니다. 두 호스트는 block scheduler가 `none`이라 `ionice`가 듣지 않습니다. 2026-12-08 중앙 호스트에서 묶지 않은 load가 디스크를 포화시켜 ChatBotRs webhook의 nonce 확인이 시간 초과로 실패했고, Iris가 그 webhook 3건을 DEAD로 넘겼습니다.
- **배포 산출물 보존 단계:** release·collector 런북과 kapu README에 수용 뒤 정리 단계를 넣었습니다. 기준은 현재와 직전 하나입니다. 대상은 중앙 api·worker의 `hololive-worker-profile:pair-*` tag와 `current.bak-*`, b·c의 `rollback-<change>` 이미지 쌍·pair tag·`po-staging-*`, d의 `runtime-before-*` tag입니다. 배포 도구가 이 산출물을 지우지 않아 iris-seoul `/`의 여유가 20% 아래로 내려갔습니다.
- **kapu d 전환 절차:** 후보 unit이 바뀐 릴리스는 `quiesce` 전에 두 `.container`를 설치하고 `daemon-reload`하는 단계를 README에 넣었습니다. r1.2.56에서 이 단계가 빠져 `quiesce`가 변경 없이 거부됐습니다.
- **hololive-api 런북:** Valkey ACL 허용 목록의 위치를 퇴역한 `tools/ops/prepare-valkey-ha.py`에서 `deploy/valkey-ha/stage.py`로 고쳤습니다. Iris Console 보드의 Go 패널이 비어 있다는 문구는 iris-console #163에서 그 패널을 지운 사실로 바꿨습니다.
- Fallback delta: none.
- **yanked `serde` 교체:** crates.io에서 yanked된 `serde`·`serde_core`·`serde_derive` 1.0.229를 Cargo.lock에서 1.0.230으로 올렸습니다. pre-push 의존성 검사(`cargo audit -D warnings`)가 yanked 경고로 실패했습니다. Cargo.toml의 요구 버전은 그대로입니다.
- **ACL 시험의 시간 가정 제거:** `acl::tests`의 두 시험이 200ms sleep 뒤 다른 세션이 이미 잠금을 기다린다고 가정했습니다. 부하가 큰 tag push 게이트에서 load가 그 시간 안에 INSERT에 닿지 못해 `an_interrupted_first_load_stores_nothing_and_the_next_load_initializes`가 실패했습니다. 이제 `pg_stat_activity`에서 blocker 세션 뒤의 잠금 대기를 확인한 뒤 진행합니다(최대 30초).
- **릴리스:** 루트 VERSION 1.2.57, hololive-api 1.2.49입니다. hololive-alarm-worker는 1.0.20 그대로입니다. migration이 없습니다. 중앙 `hololive-api`만 이 릴리스로 교체하고, alarm-worker와 collector a~d는 r1.2.56 image로 둡니다. 배포 트리는 파일 추가·삭제가 있어 `--source-only` 대신 `sync-opt-current.sh --preserve-runtime`으로 갱신합니다. Fallback delta: none.

## r1.2.56 - 2026-12-08

- **Rust `hololive-api`·`hololive-alarm-worker` 빅뱅 컷오버:**
  - 기동 설정 검사를 강화했습니다. 다음 값은 이제 기동이나 `--check-config`에서 거부됩니다.
    - `source_observation` transaction timeout의 두 배에 5초를 더한 값이 plane 종료 예산 25초를 넘는 설정
    - `automatic_replay_horizon_ms`가 144시간을 넘는 설정
    - `ALARM_DISPATCH_MAX_DELIVERIES_PER_BATCH`가 1~1000 밖인 설정
    - 소유자가 root나 실행 uid가 아닌 `IRIS_BASE_URL_FILE`
    - `token_uri`가 `https://oauth2.googleapis.com/token`·`https://accounts.google.com/o/oauth2/token`이 아닌 ADC 파일
    - `--check-config`는 알람 URL·CA·server name도 기동과 같은 기준으로 검사합니다.
  - 운영자 재발송 허가를 받은 답장은 자동 재발송 한도와 별개로, 생성 뒤 144시간까지 보낼 수 있습니다.
  - 봇 명령의 멤버 해석을 바꿨습니다.
    - `!일정`은 마지막 단어가 일수(`3`·`3일`)일 때만 일수로 읽고 나머지 전체를 멤버 이름으로 씁니다.
    - 소속 표기(`(hololive)`·`(indie)`)는 대소문자를 가리지 않습니다.
    - 홀로라이브 밖에서 겹치는 별칭은 멤버 목록으로 되묻고, 후보는 최대 10명까지 보여 줍니다.
  - 관리 API의 X 세션 revision 오류 응답을 503에서 400으로 바꿨고, 별칭 변경도 로스터 갱신을 알립니다.
  - `hololive-youtube-po` broker가 종료 중 두 번째 시그널을 받아도 직접 bind한 socket 파일을 지운 뒤 종료합니다.
  - 주간 일정 포스터 대상 상한을 20개에서 60개로 올려 DEV_IS·아소비대를 포함한 JP 멤버 전체를 담을 수 있게 했습니다.
  - `quadlet-rollback-service.sh`는 이전 image에 `io.hololive-bot.notification-template="minijinja-v1"` 라벨이 없으면 롤백을 거부합니다. migration 018 이후 Go image는 알림 템플릿을 해석하지 못하므로 Rust 전환 뒤 Go로의 롤백은 막히고 fix-forward만 남습니다.
  - collector가 알 수 없는 실행 인자를 받으면 exit 2와 함께 stderr에 사용법 한 줄을 남깁니다(Go 구현은 아무것도 출력하지 않았습니다).
  - broker가 socket을 만들 때 프로세스 umask를 바꾸지 않습니다. 같은 디렉터리의 `.bind-<pid>/s`에 0660으로 만든 뒤 대상 경로에 연결하므로, 디렉터리 경로 길이에 9바이트와 pid 자릿수를 더한 값이 107바이트를 넘으면 bind하지 못합니다(`worker.sock`이면 대상 경로가 커널 한도보다 최대 4바이트 짧아야 합니다).
  - 원격 CI에 서비스별 릴리스 산출물 job(`artifacts`)과 X Spaces 헬퍼 시험, 아키텍처·PostgreSQL 용량 게이트를 더했고, collector 변경은 `hololive-api` 시험도 실행합니다.
  - 기념일 캐시는 Go 직렬화 호환을 걷어 내고 키를 `bot:calendar:entries:v2:*`로 올렸습니다. 컷오버 뒤 `v1` 키는 읽지 않고 TTL로 사라집니다.
  - collector 이미지에 H3 health check 기본값(`HEALTHCHECK_CA_CERT_FILE`·`HEALTHCHECK_SERVER_NAME`)을 넣었고, `.env.example`의 `HOLOLIVE_INTERNAL_H3_CA_CERT_FILE`을 CA 번들 경로로 고쳤습니다.
  - 세 서비스 산출물을 `scripts/build/build-rust-artifact.sh`·`check-rust-artifact.sh`와 서비스별 래퍼로 만들고 검사하며, `hololive-alarm-worker` Dockerfile을 Rust 산출물 이미지로 바꿨습니다. quadlet은 H3 신뢰를 CA 번들(`iris-ca.pem`)로 받습니다.
  - 알람 워커: 사전 알림 시각이 채널 점검 사이에 끼면 늦거나 빠지던 문제, 묶음 요청의 멤버 하나가 만료되면 나머지가 같이 묶여 못 나가던 문제, fan-out 뒤 일시 중지된 방으로 YouTube 알림을 보내던 문제, 기념일 실행 실패 뒤 다음 날까지 재시도하지 않던 문제(같은 KST 날짜 안 5분 재시도), 평년 2월 29일 생일·데뷔일 누락(2월 28일 축하), 조회 간격보다 오래된 X 스페이스 시작을 버리던 문제, 취소된 전송의 Valkey 선점 미해제를 고쳤습니다. 공식 일정에서 행을 버리면 `PARTIAL`로 발행하고, 번역·Vertex 실패는 재시도합니다.
  - 어드민 API: 없는 멤버 변경은 500 대신 404 `{"error":"member not found"}`, 생성 시 별칭도 추가 때와 같이 정규화, 클라이언트가 연결을 끊어도 시작된 변경은 커밋 뒤 캐시 무효화·워커 반영까지 마칩니다. ACL 첫 적재는 한 트랜잭션입니다. 리다이렉트는 상태와 `Location`만 보내고 HTML 본문을 보내지 않으며, JSON 응답은 `<`·`>`·`&`를 이스케이프하지 않습니다.
  - 일정 포스터 수집이 FxTwitter 게시물 목록 요청 결과를 대상 멤버별로 `hololive_schedule_poster_x_pages_total{channel_id,result="succeeded"|"failed"}`에 셉니다. 수집 실패는 변경 감지 주기를 `completed`로 남겨 기존 정체 지표로는 보이지 않았습니다.
  - 헬스 응답의 `goroutines` 키를 `tasks`(tokio 태스크 수)로 바꿨고, 일정 카드 Valkey 캐시 키를 `bot:schedule:card:v7`로 올렸습니다(Go 캐시와 공유하지 않음). alarm-worker의 알람 목록 응답(`/internal/alarm/room/:id/view`) 필드는 Go의 `ChannelID`·`AlarmTypes` 대신 `channel_id`·`host_id`·`member_name`·`alarm_types`이므로 hololive-api와 alarm-worker를 함께 배포합니다. Go 템플릿 변환기를 지웠고, `po-broker` 기동 실패 줄에 원인(`cause=`)을, `bot-durable-admin` 신호 종료에 안내 문구를 남깁니다. Go에만 있던 관리 API OpenAPI 생산자 시험(방·일정 포스터 operation의 요청·응답 schema 검사)을 Rust로 옮겼습니다.
  - Go 제품 코드와 Go 빌드 자산(`go.work`, 서비스 Go 모듈, `.go-version`, `security-go.yml`)을 지웠습니다. Go `hololive-dbtest`의 스키마·권한·잠금 시험은 Rust `hololive-dbtest`로 옮겼고, Go는 스크립트 시험(`scripts/scripttest`)에만 남습니다. `local-ci.sh`와 pre-push 전체 모드는 `rust-gate.sh`를 실행하고, 외부 프로세스 실행은 루트 `clippy.toml`의 `disallowed-types`로 collector·po-broker·alarm-worker crate에만 허용합니다. `sync-opt-current.sh`는 Rust migration runner 경로를 보호합니다.
  - alarm-worker의 발송 정산(`begin_request`·`mark_sent`·실패 정산·격리·해제, YouTube `begin_sending`·`complete_sent`·실패 정산·요청 세대 전진)이 PostgreSQL 예약 연결을 씁니다. 일반 연결이 모두 점유돼도 정산이 `AcquireTimeout`으로 막히지 않습니다. 원장이 SQLite라 PostgreSQL 정산이 없는 bot pool의 예약 연결은 0으로 바꿔 일반 용량으로 돌렸습니다.
  - 알람 디스패치 깨움은 프로세스 안의 신호이고, 구독자 조회는 PostgreSQL만 읽습니다. 컷오버 뒤 Go 시절 Valkey 키(`alarm:dispatch:wakeup*`, `alarm:channel_registry`, `alarm:channel_subscribers*`, `alarm:subscriber_cache_empty`, `coord:member-cache:v2:epoch`)는 읽거나 쓰는 코드가 없습니다.
  - 문서의 Go 경로·명령·계약 서술을 Rust 코드 기준으로 고쳤고(알람 오류 코드는 400 `invalid_request`·503 `alarm_store_unavailable`), Rust에 없는 member cache 런북을 지웠습니다.
  - migration `018`·`019`를 `manifest.txt`에 등록했습니다. 컷오버 때 `hololive-db-migrate`가 둘을 적용하며, `018`은 운영 템플릿 본문이 출시된 Go 본문과 하나라도 다르면 전체를 롤백합니다. Fallback delta: none.

- **Rust 캐시·singleflight·세대 펜스를 공용 `iris-shared-cache` `0.1.0`으로 통합 및 최적화:** `hololive-render`(`draw/text.rs`), `hololive-shared`(`kakaoroom.rs`, `template/store.rs`), `hololive-api`(`bot/render/{cache,calendar,calendar/flight,generation,schedule,schedule/flight,variant}.rs`, `bot/thumbnails.rs`, `bot/thumbnails/cache.rs`)의 수동 LRU·O(n) 축출·단일 쓰기 락 캐시·singleflight·세대 커밋 펜스를 `SieveCache`·`ConcurrentSieveCache`·`SingleFlight`·`Generations`로 통합했습니다. migration이 없습니다. Fallback delta: none.
- **크레이트 의존성(`iris-shared-h3`·`iris-shared-healthprobe`·`iris-client-rs` `0.3.0`, `iris-shared-logging` `0.2.1`) 동기화 및 적대적 리뷰 결함 수정:**
  - `hololive-alarm-worker` 원장의 `quarantine_stale_sending.sql` 단위/전원 잠금·stale 재검사, `claim_due.sql` 혼합 상태 단위 차단, `handoff_claim_due.sql` 0건 `'sent'` 단위 종결(`chk_alarm_send_unit_handoff_shape` 보존), `mark_sent.sql`/`repository_terminal_*.sql` all-or-nothing 검증, `release_leased`·`prepare_request`·`begin_request`의 `unique_ids` 중복 차단을 적용했습니다.
  - `hololive-api` YouTube retention의 `RetentionBudget`·`Error::Stopping { partial }`·`Tick::windows` 협조적 취소, `acquire_slot` 취소 시 `slot_wait` 메트릭 무조건 기록, `Fault::Stopping` 시 기존 `retention_failed` 보존을 반영하고, `hololive-collector` `RunOutcome::CallbackCompleted => None`을 정리했습니다.
  - `019_epoch4_handoff_settlement_proof.sql` UP/REVERT/CONTRACT PG19 검증 테스트를 추가했습니다. `018`·`019`의 `manifest.txt` 등록은 위 컷오버 준비 항목에 있습니다.
  - 형식 검증(`AlarmDispatchClaim`, `SendUnitClaimAtomicity`, `HandoffSettleInjectivity`, `CollectionJobLease`) 봉인·대조와 `ledger::tests::properties` 다중 멤버 프로퍼티 검증을 보강했습니다. Fallback delta: none.
- **Rust `shared-rs`·`iris-client-rs` 의존을 `crates.io` `0.2.0`으로 전환하고 `gotext`를 제거함:** `Cargo.toml`의 `shared-rs` 9종(`iris-shared-*`)과 `iris-client-rs`를 Git rev 고정 대신 `crates.io` `0.2.0`으로 전환하고 `deny.toml`의 `allow-git` 예외를 제거했습니다. 삭제된 `gotext` 대신 `hololive-process::duration`과 `ryu` 기반 실수 직렬화를 쓰며, `shared-rs` `0.2.0` 네이티브 API(`envutil`, `logging`, `jsonv`, `httputil`, `healthprobe`, `kakaoformat`, `sqlitedb`, `workercontract`, `iris-h3`)와 `iris-client-rs` `0.2.0`에 맞춰 호출부를 정리했습니다. migration이 없습니다. Fallback delta: none.

- **Valkey Lua 스크립트를 `EVAL`로 실행함:** Rust의 Holodex 분산 rate limit·공유 cooldown, 관리자 API IP rate limit, 봇 명령 기록 admission이 redis `Script`(`EVALSHA` 실패 시 `SCRIPT LOAD`)를 써서, `script|load`를 허용하지 않는 운영 Valkey ACL(`+eval +evalsha`)에서 `NoPerm`으로 실패했습니다. 관리자 API는 503을 돌려주고 alarm-worker의 Holodex live 조회가 실패했습니다. 세 스크립트를 `EVAL`로 직접 실행해 ACL을 넓히지 않습니다. migration이 없습니다. Fallback delta: none.
- **Valkey 명령을 운영 ACL 범위로 맞춤:** alarm-worker의 여러 키 읽기(`MGET`)와 알림 기록 hash 갱신(`MULTI`·`PEXPIRE`)이 운영 `hololive-worker` ACL에 없는 명령이어서, 컷오버 뒤 알림 스케줄러 루프가 매분 `NoPerm`으로 실패했습니다. hololive-api의 Holodex 캐시 읽기도 같은 `MGET` 경로를 썼습니다. 여러 키 읽기는 `GET` pipeline으로 바꾸고, hash 갱신은 `HSET`과 `EXPIRE`를 한 `EVAL`로 묶어 원자성을 유지합니다. hash TTL은 초 단위로 올림합니다. 시험용 Valkey 사용자는 운영 `hololive-api`·`hololive-worker` ACL 명령 집합에 시험 확인용 `llen`·`pttl`·`ttl`만 더해 같은 종류의 실패를 잡습니다. migration이 없습니다. Fallback delta: none.
- **의존성 일괄 갱신:** Cargo `hyper` 1.13.1·`rcgen` 0.14.12와 lock 전이 의존성(`block-buffer` 0.12.2, `simd_cesu8` 1.2.1)으로 올렸습니다. xspaces·youtubejs·po-sandbox 빌드·런타임의 Node 기반 image를 `node:26.14.0-alpine3.25`(alpine 3.24→3.25)로 바꿨습니다. distroless `cc-debian13`, 시험·upstream `postgres:19.0-alpine`·`valkey:9.2.1-alpine3.24` digest는 같은 태그의 최신 빌드로 다시 고정했습니다. npm lockfile(xspaces·po-sandbox·youtubejs)과 `scripts/experiments/mekpark-host/uv.lock`의 전이 의존성도 허용 범위 안 최신으로 올렸습니다. Rust 1.100.1, Go 1.27.4, Node 26.14.0, npm 직접 의존성, GitHub Actions, `cargo-auditable` 0.7.8은 이미 최신이었습니다. 운영 PostgreSQL·Valkey·nginx는 이 릴리스에서 다시 배포하지 않습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.56, hololive-api 1.2.48, hololive-alarm-worker 1.0.20. migration `018`·`019`를 적용합니다. 중앙 hololive-api·hololive-alarm-worker를 대기 migration 적용 창(`--quiesce`, collector a~d 정지, `--resume`)으로 Go에서 Rust로 바꾸고, 이어서 collector와 issuer(`po-broker`)를 중앙 c, seoul b, osaka a, kapu d 순으로 이 릴리스로 교체합니다. `018` 적용 뒤에는 Go image로 되돌리지 않고 fix-forward합니다.

## r1.2.55 - 2026-12-06

- 주간 일정 포스터 두 장이 앞 주의 마지막 날과 뒤 주의 첫날만 공유하면 각각 자동 확정할 수 있도록 수정했습니다.
- **CI 증분 `push` 취소 방지·경로 필터 보완 및 `kakaoroom`·`gemini`·`valkey` 사후 리뷰 결함 수정:** `ci.yml`(`pull_request` 한정 취소)과 `security.yml`(`cancel-in-progress: false`)에서 연속 `main` push 시 증분 diff로 이전 실행이 취소돼 보안·CI 검증이 누락되지 않게 했고, `ci.yml`의 `hololive-api/scripts/migrations/*` 분기를 전체 Go·Rust·`script_tests`로 넓혔습니다. `security-go.yml`에 `scripts/ci/nilaway-models/**` 경로를 추가하고 `local-ci-packages.sh`에서 `rust-toolchain.toml`이 `collectorartifact` 테스트에 도달하도록 고쳤습니다. `kakaoroom::Catalog`는 배치 리로드 중 `MAX_CACHE_ENTRIES` 초과 시 조회 대상 방이 유실되지 않도록 `remember_batch`를 도입했고, `gemini::key`·`gemini::adc`는 `O_NONBLOCK` 오픈·`dev`/`ino` 일치 검증·사전 용량 할당 및 `Drop` 기반 `zeroize`를 적용했으며, `valkey` 취소 테스트의 비동기 소켓 레이스 제거와 `celebration`·`kakaoroom`·`adc` 경계 테스트를 추가했습니다. migration이 없습니다. Fallback delta: none.
