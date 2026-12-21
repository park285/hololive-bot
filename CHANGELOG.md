# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- 채팅 명령 라우터가 명령 17개를 포괄 분기 없는 한 `match`에서 각 핸들러로 연결합니다. 그룹별 하위 분배 함수 네 개와 `unreachable!` 분기를 지워 새 명령의 처리 누락을 컴파일러가 검출합니다. 응답과 오류 처리는 같습니다.

## r1.2.90 - 2026-12-20

- `worker-profile-pair.py`의 `hololive-api templates check` 사전 검사 컨테이너에 비공개 쓰기 가능 `/tmp` tmpfs(`--tmpfs /tmp:rw,size=64m,mode=1777,noexec,nosuid,nodev`)를 연결해 실행 중인 `hololive-api`가 WAL 모드로 열어 둔 `templates.db`를 읽기 전용 마운트에서 검사할 때 `Read-only file system`으로 실패하던 문제를 고쳤습니다.

## r1.2.89 - 2026-12-20

- 메시지 템플릿 저장소를 PostgreSQL에서 SQLite(`templates.db`)와 읽기 전용 워커 스냅샷(`templates.snapshot.json`) 구조로 전환하고, `hololive-api templates` 관리 명령·읽기 전용 배포 전 검사·라이브 WAL 무결성 사본 조회를 추가했습니다.
- 기능별 라이브러리 27개를 `crates/`로 옮겨 의존성 그래프 팬아웃을 줄였습니다. Holodex와 Valkey가 공유하는 캐시와 호출 제한 인터페이스를 `hololive-shared`에 두어 Valkey가 Holodex 구현에 의존하지 않습니다. 기존 패키지명과 실행 파일 경로는 유지했습니다.
- durable reply handoff 재조정 루프의 부분 배치 자동 보충과 정산 오류 시 작업 기록 보존을 고치고, 알림 묶음 발송·일정 포스터 검증·YouTube/Holodex/Valkey 런타임 핫패스를 정리했습니다.
- `iris-client-rs 0.3.6`, `iris-shared-h3 0.3.4`, `iris-shared-healthprobe 0.3.4`, `iris-shared-templates 0.1.0`, `iris-shared-templates-sqlite 0.1.0` 등 워크스페이스 의존성을 게시된 crates.io 버전으로 갱신했습니다.

## r1.2.88 - 2026-12-19

- 일정 포스터 자동 검토 기간 판독 모델(`PERIOD_MODEL`)과 변경 감지 대응 단계(`translation.rows.match`) 기본 모델을 `gemini-helium`으로 바꿉니다.
- `hololive-api`의 YouTube plane(`src/youtube`)을 새 워크스페이스 크레이트 `hololive/hololive-youtube`로 분리했습니다. 실행 동작, 바이너리와 이미지 구성은 같습니다. 1줄 수정 뒤 `hololive-api`의 `clippy --all-targets`는 17.3~18.1초에서 11.4~11.8초로 줄었고, YouTube plane만 고칠 때는 새 크레이트만 검증해 5.4~5.6초에 끝납니다. YouTube plane 시험은 `cargo test -p hololive-youtube`로 실행합니다.
- `hololive-api`의 admin plane(`src/admin`)을 새 크레이트 `hololive/hololive-admin`으로, admin·bot plane이 함께 쓰던 ACL·알람 HTTP client·Gemini 판정 client·외부 요청 차단·준비 상태 검사·일정 포스터 저장소를 `hololive/hololive-api-shared`로 분리했습니다. 실행 동작, 바이너리와 이미지 구성은 같습니다. admin plane 시험은 `cargo test -p hololive-admin`, 공용 코드 시험은 `cargo test -p hololive-api-shared`로 실행합니다.
- bot plane의 명령 처리·답장 문구·이미지 렌더링을 새 크레이트 `hololive/hololive-bot-commands`로, bot durable 저장소와 운영 명령을 `hololive/hololive-bot-durability`로, 알람 워커의 YouTube 발송을 `hololive/hololive-alarm-youtube`로 분리했습니다. 실행 동작, 바이너리와 이미지 구성은 같습니다. 각 시험은 `cargo test -p <크레이트 이름>`으로 실행합니다.
- admin plane의 일정 포스터 수집·행 추출·변경 감지를 새 크레이트 `hololive/hololive-schedule-poster`로 분리했습니다. 실행 동작, 바이너리와 이미지 구성은 같습니다. 이번 분리를 모두 마친 뒤 1줄 수정의 `clippy --workspace --all-targets`는 17.3~18.0초에서 7.2~8.3초로 줄었고, `hololive-api` 바이너리는 5.1% 커졌습니다.
- 공용 크레이트 `hololive-shared`에서 계약과 YouTube 값 타입을 `hololive/hololive-model`로, DB 연결·마이그레이션을 `hololive/hololive-db`로, Iris 발송·카카오 방·멤버·템플릿 저장소를 `hololive/hololive-store`로, Holodex client를 `hololive/hololive-holodex`로, Valkey client를 `hololive/hololive-valkey`로, 지표 노출·HTTP 서버·준비 상태 검사를 `hololive/hololive-http`로 분리했습니다. YouTube plane은 `hololive-youtube-canonical`·`hololive-youtube-reconcile`·`hololive-youtube-observation`·`hololive-youtube-projection`으로, 렌더링은 `hololive-render-calendar`·`hololive-render-schedule`로, collector는 `hololive-collector-core`·`hololive-collector-youtubejs`·`hololive-collector-providers`·`hololive-collector-lease`로, 알람 워커는 `hololive-alarm-core`·`hololive-alarm-dispatch`·`hololive-alarm-checker`·`hololive-alarm-sources`로 더 나눴습니다. 실행 동작, 바이너리와 이미지 구성은 같습니다. 렌더링 벤치마크는 `cargo bench -p hololive-render-calendar`와 `cargo bench -p hololive-render-schedule`로 실행합니다.
- 달력·일정표 사진 변환 오류(`PhotoError`)를 크기 0, 해상도 한도 초과, 바이트 길이 불일치로 나눴습니다. 전에는 한도를 넘는 사진도 길이 불일치로 보고해 `photo has 1638400 bytes, want 1638400`처럼 두 값이 같은 오류가 나올 수 있었습니다. 렌더링 결과와 캐시 키는 그대로입니다.
- 릴리스 전 PostgreSQL 실행 계획 점검(`scripts/runtime/pg-hotpath-explain-snapshot.sh`)이 옮겨진 알람 발송·YouTube outbox 점유 SQL을 찾지 못해 입력 확인 단계에서 항상 종료 코드 2로 끝나던 문제를 고쳤습니다. YouTube outbox 경로는 이번 분리 전부터 맞지 않았습니다. `--print-sql`이 모든 입력과 조각을 해석하는지 스크립트 시험으로 확인합니다.
