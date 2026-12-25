# iris-seoul Podman collector b

2026-11-06 `collector-b`와 PO issuer b를 iris-seoul(Ubuntu 26.04 arm64)의 Docker Compose `oracle` profile에서
rootful Podman Quadlet으로 옮겼다. 배포·롤백·완료 검사는 중앙 collector c와
같은 `scripts/deploy/po-central-cutover.sh`의 slot `b`가 소유한다.

## 설치

unit 정의는 배포 도구가 설치하지 않는다. 바뀐 정의는 이 디렉터리에서 설치하고 다음 배포 전에 daemon-reload한다.
`b deploy`는 설치된 collector unit이 staging 후보와 바이트 단위로 다르면 전환 전에 거부한다.

```bash
sudo install -d -m 0755 /etc/containers/systemd/hololive-bot
sudo install -m 0644 deploy/podman/iris-seoul/*.network deploy/podman/iris-seoul/*.volume \
  deploy/podman/iris-seoul/*.container /etc/containers/systemd/hololive-bot/
sudo systemctl daemon-reload
```

## 호스트 전제

- Podman 런타임은 runc다(`/etc/containers/containers.conf.d/51-iris-runtime.conf`). Ubuntu 26.04의 crun AppArmor
  프로필은 `no-new-privileges` 컨테이너에서 `containers-default`와 겹쳐(`//&crun`) 컨테이너 안 프로세스 사이의 신호를
  거부한다. collector는 youtube.js helper를, issuer는 worker process group을 정지하지 못한다(2026-11-06 실측).
- netavark는 Docker의 `FORWARD` DROP과 공존하려고 iptables driver를 쓴다(`50-iris-firewall.conf`).
- 이미지: `localhost/hololive-collector:prod`·`localhost/hololive-youtube-po-sandbox:prod`(arm64). 실행 image는
  `hololive-collector-b.container.d/50-worker-profile.conf`의 `Image=sha256:<id>`가 고정한다.
- 비밀: stack-secrets `hosts/iris-seoul/hololive-bot/` → `/etc/stack-secrets/hololive-bot/`. compose 보간이 없어
  `collector.env`에 `POSTGRES_PASSWORD`를 둔다.
- 배포 루트: `/opt/hololive-bot/collector-b/{current,backups,po-current-b}`. `current/artifacts/worker-profile/`에
  release pair와 활성 포인터가 있고, `po-current-b/`는 실행 중 issuer의 검토 영수증이다.
- 쓰기 경로: `/var/lib/hololive-collectors/b/{data,logs}`(1000:1000). UserNS 없이 호스트 uid·gid로 실행한다.
- 네트워크: Podman `hololive-collector-b`(10.89.16.0/24)에서 중앙 PostgreSQL `100.100.1.8:5433`에 `verify-full` TLS로 직접 접속합니다.
  HBA가 역할 `hololive_collector_b`와 tailnet source `100.100.1.5/32`를 함께 제한합니다. metrics는 `100.100.1.5:30096`에 게시합니다.
- issuer는 collector session이 끝나면 generation을 바꾸려고 스스로 종료한다. collector는 issuer를 `Wants=`로만 끌어온다.

## 배포

kapu에서 실행합니다. 마이그레이션 이력과 실제 DB 경로는 중앙 주 서버에서 검증하므로 같은 릴리스의 C를 먼저 배포합니다. 다음은 **기본 unit이 그대로인 일반 B 배포**에만 사용합니다.

```bash
PO_B_SSH_TARGET=iris-seoul APPROVE_PO_B_DEPLOY=true scripts/deploy/po-central-cutover.sh b deploy
PO_B_SSH_TARGET=iris-seoul scripts/deploy/po-central-cutover.sh b check /opt/hololive-bot/collector-b/backups/card-po-b-<TIMESTAMP>
PO_B_SSH_TARGET=iris-seoul APPROVE_PO_B_ROLLBACK=true scripts/deploy/po-central-cutover.sh b rollback /opt/hololive-bot/collector-b/backups/card-po-b-<TIMESTAMP>
```

