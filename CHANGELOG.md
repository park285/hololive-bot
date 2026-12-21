# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- 달력과 일정표가 같은 썸네일을 동시에 불러올 때 한 번만 내려받고 디코딩합니다. 대기 기한은 요청마다 따로 적용합니다. 마지막 대기자가 취소하면 큐에 남은 디코딩을 건너뜁니다. 이후 같은 사진을 미리 불러와도 취소된 요청의 우선순위를 물려받지 않습니다.
- 사진 원본과 완성 이미지의 캐시 크기, 용량과 개수 제한으로 밀려난 항목 수를 함께 갱신합니다. 기존 지표 이름과 라벨은 그대로입니다.

## r1.2.91 - 2026-12-21

- 채팅 명령 라우터가 명령 17개를 포괄 분기 없는 한 `match`에서 각 핸들러로 연결합니다. 그룹별 하위 분배 함수 네 개와 `unreachable!` 분기를 지워 새 명령의 처리 누락을 컴파일러가 검출합니다. 응답과 오류 처리는 같습니다.
- `libc` 0.2.192와 Rust 빌드 단계 이미지 다이제스트 갱신(#1090)을 함께 반영했습니다. 이번 배포는 `hololive-api`만 교체합니다.

## r1.2.90 - 2026-12-20

- `worker-profile-pair.py`의 `hololive-api templates check` 사전 검사 컨테이너에 비공개 쓰기 가능 `/tmp` tmpfs(`--tmpfs /tmp:rw,size=64m,mode=1777,noexec,nosuid,nodev`)를 연결해 실행 중인 `hololive-api`가 WAL 모드로 열어 둔 `templates.db`를 읽기 전용 마운트에서 검사할 때 `Read-only file system`으로 실패하던 문제를 고쳤습니다.

## r1.2.89 - 2026-12-20

- 메시지 템플릿 저장소를 PostgreSQL에서 SQLite(`templates.db`)와 읽기 전용 워커 스냅샷(`templates.snapshot.json`) 구조로 전환하고, `hololive-api templates` 관리 명령·읽기 전용 배포 전 검사·라이브 WAL 무결성 사본 조회를 추가했습니다.
- 기능별 라이브러리 27개를 `crates/`로 옮겨 의존성 그래프 팬아웃을 줄였습니다. Holodex와 Valkey가 공유하는 캐시와 호출 제한 인터페이스를 `hololive-shared`에 두어 Valkey가 Holodex 구현에 의존하지 않습니다. 기존 패키지명과 실행 파일 경로는 유지했습니다.
- durable reply handoff 재조정 루프의 부분 배치 자동 보충과 정산 오류 시 작업 기록 보존을 고치고, 알림 묶음 발송·일정 포스터 검증·YouTube/Holodex/Valkey 런타임 핫패스를 정리했습니다.
- `iris-client-rs 0.3.6`, `iris-shared-h3 0.3.4`, `iris-shared-healthprobe 0.3.4`, `iris-shared-templates 0.1.0`, `iris-shared-templates-sqlite 0.1.0` 등 워크스페이스 의존성을 게시된 crates.io 버전으로 갱신했습니다.
