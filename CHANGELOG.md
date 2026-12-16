# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- 하쿠이 코요리(`UC6eWCld0KwmyHFbAqK3V-Rw`) 주간 일정표 디자인 6종(`original`, `asakoyo-morning`, `editorial-pink`, `dream-spark`, `labcoat-editorial`, `lab-chalkboard`)을 추가했습니다. 고정 배경 캐시 한도는 21개 테마 실측(43.08MiB)에 맞춰 16개·48MiB에서 24개·56MiB로 올렸습니다.
- `sync-opt-current.sh --valkey-only`가 Vault 관문 drop-in(`50-iris-vault-gate.conf`)이 설치된 중앙 Valkey unit을 늘 거부하던 문제를 고쳤습니다. 관문 정의와 바이트 단위로 같은 root 소유 0644 파일 하나만 허용하고, 다른 drop-in은 계속 거부합니다.

## r1.2.80 - 2026-12-16

- 달력과 일정표의 사전 렌더링은 메모리에 없는 카드를 Valkey에서 읽어 오지 않고, 해시만 비교해 만료 시간을 갱신합니다. 4K 전환 뒤 30분마다 달력 약 88MB를 다시 읽고 버리던 비용이 없어집니다. 달력 메모리 캐시 한도를 32MiB에서 96MiB로 올렸습니다.
- 멤버 사진 원본을 24시간 동안 메모리에 보관해(최대 256장, 32MiB) 같은 사진을 다시 내려받지 않습니다. 디코딩은 렌더마다 합니다.
- arm64 이미지를 `-C target-cpu=neoverse-n1`로 빌드합니다. Neoverse-N1이 아닌 arm64 호스트에 배포하려면 `--build-arg TARGET_CPU=generic`으로 다시 빌드합니다.
- `valkey-cache` 컨테이너 메모리 한도를 512MiB에서 1GiB로 올렸습니다. iris-stack에서 Valkey `maxmemory`를 320MB로 올리기 전에 이 한도를 먼저 적용해야 합니다.

## r1.2.79 - 2026-12-16

- 주간 일정표와 달력을 그리는 CPU 시간을 ARM64에서 약 40% 줄였습니다. 출력 이미지는 이전과 바이트 단위로 같습니다. 4K 크기에 맞춰 배경, 글자, 외곽선 캐시 한도를 늘렸습니다.

## r1.2.78 - 2026-12-16

- 일정 포스터 검토와 변경 글 판별, 방송 유형 판정에 `gemini-decision-2`를 사용합니다. Decisions 요청 제한 시간을 2분에서 30초로 줄였습니다. `translation.rows.decide.schedule_info_min`에 0 초과 1 미만의 유한한 값을 허용합니다. 기본값은 0.7입니다.