기존 승인 이력이 있는 B에서 기본 unit이 바뀌면 `b preflight` → 기존 unit 보존과 후보 설치 → `b quiesce` → `b resume` → `b check` 순으로 진행합니다. 이 경로는 이전·후보 모두 같은 직접 연결 endpoint를 사용해야 합니다.

### 준비와 승인

`b quiesce`와 `b resume`은 모두 `<clean-candidate-tree> <trusted-receipt-dir> <b-staging-timestamp> <owner-window-id> <trusted-origin-pair-dir>` 다섯 인자를 받습니다.
`b quiesce`는 여섯째 인자로 재개 grant 파일도 받습니다.
정지 grant에서 단계만 `resume`으로 바꾼 한 줄을 담은 일반 파일이어야 하며, 검사한 줄은 영수증 디렉터리의 `b.<owner-window-id>.resume-grant`에 남습니다.
backup 하나만 주는 `b resume <backup>`은 `staged-po-b-*` backup을 받지 않습니다.

현재 C의 실행 세대에 `po-c.card-active`가 있으면 일반 `c deploy`와 `c check`로 같은 릴리스를 수용합니다.
이전 pair의 `card-origin`과 활성 포인터, 두 이미지 ID를 확인합니다.
최초 전환용 `quiesce-verified` 경로는 이전 발급기로의 `rollback`을 거부하므로 기존 C의 일반 교체에 사용하지 않습니다.

C가 수용한 원본 ARM64 pair를 B에도 사용합니다.
일반 전환이면 C의 보존된 `po-staging-<timestamp>`에서 `candidate-inputs.sha256`(해당 backup에 보존)과 두 이미지의 체크섬, 실행 이미지 ID를 먼저 대조합니다.
같은 파일을 kapu의 `arm64/`에 보존하고 아래 순서로 `transport-files.sha256`을 만들어 그 파일의 SHA-256을 seal로 사용합니다.
최초 전환에서 이미 봉인했다면 처음 검증한 seal과 같아야 합니다.

```bash
sha256sum source-files.sha256 rootfs-manifest.json collector-manifest.json image-id collector-image-id \
  image.tar.sha256 collector-image.tar.sha256 > transport-files.sha256
sha256sum transport-files.sha256
```

kapu의 같은 소스에서 `c verify-pair <arm64-dir> <seal>`과 `b verify-pair <arm64-dir> <seal>`로 대조합니다.
`source-files.sha256`에는 `po-central-files.txt`에 명시된 파일과 `manifest.txt`의 002 이후 migration·계약 SQL을 포함합니다.
B의 staging으로 전송한 이미지·매니페스트·도구·후보 unit과 원본의 체크섬을 대조한 뒤에만 stage 완료 영수증을 남깁니다.
`b/current`는 release pair 저장소이므로 `.source-revision`을 만들지 않습니다.

`b quiesce`는 stage 완료 영수증을, `resume`·`check`·`rollback`은 같은 revision과 seal의 `c.accepted`도 확인합니다.
`c.accepted`는 C의 실제 수용과 위 대조가 끝난 뒤에만 `<revision> <seal>` 한 줄로 기록합니다.

kapu의 영수증 디렉터리는 실행 사용자 소유 0700이며 심볼릭 링크 없는 절대 경로로 지정합니다.
이 디렉터리에는 b staging이 남긴 `arm64/` archive와 `b.stage.<b-staging-timestamp>.finished`(`<revision> <seal> <b-staging-timestamp>` 한 줄), 승인 주체가 쓴 정지 grant `b.current-grant`가 있어야 하며, 영수증 파일은 모두 실행 사용자 소유 0600 일반 파일입니다.
승인 주체는 grant를 게시하거나 회수할 때 영수증 디렉터리의 `receipts.lock`을 `flock -n`으로 잡고, `b quiesce`·`b resume`도 같은 잠금 안에서 grant를 다시 검증하고 소비합니다.
grant는 하드 링크가 1개인 한 줄 `PO_B_PAIR_V1 iris-seoul <owner-window-id> quiesce <b-staging-timestamp> <tool-revision> <revision> <seal> <origin-revision> <origin-collector-id> <origin-issuer-id> <origin-digest> <expires>`입니다.
재개 grant는 `quiesce`만 `resume`으로 바꾼 같은 줄이므로 `expires`(Unix 초)가 정지부터 b 재개까지를 덮어야 합니다.
`b quiesce`는 `expires`가 1시간 이상, `b preflight`는 1시간 30분 이상 남았을 때만 통과합니다.

