# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- **컨테이너에서 po-broker가 정지 신호를 받으면 exit 143으로 끝남:** po-broker는 worker를 멈춘 뒤 받은 신호를 자기에게 다시 보내 죽습니다. 그런데 컨테이너에서는 po-broker가 PID 1이라 커널이 이 신호를 무시하고, 신호 라이브러리의 `abort()` 폴백이 SIGSEGV로 끝나 Podman이 exit 139를 기록했습니다(r1.2.46부터 같음). kapu d와 중앙 c·b의 교체 도구는 issuer 정지를 exit 0이나 143으로만 증명하므로, Rust issuer를 컨테이너로 띄운 슬롯은 다음 정지를 증명하지 못합니다. 이제 PID 1이면 퇴역을 마친 뒤 `128+신호`(SIGTERM이면 143)로 끝나며, Go broker가 컨테이너에서 남기던 143과 같습니다. native(osaka)는 지금처럼 같은 신호로 죽습니다. issuer 아티팩트 빌드는 이미지를 컨테이너 init으로 띄워 정지시키고, exit 143이 아니면 실패합니다. migration이 없습니다. Fallback delta: none.

## r1.2.49 - 2026-12-05

- **osaka native 배포의 저널 조회가 호스트 디스크를 포화시키던 문제:** 배포 창 관찰 루프는 2초마다 `journalctl`로 issuer 기동 이력과 기동·정지 기록을 읽었습니다. osaka(RAM 949MB, 저널 1.9GB, `read_ahead_kb=4096`)에서는 이 조회 한 번이 디스크에서 400MB~1GB를 읽어, 배포 내내 30~50MB/s 읽기가 이어지고 페이지 캐시가 밀려났습니다. 그 결과 전환 직후 issuer의 첫 mint가 8초 제한을 넘겼고(Go·Rust 세대 모두), r1.2.48에서는 재기동한 issuer가 90초 기동 마감을 넘겨 창이 `outcome_unknown`으로 끝났습니다. osaka에서 같은 조회 부하 두 개를 걸고 issuer를 띄우면 Go·Rust broker 모두 기동에 64~172초가 걸렸고, 바뀐 조회로 같은 부하를 걸면 7~11초였습니다. AP native 도구(배포 창, 원격 apply, completion check, 상태 스크립트)는 이제 `--since` 시각 이후 기록을 담을 수 있는 저널 파일(활성 파일과 그 시각 5분 전 이후에 수정된 보관 파일)만 `--file`로 읽습니다. osaka 실측에서 같은 조회가 13~38초·418MB~1.1GB에서 3초·2MB로 줄었고 결과는 같습니다. 상태 스크립트의 기본 조회 시작값 `10m`은 journalctl이 해석하지 못해 최근 신호가 늘 비어 있었으므로 `10 minutes ago`로 바꿨습니다. migration이 없습니다. Fallback delta: none.
- **native rollback이 실패한 apply의 issuer 창 링크를 지움:** `outcome_unknown`으로 끝난 osaka apply는 issuer drop-in에 nonce 창 링크를 남기고, 그 `ConditionPathExists` 때문에 rollback이 되살린 이전 issuer가 기동되지 않았습니다. rollback은 issuer를 다시 띄우기 전에 `releases/<id>/native-observation/policy/<unit>.conf`를 가리키는 nonce 링크만 지우고, 다른 대상이면 멈춥니다. migration이 없습니다. Fallback delta: none.
- **po-broker가 SIGTERM·SIGINT를 받으면 worker를 멈춘 뒤 종료:** 이전에는 신호를 받으면 종료 줄을 쓰고 곧바로 같은 신호로 죽었습니다(Go broker도 같았음). 그래서 별도 프로세스 그룹의 Node worker가 남을 수 있었고, socket 모드의 socket 파일도 지워지지 않았습니다. 이제 첫 신호에 broker를 퇴역시켜 worker 프로세스 그룹을 멈추고 연결을 닫습니다. 그다음 종료 줄을 쓰고 socket을 지운 뒤 같은 신호로 죽습니다. 기동 중에 받은 신호도 띄우던 worker를 멈춥니다. 두 번째 신호는 곧바로 종료합니다. 종료 줄 형식과 exit 상태는 같습니다. migration이 없습니다. Fallback delta: none.
- **po-broker 퇴역 때 진행 중 요청을 취소함:** 퇴역으로 연결을 닫으면 응답은 `worker_failed`로 끝내면서 처리 태스크는 취소하지 않고 떼어 놓았습니다. 그래서 요청 본문을 기다리던 태스크가 최대 8초 동안 입장 슬롯을 쥐고 남았습니다. 이제 요청 문맥을 취소하고 태스크를 중단한 뒤 끝날 때까지 기다립니다. migration이 없습니다. Fallback delta: none.
- **DB 엔드포인트 점검 연결의 마감·keepalive·채널 바인딩:** `--check-database-endpoint`가 쓰는 직접 연결은 TCP 연결에만 마감을 두고 TLS·SCRAM 핸드셰이크에는 두지 않았습니다. 그래서 응답하지 않는 서버를 만나면 점검 전체 마감(35초)까지 멈췄습니다. 이제 연결과 핸드셰이크 전체를 연결 마감(5초) 안에 끝내고, 넘으면 `postgres: connect timed out`으로 실패합니다. 직접 연 TCP 소켓에도 풀과 같은 keepalive(15초, 15초, 9회)를 켭니다. 채널 바인딩은 TCP 연결에만 요구합니다. 유닉스 소켓은 TLS가 없어 채널 바인딩을 할 수 없으므로, 이전에는 소켓 설정이면 연결이 늘 실패했습니다. migration이 없습니다. Fallback delta: none.
- **collector 재기동 뒤 결과 불명으로 끝난 osaka 창을 같은 후보로 다시 여는 `--recover`:** 이전에는 이 상태에서 guard의 outcome 때문에 모든 도구가 거부해, 이전 세대로 되돌리는 것 말고는 a를 다시 열 방법이 없었습니다. `RELEASE_ID=<current> ap-host-native-deploy.sh osaka --recover <claim>`은 guard·창·unit·drop-in·collector 상태가 그 실패한 창과 정확히 맞을 때만 진행합니다. 실패한 창과 guard는 지우지 않고 `native-observation-failed-<claim>`으로 옮깁니다. 그다음 새 guard로 issuer·socket·collector를 같은 release로 다시 띄우고, 일반 배포와 같은 외부 관찰과 수용 단계를 거쳐야 `accepted-window`가 생깁니다. 도중에 실패하면 새 guard에 `outcome_unknown`을 남기고 멈춥니다. migration이 없습니다. Fallback delta: none.
- **shared-rs f183ab11 고정과 HTTP/3 종료 우회 제거:** iris-h3가 GOAWAY 뒤 유휴 연결을 1초 뒤 직접 닫으므로 hololive-shared의 1초 유휴 유예 대기를 지웠습니다. 마감에 진행 중 요청이 남았는지 가르는 계수는 유지합니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.49, hololive-api 1.2.41. migration이 없습니다. r1.2.48은 배포 도구의 저널 조회가 osaka 디스크를 포화시켜 issuer 재기동이 기동 마감을 넘겼고, osaka a의 창이 결과 불명으로 끝났습니다(collector는 r1.2.48로 동작 중). osaka a는 이 릴리스 도구의 `--recover`로 r1.2.48 창을 다시 관찰·수용한 뒤 `ap-host-native-deploy.sh osaka --apply`로 이 릴리스로 교체하고, 이어서 kapu d(`kapu-d-cutover.py`)를 교체합니다. 중앙 c와 b는 r1.2.46 Rust 세대로 동작하므로 다시 배포하지 않습니다. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.48 - 2026-12-05

