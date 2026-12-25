# Runbook: 릴리즈

## 역할

Runtime, document, and contract changes의 release checklist입니다.

## 버전 관리

저장소 전체 app 릴리즈 버전의 단일 기준은 루트 `VERSION`입니다. 안정 SemVer
`MAJOR.MINOR.PATCH` 형식으로 관리하고 Git tag에는 `r` 접두사를 붙입니다(`r<version>`).
`hololive/hololive-api/VERSION`과 `hololive/hololive-alarm-worker/VERSION`은 각 container
artifact 버전이며 독립 build가 필요하면 서로 달라질 수 있습니다. 저장소 tag는 root
`VERSION`이 가리키는 전체 source snapshot에만 붙입니다.

collector·PO image도 `hololive/hololive-api/VERSION`을 쓰므로 API를 재빌드하지 않는 collector·PO
릴리스에서도 이 파일이 올라갈 수 있습니다. 이때 hololive-api image는 이전 build로 남지만, 중앙의
`hololive-api.service`가 (재)시작될 때마다(재부팅 포함) Quadlet prestart가 배포 트리의 이 파일 값을
`APP_VERSION`으로 넘깁니다. API가 보고하는 `APP_VERSION`은 repo 릴리스와 같아지지만 image의 revision·version
label은 이전 build를 가리킵니다. API source가 바뀌지 않은 릴리스에서만 생기는 식별자 차이이며, API 산출물 판정은
image label로 합니다.

스택 전체 결정으로 버전 번호를 1.0.0부터 다시 시작했습니다. `r1.0.0`에서 루트 `VERSION`과 두 runtime `VERSION`을
모두 1.0.0으로 맞췄습니다. 기존 `v<version>`
tag와 `## v<version>` 절은 이전 번호 체계의 기록으로 남기고, 새 tag를 `v` 접두사로 만들지 않습니다. 두 체계의 번호는
겹치므로 버전 숫자만으로 신구를 비교하지 않습니다. 배포 복구 도구는 원래 릴리스 tag로 `r<version>`과 이전 `v<version>`을 모두
받고 tag 이름을 기록된 binding과 bundle의 tag ref로 검증하며, `scripts/publish-release.sh`는 새 Release를 `r<version>` tag로만 만들고, 기존 Release 수정과 비교 기준에는 이전 `v<version>`도 받습니다.

릴리즈할 때는 다음 순서를 지킵니다.

1. 루트 `VERSION`을 변경하고 각 runtime artifact를 함께 릴리즈한다면 해당 runtime의
   `VERSION`도 변경합니다.
2. `CHANGELOG.md`의 `미출시` 항목을 `## r<version> - YYYY-MM-DD` 구간으로 옮기고, 이 버전과 tag가
   붙은 최근 두 버전까지 남기고 그보다 오래된 구간은 지웁니다. 그 사이에 tag 없이 준비만 된 구간은 세지 않고 남깁니다.
3. 통합할 commit의 전체 pre-push 게이트를 통과시킵니다.
   그 commit을 먼저 **승인된 브랜치 push**로 검증한다면 `FULL_PRE_PUSH=true`를 그 push에 설정합니다.
   훅이 세 `VERSION` 형식 검사까지 실행하므로 직전에 같은 게이트를 수동 실행하지 않습니다.
   게시 없이 검증할 때는 `FULL_PRE_PUSH=true bash scripts/ci/pre-push-gate.sh`를 사용합니다.
   별도 tag push의 훅은 생략하지 않습니다.
4. 검증된 릴리즈 commit을 `main`에 반영하고 반영된 `main` commit의 SHA를 기록합니다. squash 병합은 SHA가
   달라지므로 그 commit의 tree가 검증한 tree와 같은지 확인하고, 다르면 그 commit에서 2단계부터 다시 진행합니다.
5. 4단계에서 기록한 `main` commit에 annotated tag `r<version>`을 만들어 별도 승인된 publish 절차로 push합니다.