### 기본 unit 교체와 정지

1. kapu에서 `b quiesce`와 같은 여섯 인자로 `b preflight`를 실행합니다. 이 검사는 SSH를 열거나 grant를 소비하지 않으므로 원격 설치 상태는 따로 확인합니다.

```bash
args=("${CANDIDATE_TREE:?}" "${RECEIPTS:?}" "${B_STAGING_TIMESTAMP:?}" "${OWNER_WINDOW:?}" "${ORIGIN_PAIR:?}")
export PO_B_SSH_TARGET=iris-seoul
scripts/deploy/po-central-cutover.sh b preflight "${args[@]}" "${PREPARED_RESUME_GRANT:?}"
```

2. iris-seoul에서 실행 중인 수집기의 프로필 라벨과 `current/artifacts/worker-profile/active/collector-b.pair`가 같은 release를 가리키는지 확인합니다.
   그 release의 `unit.container`와 설치본이 같아야 합니다.
   다르거나 보존본이 없으면 중단합니다.
3. 기본 unit이 바뀌면 점검 창 안에서 이전 파일을 별도로 보존하고, 검증한 staging의 **수집기 기본 unit만** 설치합니다.
   network·volume·issuer unit과 worker-profile drop-in은 그대로 둡니다.
   기존 실행 세대를 유지하고 수동으로 재시작하지 않습니다.

```bash
base=/opt/hololive-bot/collector-b
unit=/etc/containers/systemd/hololive-bot/hololive-collector-b.container
candidate="$base/po-staging-${B_STAGING_TIMESTAMP:?}/deploy/podman/iris-seoul/hololive-collector-b.container"
backup="/root/hololive-collector-b.container.before-${B_STAGING_TIMESTAMP:?}"
sudo test ! -e "$backup" &&
  sudo cp -p -- "$unit" "$backup" &&
  sudo cmp -s -- "$unit" "$backup" &&
  sudo install -m 0644 -- "$candidate" "$unit" &&
  sudo cmp -s -- "$candidate" "$unit"
```

4. 즉시 kapu에서 `b quiesce`를 실행합니다.
   원격 도구는 **정지 전에** 설치본과 후보를 바이트 단위로 대조하고, 해당 후보의 프로필과 실제 DB 경로(`--check-database-endpoint`)를 검사합니다.
   기동 차단과 systemd 재로드는 정지 도구가 수행합니다.
   정지 전에 실패하면 실행 세대와 hold·backup 생성 여부, grant 소비 여부를 확인합니다.
   기존 두 writer가 그대로 실행 중이고 기동 차단과 전환이 시작되지 않았을 때만 보존한 이전 기본 unit으로 되돌립니다.
   결과가 불분명하면 재시도하지 않습니다.

```bash
APPROVE_PO_B_DEPLOY=true scripts/deploy/po-central-cutover.sh b quiesce "${args[@]}" "${PREPARED_RESUME_GRANT:?}"
```

5. 두 writer의 정지와 영속 hold, 이전 release에서 보존한 `current/artifacts/worker-profile/releases/staged-po-b-<b-staging-timestamp>/collector-b/previous/unit.container`와 별도 보존본의 일치를 확인합니다.
   같은 창의 재개 grant를 잠금 아래 게시합니다.
   C 수용 확인 후 같은 다섯 인자로 `b resume`과 `b check`를 실행합니다.

```bash
APPROVE_PO_B_DEPLOY=true scripts/deploy/po-central-cutover.sh b resume "${args[@]}" &&
  scripts/deploy/po-central-cutover.sh b check "${args[@]}"
```

정지된 수집기에 일반 `deploy`를 적용하거나 staging 내용을 설치본에 맞춰 수정하지 않습니다.
재개 검증이 실패하면 mask를 해제하지 않으며, 재개 도중 실패하면 두 writer를 다시 hold합니다.
실패 시 hold와 backup을 보존합니다.
이전 endpoint가 다른 경우 `rollback`은 거부되므로 호환되는 후보로 복구합니다.
