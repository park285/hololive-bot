# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- **native rollback이 실패한 apply의 issuer 창 링크를 지움:** `outcome_unknown`으로 끝난 osaka apply는 issuer drop-in에 nonce 창 링크를 남기고, 그 `ConditionPathExists` 때문에 rollback이 되살린 이전 issuer가 기동되지 않았습니다. rollback은 issuer를 다시 띄우기 전에 `releases/<id>/native-observation/policy/<unit>.conf`를 가리키는 nonce 링크만 지우고, 다른 대상이면 멈춥니다. migration이 없습니다. Fallback delta: none.
- **shared-rs f183ab11 고정과 HTTP/3 종료 우회 제거:** iris-h3가 GOAWAY 뒤 유휴 연결을 1초 뒤 직접 닫으므로 hololive-shared의 1초 유휴 유예 대기를 지웠습니다. 마감에 진행 중 요청이 남았는지 가르는 계수는 유지합니다. migration이 없습니다. Fallback delta: none.

## r1.2.48 - 2026-12-05

- **issuer의 `po-broker`를 musl 정적 바이너리로 빌드:** r1.2.46·r1.2.47의 Rust `po-broker`는 glibc에 링크되어 스레드를 만들 때 `clone3`를 불렀습니다. osaka native issuer 유닛은 `SystemCallFilter`로 `clone3`를 막아 SIGSYS로 죽이므로 r1.2.47의 osaka a 전환이 issuer 기동에서 멈췄습니다(Go broker는 `clone`만 씀). 이제 `po-broker`를 `*-unknown-linux-musl` 정적 바이너리로 만들고, issuer rootfs에는 이전 Go 세대처럼 `passwd`·`group`만 더하며 glibc를 넣지 않습니다. rootfs manifest 생성·검증은 동적 링크(`PT_INTERP`) broker를 거부합니다. 유닛 내용과 seccomp 정책은 바뀌지 않습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.48, hololive-api 1.2.40. migration이 없습니다. r1.2.47은 osaka a와 kapu d를 교체하지 못했습니다. osaka a(`ap-host-native-deploy.sh osaka --apply`)와 kapu d(`kapu-d-cutover.py`)를 이 릴리스로 교체합니다. 중앙 c와 b의 issuer는 podman 기본 seccomp 아래에서 r1.2.46 세대로 정상 동작하므로 다시 배포하지 않습니다. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.47 - 2026-12-05

- **collector 배포 도구가 Rust 세대를 받게 고침:** osaka native `--apply`는 호스트 env에서 release 경로 줄만 바꿀 수 있는데 r1.2.46이 Go 전용 줄(`GOMEMLIMIT`, `GOGC`, `GIN_MODE`)을 빼서 기준선 검사가 osaka 교체를 거부했습니다. 이 줄을 되돌렸습니다(Rust는 읽지 않음). 중앙 c의 `verify-pair`·`quiesce-verified`와 b staged 경로의 manifest 검사가 `go.goarch`만 읽어 Rust 세대를 거부하던 것도 `architecture`를 읽게 고쳤습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.47, hololive-api 1.2.39. migration이 없습니다. osaka a(`ap-host-native-deploy.sh osaka --apply`)와 kapu d(`kapu-d-cutover.py`)를 이 릴리스의 Rust collector로 교체합니다. 중앙 c와 b는 r1.2.46 Rust 세대로 이미 교체했고 다시 배포하지 않습니다. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.46 - 2026-12-05

- **collector와 PO broker를 Rust로 전환:** `hololive-collector`(수집 런타임, `healthcheck`, `hololive-collector-wrapper` 대상 바이너리)와 PO sandbox의 `po-broker`를 Rust 크레이트(`hololive-collector`, `hololive-shared`)로 옮겼습니다. DB 스키마, SQL, 리스·세대 트랜잭션 경계, 자문 잠금 키, 역할명, `hololive_*` 지표 이름, 환경 변수, 진단·준비 응답 형식은 Go와 같습니다. 이미지는 scratch 위에 고정 digest distroless 단계의 glibc 파일과 CA 번들만 얹고 `cargo auditable`로 빌드해 최종 이미지 스캔이 크레이트 목록을 읽습니다. native 산출물 manifest는 schema 2(`architecture`, `rust`)로 바뀌고 바이너리마다 Cargo.lock 해시와 패키지 식별을 ELF 섹션에 담으며, osaka 배포는 `AP_TARGET_CPU`·`AP_GLIBC_MAX`로 CPU 수준과 glibc 상한을 검사합니다. 종료 시 요청이 없는 유휴 HTTP/3 연결은 1초 유예 뒤 끊어 종료 마감을 넘기지 않습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.46, hololive-api 1.2.38. migration이 없습니다. collector c와 PO issuer를 `po-central-cutover.sh c`로 먼저 교체하고, 같은 릴리스로 b(`po-central-cutover.sh b`), osaka a(`ap-host-native-deploy.sh osaka`), kapu d(`kapu-d-cutover.py`)를 차례로 교체합니다. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다. 롤백은 각 도구가 보존한 이전 Go 세대로 되돌립니다.