버전과 tag는 실제로 배포하거나 게시할 artifact를 만들 때만 올리며 PR을 병합할 때마다 올리지 않습니다.
병합한 변경은 `미출시`에 누적하고, 배포할 때 직전 릴리즈 이후의 변경 전체를 한 버전으로 묶습니다.
같은 배포에서 버전을 연달아 만들지 않으며, tag 전 검증에서 찾은 결함은 같은 버전 안에서 고칩니다.
배포 artifact가 달라지지 않는 변경(문서, 시험, CI, 개발 도구)은 버전을 올리지 않습니다.

릴리즈마다 변경의 성격과 관계없이 `PATCH`만 1 올립니다(예: `r1.2.0` → `r1.2.1`). `MINOR`와 `MAJOR`는
사용자가 명시적으로 요청할 때만 올리고, 이때 아래 자릿수는 0으로 되돌립니다. 지운 `CHANGELOG.md` 구간은 Git 이력과 tag에 남으며 추정 버전을 소급하지 않습니다.

## 중앙 service 재배포

빌드 호스트와 중앙 런타임 호스트는 서로 다른 머신입니다. 중앙 런타임 호스트에서는
어떤 빌드도 돌리지 않습니다 — 이미지는 빌드 호스트에서 만들어 전송하고, 런타임
호스트는 이미 적재된 이미지로 재기동만 합니다.

모든 build·deploy·restart는 `hololive-bot-ops`로 라우팅하고 각각 필요한 승인을
확인합니다. 검증된 clean revision의 전체 image build-only 진입점은
`./build-all.sh --no-bump --build-only`(`podman build`)입니다. 중앙 service의 실제 배포는 아래의
build host 생성·검증, image와 deploy tree 전송, runtime host Quadlet 기동 세 단계를 분리해 수행합니다.
중앙 unit 정의와 설치는 `deploy/quadlet/README.md`가 소유합니다.

### 1. 빌드 호스트: 이미지 생성과 검증

검토된 revision에서 clean worktree로 빌드하고, 세 항목이 모두 맞는지 확인합니다. x86_64 build host의
arm64 빌드는 등록된 qemu-aarch64 binfmt가 있어야 하며 없으면 `build-all.sh`가 빌드 전에 멈춥니다.
arm64 image는 `-C target-cpu=neoverse-n1`로 빌드합니다. 중앙 호스트와 같은 pair를 쓰는 서울 AP 호스트의 collector `b`가 모두 OCI A1(Ampere Altra, Neoverse-N1)이기 때문입니다.
Neoverse-N1 명령어(Armv8.2)를 지원하지 않는 arm64 호스트에 올릴 image는 `--build-arg TARGET_CPU=generic`으로 다시 빌드합니다.

```bash
HOLOLIVE_BUILD_PLATFORM=linux/arm64 ./build-all.sh --no-bump --build-only

podman image inspect localhost/<image>:prod \
  --format '{{.Architecture}} {{index .Config.Labels "org.opencontainers.image.version"}} {{index .Config.Labels "org.opencontainers.image.revision"}}'
```

`arch=arm64`가 아니거나 revision이 `unknown`·short SHA이면 중단합니다. PostgreSQL·Valkey·nginx는 빌드하지 않고
고정 digest의 공식 image를 공식 이름으로 태그하므로 revision label 없이 architecture만 확인합니다.

### 2. 전송

