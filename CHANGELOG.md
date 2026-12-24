# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

## r1.2.93 - 2026-12-24

- r1.2.91의 DB와 미디어 계약을 유지하고 알림 워커만 교체하는 운영 호환 패치입니다. YouTube 묶음 발송과 요청 오류 로그에 전달 행 ID와 방 식별자를 남깁니다. 요청을 고정한 뒤에는 요청 ID와 세대, 발송 시작을 확인한 뒤에는 별칭 행 ID도 기록합니다. [알림 워커 런북](docs/current/runbooks/alarm-worker.md#4-iris-admission-이후-handoff가-확인되지-않음)에 상태 전이 오류와 발송 결과를 대조하는 방법을 정리했습니다.

## r1.2.91 - 2026-12-21

- 채팅 명령 라우터가 명령 17개를 포괄 분기 없는 한 `match`에서 각 핸들러로 연결합니다. 그룹별 하위 분배 함수 네 개와 `unreachable!` 분기를 지워 새 명령의 처리 누락을 컴파일러가 검출합니다. 응답과 오류 처리는 같습니다.
- `libc` 0.2.192와 Rust 빌드 단계 이미지 다이제스트 갱신(#1090)을 함께 반영했습니다. 이번 배포는 `hololive-api`만 교체합니다.

## r1.2.90 - 2026-12-20

- `worker-profile-pair.py`의 `hololive-api templates check` 사전 검사 컨테이너에 비공개 쓰기 가능 `/tmp` tmpfs(`--tmpfs /tmp:rw,size=64m,mode=1777,noexec,nosuid,nodev`)를 연결해 실행 중인 `hololive-api`가 WAL 모드로 열어 둔 `templates.db`를 읽기 전용 마운트에서 검사할 때 `Read-only file system`으로 실패하던 문제를 고쳤습니다.