- **issuer의 `po-broker`를 musl 정적 바이너리로 빌드:** r1.2.46·r1.2.47의 Rust `po-broker`는 glibc에 링크되어 스레드를 만들 때 `clone3`를 불렀습니다. osaka native issuer 유닛은 `SystemCallFilter`로 `clone3`를 막아 SIGSYS로 죽이므로 r1.2.47의 osaka a 전환이 issuer 기동에서 멈췄습니다(Go broker는 `clone`만 씀). 이제 `po-broker`를 `*-unknown-linux-musl` 정적 바이너리로 만들고, issuer rootfs에는 이전 Go 세대처럼 `passwd`·`group`만 더하며 glibc를 넣지 않습니다. rootfs manifest 생성·검증은 동적 링크(`PT_INTERP`) broker를 거부합니다. 유닛 내용과 seccomp 정책은 바뀌지 않습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.48, hololive-api 1.2.40. migration이 없습니다. r1.2.47은 osaka a와 kapu d를 교체하지 못했습니다. osaka a(`ap-host-native-deploy.sh osaka --apply`)와 kapu d(`kapu-d-cutover.py`)를 이 릴리스로 교체합니다. 중앙 c와 b의 issuer는 podman 기본 seccomp 아래에서 r1.2.46 세대로 정상 동작하므로 다시 배포하지 않습니다. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.47 - 2026-12-05

- **collector 배포 도구가 Rust 세대를 받게 고침:** osaka native `--apply`는 호스트 env에서 release 경로 줄만 바꿀 수 있는데 r1.2.46이 Go 전용 줄(`GOMEMLIMIT`, `GOGC`, `GIN_MODE`)을 빼서 기준선 검사가 osaka 교체를 거부했습니다. 이 줄을 되돌렸습니다(Rust는 읽지 않음). 중앙 c의 `verify-pair`·`quiesce-verified`와 b staged 경로의 manifest 검사가 `go.goarch`만 읽어 Rust 세대를 거부하던 것도 `architecture`를 읽게 고쳤습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.47, hololive-api 1.2.39. migration이 없습니다. osaka a(`ap-host-native-deploy.sh osaka --apply`)와 kapu d(`kapu-d-cutover.py`)를 이 릴리스의 Rust collector로 교체합니다. 중앙 c와 b는 r1.2.46 Rust 세대로 이미 교체했고 다시 배포하지 않습니다. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다.