image는 build host에서 `:candidate` 이름으로 저장해 중앙에 적재합니다. 중앙의 `:prod` tag는 옮기지 않습니다.
API·worker의 실행 image는 worker-profile drop-in이, infra image는 host `compose.env`의 identity가 정합니다
([image identity 소유](../../../deploy/quadlet/README.md#이미지)). collector c와 PO issuer는 kapu의
`scripts/deploy/po-central-cutover.sh c`가 build·전송·교체를 함께 소유합니다. iris-seoul collector b는 같은
release의 c 배포 뒤 `po-central-cutover.sh b`로 배포합니다([iris-seoul README](../../../deploy/podman/iris-seoul/README.md#배포)).

```bash
podman tag localhost/<image>:prod localhost/<image>:candidate
podman image inspect localhost/<image>:candidate --format 'sha256:{{.Id}}'    # build host identity를 기록
podman save --format docker-archive localhost/<image>:candidate | gzip -1 \
  | ssh <central-host> "gunzip | sudo -n systemd-run --scope --quiet -p 'IOWriteBandwidthMax=/var/lib/containers 20M' podman load"
ssh <central-host> "sudo -n podman image inspect localhost/<image>:candidate --format 'sha256:{{.Id}}'"
```

중앙 호스트의 `podman load`는 `systemd-run --scope`로 쓰기 대역폭을 20MB/s로 묶습니다.
2 vCPU 중앙 호스트는 block scheduler가 `none`이라 `ionice`가 듣지 않습니다.
묶지 않은 load가 디스크를 포화시켜 같은 호스트의 다른 서비스 요청이 시간 초과로 실패한 적이 있습니다(2026-12-08 13:01Z, ChatBotRs webhook nonce 확인).

`build-all.sh`는 `--format docker`로 빌드합니다. `oci-archive`로 옮기면 config가 OCI 형식으로 바뀌어
수신측 `.Id`가 build host와 달라지므로 `docker-archive`를 씁니다(2026-11-04 리허설 VM 실측). 두 identity가 다르면
배포하지 않습니다.

rollback 기준은 다음과 같습니다. API·worker는 배포 helper가 실행 중이던 image·profile pair를 release 디렉터리와
`hololive-worker-profile:pair-*` tag로 보존합니다. infra image는 바꾸기 전 `compose.env` 값(이전 identity)과 그 image이며,
수용 전에는 이전 image를 지우지 않습니다. 직전 배포 트리(`/opt/hololive-bot/compose/current.bak-*`)도 함께 보존합니다.
helper는 지난 배포의 pair tag와 배포 트리를 스스로 지우지 않습니다. 수용 뒤 메타 저장소 `docs/ops/release-artifact-retention.md`의 기준(현재와 직전 하나)으로
서비스마다 `artifacts/worker-profile/active/<service>.pair`가 가리키는 release의 `previous` pair tag만 남깁니다.
tag 이름은 `hololive-worker-profile:pair-` 뒤에 그 `previous` 디렉터리 절대 경로의 SHA-256 앞 24자를 붙인 것입니다.
더 오래된 pair tag와 가장 최근 것을 뺀 `current.bak-*`의 정확한 목록을 승인받은 뒤 `podman rmi`(`-f` 없이)와 `rm -r --one-file-system`으로 지웁니다.
지운 tag의 release로는 rollback할 수 없으며, 그때는 같은 revision을 다시 빌드합니다.

### 3. 런타임 호스트: Quadlet 기동

배포할 commit의 clean checkout에서 `sudo ./scripts/deploy/sync-opt-current.sh`로 `/opt/hololive-bot/compose/current`와
unit을 갱신합니다. 이 도구는 배포 트리에 그 commit을 `.source-revision`으로 남기고, host `compose.env`의 PostgreSQL
연결 예산을 확인하지 못하면 아무것도 설치하지 않습니다. unit은 빌드하지 않으며(`Pull=never`), prestart가 bind 주소·비밀
파일·방화벽을 확인합니다.
기존 runtime data/config/권한 변경을 승인하지 않은 갱신은 `--preserve-runtime`을 명시합니다.
새 고유 exec-tree backup만 만들며 과거 backup을 덮거나 자동 정리하지 않습니다.
이미 `--schema-only` migrator를 수용했고 host 정의가 바뀌지 않는 앱 갱신에는 `--source-only <현재 설치된 40자리 SHA>`를 사용합니다.
빌드 호스트에서 검증한 annotated tag의 commit과 중앙의 고유 root 소유 staging checkout이 일치하는지 확인한 뒤 **그 checkout의** `scripts/deploy/sync-opt-current.sh`를 실행합니다.
설치된 구 helper를 수정하거나 새 helper만 따로 복사해서 실행하지 않습니다.
`--application-only`는 관리자 bootstrap migrator(`--configure-login-roles`)가 설치된 창에서 카드 migrator로 전환할 때만 씁니다.

`--source-only`는 writer lock 아래 설치 stamp·구 소스 전체와 후보 계보·깨끗한 checkout을 대조합니다.
아카이브를 풀기 전에 Git 객체의 경로·모드와 예약된 stamp 경로를 검사하며 기존 일반 파일의 내용 변경만 허용합니다.
Rust 의존성을 갱신할 때는 저장소 루트의 `Cargo.toml`과 `Cargo.lock`도 이 조건으로 교체합니다.
두 경로의 추가·삭제·모드 변경은 거부하며, `Cargo.lock.bak`과 같은 이름은 허용하지 않습니다.
설치 coordinator와 실행 의존성은 루트까지 경로 전체가 root 소유이고 그룹·기타 쓰기, 추가 POSIX ACL, 심볼릭 링크나 일반 파일의 하드 링크가 없어야 합니다.
이 모드는 호스트 권한을 조정하거나 Quadlet·방화벽·runtime 경로를 재설치하거나 daemon-reload하지 않습니다.

구 `current.bak-*`를 검증·보존하고 stamp를 먼저 `incomplete`로 내구성 있게 바꿉니다.
검토된 파일(이번에는 helper 자신과 CHANGELOG 포함)을 교체한 뒤 전체 후보와 대조하고 온전한 SHA를 마지막에 게시합니다.
중간 실패 시 혼합 트리에 구 이미지나 새 이미지를 활성화할 수 없습니다.
자동 재실행·복원하지 말고 실제 파일·backup·기존 pair를 대조합니다.
이후 각 앱 교체는 아래 설치된 coordinator가 수행합니다.

API·worker는 배포 트리의 배포 helper로 교체합니다. helper가 이전 pair 보존, candidate 검사, 활성화 전
`hololive-db-migrate`(같은 revision의 API image로 고정), drop-in 활성화와 restart, `verify-live`·`NRestarts` 확인을 한
번에 합니다. 활성화 뒤 실패해도 자동으로 이전 pair를 복원하지 않습니다. 따로 `systemctl start hololive-db-migrate.service`나
`systemctl restart`를 실행하지 않습니다. 단계와 결과 줄은 [배포 helper](../../../deploy/quadlet/README.md#배포-helper)에 있습니다.

```bash
helper=/opt/hololive-bot/compose/current/scripts/deploy/quadlet-redeploy-service.sh
sudo "$helper" hololive-api sha256:<api-id>
sudo "$helper" hololive-alarm-worker sha256:<worker-id> sha256:<api-id>
```

Iris와 인증 계약을 함께 전환할 때는 위 단일 서비스 호출 대신
[동시 전환의 `--quiesce`/`--resume`](../../../deploy/quadlet/README.md#iris-소비자-동시-전환)을 사용합니다.
정지 완료와 배포 완료를 구분하고 두 후보 drop-in을 모두 설치하기 전에는 peer를 기동하지 않습니다.

#### 대기 migration 적용 창

새 migration이 든 release는 단일 서비스 helper가 거부합니다(`migration lineage not confirmed`). 이때는 중앙 두 writer를
동시 전환으로 보존·정지하고, collector a~d의 DB 연결을 닫은 상태에서 `--resume`이 migration을 적용한 뒤 두 후보를
엽니다. collector는 실행 중인 release 그대로 멈췄다가 다시 띄웁니다. migration이 collector가 쓰는 표를 바꾸면 이
창을 쓰지 않고 collector 후보 교체를 함께 설계합니다.

1. 준비: 같은 release의 중앙 배포 트리 동기화와 API·worker 후보 image 적재를 마치고, 네 collector가 모두 active인지
   확인합니다. osaka1에 `cutover-recovery`가 있으면 창을 열지 않습니다.
2. 중앙에서 두 writer를 정지합니다. `[OUTCOME] quiesced`가 출력한 두 release 경로를 기록합니다.

   ```bash
   helper=/opt/hololive-bot/compose/current/scripts/deploy/quadlet-redeploy-service.sh
   sudo "$helper" --quiesce sha256:<api-id> sha256:<worker-id>
   ```
3. kapu의 이 release clean checkout에서 collector를 d→b→a→c 순서로 멈춥니다. 각 명령이 `[OUTCOME] stopped <unit>`로
   끝난 뒤에만 다음 명령을 실행합니다. 도구는 collector unit만 멈추고 issuer는 건드리지 않습니다.

   ```bash
   export APPROVE_COLLECTOR_PAUSE=true
   scripts/deploy/collector-pause.sh d stop
   PO_B_SSH_TARGET=iris-seoul scripts/deploy/collector-pause.sh b stop
   scripts/deploy/collector-pause.sh a stop
   PO_C_SSH_TARGET=<central> scripts/deploy/collector-pause.sh c stop
   ```
4. 곧바로 중앙에서 재개합니다. `--resume`은 먼저 여섯 업무 역할의 연결이 0건인지 확인하고, 신규 로그인 차단 게이트
   아래에서 migration을 적용한 뒤 두 후보를 엽니다. 마지막 줄이 `[OUTCOME] deployed`여야 합니다.

   ```bash
   sudo "$helper" --resume '<api-release-dir>' '<alarm-release-dir>'
   ```
5. collector를 c→a→b→d 순서로 다시 띄웁니다. `start`는 같은 unit이 60초 동안 재시작 없이 유지되는지 확인하고,
   a는 이어서 `ap-completion-check.sh osaka`를 실행합니다.

   ```bash
   PO_C_SSH_TARGET=<central> scripts/deploy/collector-pause.sh c start
   scripts/deploy/collector-pause.sh a start
   PO_B_SSH_TARGET=iris-seoul scripts/deploy/collector-pause.sh b start
   scripts/deploy/collector-pause.sh d start
   ```

멈춘 collector는 기동 차단 표식이 없으므로 호스트 재부팅이나 수동 start로 다시 뜰 수 있습니다. 4단계의 연결 확인이
거부하면 migration 표식이 생기지 않으므로, 다시 뜬 collector를 멈춘 뒤 같은 `--resume`을 다시 실행합니다.
`--resume`이 `migration/`을 만든 뒤 실패하면(`previous migration failed or its outcome is unknown; not retrying`)
재시도하지 않고 hold와 표식을 보존한 채 별도 승인 복구로 넘깁니다. 이 경우에도 collector는 migration과 무관하므로
5단계로 다시 띄웁니다.

마지막 줄이 `[OUTCOME] deployed`가 아니면 실패입니다. `not_activated`는 실행 중 pair를 바꾸지 않았다는 뜻입니다(migration은
적용됐을 수 있음). `failed_after_activation`은 candidate가 활성화된 채 남았다는 뜻이며 helper는 자동으로 되돌리지 않습니다.
release 디렉터리를 보존하고, 스키마·admission 호환성을 승인받은 뒤에만 [rollback 런북](rollback.md)의 `--check`·`--apply`로
이전 pair를 되살립니다. 호환되지 않으면 fix-forward합니다. helper는 실패한 단계를 재시도하지 않습니다.

런타임 peer는 `Wants=`라 한 unit의 restart가 다른 unit을 재시작하지 않습니다. 다만 멈춰 있는 peer는 함께 시작되므로
`hololive-api.service`를 시작하면 `hololive-alarm-worker.service`도 시작됩니다. main-host collector-c는
`hololive-collector-c.service`이며 `po-central-cutover.sh`가 PO issuer를 먼저 교체·검증한 뒤 collector를
재시작합니다. infra image는 `compose.env`의 identity를 바꾼 뒤 승인된 창에서 해당 unit만 재시작합니다.

**컷오버 직후**에는 app unit이 아직 drop-in 없이 `:prod`·compose.env 값을 따르므로, 첫 배포 전에
[첫 고정](../../../deploy/quadlet/README.md#컷오버-직후-첫-고정) 절차로 세 app 서비스의 drop-in을 만듭니다.

### 4. 수용 증거

변경 시작 시각을 기록해 두고 다음을 확인합니다.

- helper의 `[OUTCOME] deployed` 줄(서비스, revision, image identity, release 디렉터리)
- 대상 container의 `StartedAt`이 변경 시작 이후이고 health가 `healthy`
- 실행 중 image identity(`sha256:` + `podman inspect --format '{{.Image}}' <container>`)와 revision label이 검토된 SHA와 일치
- `systemctl show <unit>.service -p NRestarts --value`가 `0`. 명시적 restart가 0으로 되돌리므로 이후 값은 자동
  재시작(unhealthy 정지·crash) 횟수입니다. Podman은 기동마다 새 container(`--replace --rm`)라 container `RestartCount`는
  늘 0이어서 기준으로 쓰지 않습니다.

건강한 container가 다른 image ID로 돌고 있으면 실패한 rollout입니다. 이전 pair release 디렉터리와 직전 배포 트리는
수용될 때까지 보존합니다. PO issuer(`youtube-po-b`, `youtube-po-c`, native `hololive-youtube-po.service`)의 재시작
카운트는 generation 교체 횟수이므로 `NRestarts=0` 대신 [collector 런북의 issuer 수용 기준](collector.md#issuer-generation-교체와-재시작-카운트)을 따릅니다.

> 중앙 Postgres publish 주소·인증서 mount는 `holo-postgres.container`와 app unit이 정의하고 기동 전에 `quadlet-prestart`가
> topology 정본·Tailscale identity와 대조한다. Docker 시절 live-compat overlay와 그 cert mount 검사는 컷오버로 없어졌다.

Current runtime services (Rust):

- `hololive-api`
- `hololive-alarm-worker`
- `collector` on the main host; `collector-b` uses the AP host wrapper.

## 필수 검사

```bash
./scripts/architecture/ci-boundary-gate.sh
```

## PostgreSQL hot path plan gate

Before releasing PostgreSQL GUC, migration, alarm dispatch, or YouTube outbox claim changes, capture fresh plan snapshots from the target environment.
On production, run the script without `--analyze` in a read-only session: the two claim UPDATEs are only planned with `EXPLAIN (SETTINGS)`, never executed, and the server rejects `--analyze` there.
`PGOPTIONS` makes the session read-only only when neither `DATABASE_URL` nor a connection service entry (`service` or `PGSERVICE`) sets `options`, because that value replaces `PGOPTIONS`; otherwise add `-c default_transaction_read_only=on` to that `options` value.
The stack PostgreSQL rule (`.agents/skills/pg-optimization/references/diagnostics.md` in iris-stack) forbids `EXPLAIN ANALYZE` of writes, queue claims, and `FOR UPDATE` on production because `ROLLBACK` does not make external side effects or sequence use safe, and measures writes with `EXPLAIN` without `ANALYZE` or in a local fixture DB.
The stats window statement holds a snapshot for the whole window, which delays vacuum cleanup, so keep the default 60 seconds on production.

```bash
PGOPTIONS='-c default_transaction_read_only=on' DATABASE_URL=... ./scripts/runtime/pg-hotpath-explain-snapshot.sh \
  --stats-window-seconds 60 \
  --output-dir artifacts/pg-hotpath-explain/$(date -u +%Y%m%dT%H%M%SZ)
```

Run from a checkout containing `scripts/runtime/sql/pg-hotpath/` and the alarm worker SQL assets.
The two plans use `PREPARE` and `EXPLAIN EXECUTE` with the worker’s `claim_due.sql` (including `delivery_ready_predicate.sql`) and `fanout_claim.sql`.
Use `--print-sql` to inspect the seven query groups and their parameters offline.

The script accepts `DATABASE_URL` or standard `PG*` variables and does not embed secrets.
`DATABASE_URL` is passed to `psql` as a process argument, so it must be a `postgres://` or `postgresql://` URI that cannot carry a secret: a URL with a `:` before its first `@` (a user info password, including one with an unencoded `/`), a control character, or a query key outside the script's libpq allowlist is rejected.
The allowlist covers connection, TLS, keepalive, and session keys such as `sslmode`, `sslrootcert`, `application_name`, `connect_timeout`, and `target_session_attrs`; `password`, `sslpassword`, `oauth_*`, `scram_*`, `replication`, `sslkeylogfile`, and JDBC aliases such as `ssl` are rejected.
Supply the password through `PGPASSWORD` or a password file.
The YouTube claim snapshot mirrors the current runtime defaults (`LockTimeout=5m`, `ClaimFreshnessWindow=2h`).
It writes:

- `invalid-indexes.txt`
- `target-indexes.txt`
- `mvcc-database-state.txt`
- `dead-tuples-autovacuum.txt`
- `claim-statement-window.txt`
- `alarm-dispatch-claim-explain.txt`
- `youtube-outbox-claim-explain.txt`

Required index contracts:

- `alarm_dispatch_deliveries` claim: `idx_alarm_dispatch_deliveries_due`,
  `idx_alarm_dispatch_deliveries_send_unit`,
  `idx_alarm_dispatch_deliveries_send_unit_due`
- `youtube_notification_outbox` claim: `idx_yno_pending_due_created_id`

The script requires the `pg_stat_statements` schema of PostgreSQL 18 or later.
It verifies that the required indexes exist, are ready and valid, and match the required table, key order, and partial predicate.
PostgreSQL may choose another valid index for a small relation, so plan selection is recorded separately from the catalog contract.
`claim-statement-window.txt` takes ordered `pg_stat_statements` snapshots around a bounded observation interval (60 seconds by default), joins exact `(dbid, userid, queryid, toplevel)` identities, and evaluates only the interval deltas for `calls` and `total_exec_time`.
Claim classification fingerprints the runtime CTE, `UPDATE`, and `RETURNING` structure from `claim_due.sql` and `fanout_claim.sql`; alarm maintenance claims and the YouTube revive query are not performance evidence.
Ambiguous fingerprints are ignored.
Other statements in the window that `UPDATE` exactly one of the two claim tables with `SKIP LOCKED` are written as `unmatched` records; they never count as claims or affect the window status or the 5ms limit.
When a required hot path has no matching claim but has `unmatched` records, the failure message reports how many ran per hot path as a clue for telling a stale fingerprint from missing claim traffic; maintenance statements of the same shape also appear there, so inspect the recorded SQL.
The observer SQL excludes its own `hololive-pg-hotpath-stats-observer` marker explicitly.
Lifetime means do not affect the gate.

The artifact retains the complete whitespace-normalized `pg_stat_statements` representative SQL for those two static runtime claims and for `unmatched` records so the fingerprint can be revalidated; it does not truncate the query text.
Bind values and constants remain parameter placeholders and the owned SQL contains no dynamic comments or identifiers, so application values and credentials are not expected in this artifact.
An `unmatched` record can also be a manual statement, including its SQL comments.
It still exposes internal table and column names: keep it as internal operational evidence, review it before external sharing, and never place secrets in SQL comments or identifiers.

The stats window is fresh only when at least one `alarm_dispatch_deliveries` claim and one `youtube_notification_outbox` claim complete during the interval.
No matching call for either required hot path, a global `pg_stat_statements` reset, entry deallocation, or a `stats_since` change or decreasing counter on a matching claim statement makes the result inconclusive and fails the gate.
This also rejects a statement reset whose counters recover past the starting values before the second snapshot.
Rerun during a representative active window instead of treating missing evidence as a pass.
The script also fails when the fresh delta mean exceeds 5ms, any index contract is broken, or any invalid index exists.
The dead-tuple snapshot records heap, TOAST, and index statistics for a fixed hot-path table list and remains review evidence rather than a fixed threshold.
Executed claim plans are measured only with `--analyze` on a local fixture DB: a disposable PostgreSQL 19 with `pg_stat_statements` preloaded, the migrations applied, representative rows, and claim traffic during the stats window.
There the claim UPDATEs run under `EXPLAIN (ANALYZE, BUFFERS)` inside a rolled-back transaction, and the script also fails when `Rows Removed by Filter` exceeds 1000. Without `--analyze` it prints `[SKIP]` for that check.
The repository has no fixture with representative rows and claim traffic, and an `--analyze` run on empty tables passes that check trivially, so the production gate rests on the 5ms delta mean and the recorded plans.

## 계약 변경 릴리즈 규칙

- Keep provider and consumer compatible during rollout.
- Use dual-read/dual-write or additive fields for queue/envelope changes.
- Update `CONTRACT_MAP.md`, matching `contracts/*.md`, and runbook impacts before release.
- Include rollback notes for old and new contract versions.

## 릴리즈 노트

GitHub Release 제목은 tag와 같은 `r<version>`으로 쓰고, 본문은
[`v3.5.0`](https://github.com/park285/hololive-bot/releases/tag/v3.5.0)처럼 GitHub가
생성한 `What's Changed`, PR 제목·작성자·링크, `Full Changelog` 형식을 사용합니다.
수동 운영 요약이나 `CHANGELOG.md` 복사본으로 대체하지 않습니다.

`previous_tag`는 직전 게시 릴리즈로 명시하여, tag만 있고 Release가 없는 중간 버전의
변경도 누락하지 않습니다. 첫 게시 릴리즈는 직전 app tag를 기준으로 합니다.
게시·본문 수정의 단일 진입점은 `scripts/publish-release.sh`입니다. 기본 mode는
`preview`이며 대상 tag·직전 게시 릴리즈·자동 생성 본문을 확인합니다. GitHub API의
자동 생성이 실패하거나 결과가 비면 중단하며 수동 본문으로 대체하지 않습니다.
직전 게시 릴리즈와 다른 기준은 거부합니다. 이전 발행 태그를 스쿼시 병합해 계보가 갈라졌다면
전체 비교 목록에서 이전 태그와 Git 트리가 같은 커밋이 한 개일 때만 추가 확인합니다.
그 커밋이 대상의 조상이고 두 비교의 대상 SHA가 같아야 합니다. 목록이 잘렸거나 트리가
없거나 여러 개면 게시 전에 중단합니다. 자동 생성 노트의 비교 기준은 직전 게시 태그를 유지합니다. 첫 게시 릴리즈는 직전 app tag를
명시합니다. 기존 릴리즈 수정 시에는 해당 릴리즈의 게시 시각 이전을 기준으로 합니다.

```bash
bash scripts/publish-release.sh "$tag" "$previous_tag"
# 기존 검증과 main 반영, annotated tag push 및 게시 승인을 마친 뒤:
bash scripts/publish-release.sh "$tag" "$previous_tag" create
# 승인된 기존 본문 교정:
bash scripts/publish-release.sh "$tag" "$previous_tag" edit
```

스크립트는 tag를 생성하거나 push하지 않으며 전체 pre-push gate를 대신하지 않습니다.
`create`는 원격 annotated tag를 요구합니다. `edit`는 원문을 로컬 임시 디렉터리에
보존한 뒤 제목·본문만 수정하고 tag·첨부물·draft/prerelease 상태 보존을 확인합니다.
기록 경로는 실행 시 출력합니다. 생성 본문과 게시 결과가 다르면 실패로 보고하며
자동 재시도하지 않습니다. 임의 `gh release create/edit`나 웹 수동 요약으로 우회하지 않습니다.

배포·검증·롤백 근거는 `docs/runbook_execution/RELEASE_NOTES_TEMPLATE_20260303.md`와
`scripts/architecture/render-release-notes.sh`를 이용해 별도 운영 기록으로 유지합니다.
이 양식은 공개 GitHub Release 본문 생성기가 아닙니다.

## Smoke test

다음 확인은 이미지를 다시 빌드하거나 unit을 재시작하지 않습니다. 중앙 호스트에서 실행 중인 컨테이너를 대상으로 합니다.

```bash
sudo podman exec hololive-api ./bin/healthcheck https://127.0.0.1:30001/health
sudo podman exec hololive-api ./bin/healthcheck https://127.0.0.1:30006/health
sudo podman exec hololive-alarm-worker ./bin/healthcheck https://127.0.0.1:30007/health
sudo podman exec hololive-collector-c ./bin/healthcheck https://127.0.0.1:30025/health
```

## 관련 문서

- `../DEPLOYMENT_BASELINE.md`
- `pgo.md`
- `rollback.md`
