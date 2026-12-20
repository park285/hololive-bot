# 메시지 템플릿 게시와 복구

`hololive-api`가 SQLite 게시 이력과 워커용 파일을 관리합니다. 명령은 신뢰할 수 있는 운영자만 API와 같은 UID와 마운트에서 실행합니다. 아래 예시의 `hololive-api`는 배포한 API 바이너리입니다. 실제 승인된 변경에 고유한 작업 ID와 작업자 식별자를 사용하십시오.

| 위치 | 내용 | 접근 |
|---|---|---|
| `BOT_DURABLE_STORE_PATH`의 부모 디렉터리, 기본 배포 경로 `/app/bot-durable` | `templates.db`, 잠금 파일, WAL과 공유 메모리 | API 전용, 디렉터리 0700 |
| `HOLOLIVE_TEMPLATE_SNAPSHOT_DIR`, 기본값 `/app/template-snapshots` | `templates.snapshot.json` | API 쓰기, 워커 읽기 전용, 디렉터리 0750, 파일 0640 |

두 디렉터리는 호스트에서 각각 `/opt/hololive-bot/compose/bot-durable`, `/opt/hololive-bot/compose/template-snapshots`에 둡니다. 서로 겹치지 않는 로컬 경로를 사용합니다. 게시 파일은 원자적으로 교체하므로 워커에 디렉터리 전체를 마운트합니다. 파일에는 모든 채널의 원문이 들어 있습니다. 로그나 공개 경로에 복사하지 마십시오.

첫 실행 전에 두 디렉터리의 소유자가 `1000:1000`인지 확인합니다. SELinux 호스트에서는 스택의 `deploy/rhel-host-security/hololive-seoul.conf`에 있는 두 경로의 `container_file_t` 레이블을 확인합니다. 워커에는 게시 디렉터리만 읽기 전용으로 연결합니다. API와 워커의 게시 경로는 동일해야 합니다. API의 상태 DB 이름은 `templates.db`, `templates.db-wal`, `templates.db-shm`, `templates.db-journal`, `templates.db.lock`과 겹칠 수 없습니다. DB·보조 파일에 링크를 사용하지 마십시오. DB와 잠금 파일은 서비스 UID가 읽고 쓸 수 있어야 합니다.

## 최초 설치와 기존 PostgreSQL 이관

1. 적용할 버전의 PostgreSQL 마이그레이션을 완료하고 원본을 백업합니다. 기존 문구 수정을 중지하고 API의 기동을 보류합니다. 이미 이관한 호스트에서는 아래 초기화 명령을 반복하지 않습니다.
2. API의 PostgreSQL 접속 설정과 `hololive_runtime` 역할로 `hololive-api templates init`을 한 번 실행합니다. 읽기 전용 `REPEATABLE READ` 트랜잭션 하나가 `notification_templates`와 `message_strings`를 함께 읽습니다. PostgreSQL 행과 마이그레이션 이력은 보존됩니다.
3. `hololive-api templates status`에서 저장 순번과 적용 순번이 1인지 확인합니다. `hololive-api templates check`와 `alarm-worker --check-templates`를 실행합니다. 게시 파일의 `generation`과 `bundle.contract_id`도 대조합니다. 검증된 모든 기본 문구와 채널별 원문을 확인한 뒤 API와 워커를 기동합니다. 워커는 유효한 게시 파일이 있어야 시작할 수 있습니다.

초기화는 기존 SQLite 파일을 덮어쓰지 않습니다. 알 수 없는 키, 잘못된 변수, 누락된 기본 서식이나 빈 단문이 있으면 원본과 [문구 명세](../architecture/MESSAGE_STYLE_GUIDE.md)를 대조하십시오. 채널별로 한쪽 서식만 수정했던 행도 그대로 이관합니다. 해당 채널에 없는 서식은 같은 서식의 전역, 기본 순으로 선택합니다.

이관 전후를 대조할 때는 PostgreSQL 백업에서 기존 [단건 선택](../../../hololive/hololive-store/src/template/queries/resolve.sql)이나 [일괄 선택](../../../hololive/hololive-store/src/template/queries/resolve_batch.sql)에 키·채널 ID·서식을 순서대로 바인딩합니다. 일괄 선택에는 길이가 같은 배열 세 개를 사용합니다. 반환한 채널 ID가 비어 있으면 첫 게시본의 `base`와, 값이 있으면 해당 `channel`과 비교합니다. [기존 단문](../../../hololive/hololive-alarm-youtube/src/youtube/engine/queries/message_strings.sql)의 `namespace/key`와 `value`는 각각 게시본의 `key.name`과 `body`에 대응합니다. 이 세 쿼리는 이관 대조용입니다.

## 기동 전 검사

`hololive-api templates check`는 SQLite 이관 이력과 현재 게시본을 읽고, JSON의 버전·순번·정렬된 전체 항목과 비교합니다. API가 실행 중이면 WAL을 포함해 읽습니다. API를 종료한 뒤 보조 파일이 남아 있으면 먼저 승인된 사본에서 복구를 확인하십시오. `alarm-worker --check-templates`는 워커가 읽는 파일의 계약과 단문 서식·범위를 검사합니다. 두 명령은 원본을 바꾸지 않습니다.

Quadlet 배포는 기존 프로세스를 중지하기 전에 후보 이미지로 검사합니다. 워커만 교체해도 지정한 API 이미지와 API의 볼륨으로 SQLite와 공개 파일을 대조합니다. API에는 쓰기 가능한 전용 저장소, 두 서비스에는 같은 게시 디렉터리가 필요합니다. 상위 디렉터리나 내부 파일에 다른 마운트를 겹치지 마십시오. `PodmanArgs`로 별도 마운트를 추가하면 검사가 중단됩니다. 검사 컨테이너에서는 해당 경로를 읽기 전용으로 연결합니다.

## 편집과 배포

API를 정상 종료하여 SQLite와 게시 디렉터리의 잠금을 해제합니다. 워커는 현재 게시본으로 계속 실행할 수 있습니다. 예시는 순번 1에서 시작합니다.

```sh
hololive-api templates status
printf '%s' '{{ member_name|displayline|mdsafe }} 새 영상 {{ title|displayline|truncate(64)|mdsafe }} {{ url }}' > /tmp/video.txt
hololive-api templates set 1 t-01 operator '채널별 영상 알림' OUTBOX_VIDEO plain /tmp/video.txt UCexample
hololive-api templates operation t-01
hololive-api templates rollback 2 t-02 operator '첫 게시본 복원' 1
```

- `set`은 기준 순번, 작업 ID, 작업자, 사유, 키, 서식, UTF-8 파일과 선택적 채널 ID를 받습니다. 파일의 끝 줄바꿈을 보존합니다. 채널 ID를 생략하면 전역을 편집합니다. 단문은 `misc/vtuber_fallback`처럼 네임스페이스를 포함하고 `plain`을 지정합니다. 단문에는 채널 ID를 지정할 수 없습니다. 채널 ID 앞뒤에 공백이 있으면 거부합니다. 프로필 등 대상이 한 채널로 정해지는 응답은 그 채널의 재정의를 우선합니다. 여러 채널의 결과를 함께 표시하면 전역 또는 기본 문구를 선택합니다. 도움말처럼 채널을 지정할 수 없는 명령의 기존 채널 행은 이관 때 보존하되 새로 추가하거나 수정할 수 없습니다.
- 여러 키나 두 서식을 함께 바꿀 때는 `hololive-api templates publish BASE ID ACTOR REASON FILE`을 사용합니다. 게시 파일에서 `bundle` 객체만 비공개 편집본으로 복사한 뒤 새 `id`를 부여합니다. `contract_id`, `defaults_ref`와 편집하지 않는 행은 보존합니다. `entries`의 각 행은 `key`의 `name`·`locale`·`variant`, `scope`, `body`로 구성됩니다. 범위는 `"base"`, `"global"`, `{"channel":"UCexample"}` 중 하나입니다. 재정의를 해제할 때는 해당 행만 빼고 게시합니다.
- `plain`과 `richtext`의 기본값은 각각 필수입니다. MiniJinja 원문과 출력은 각각 64 KiB, 단문 원문은 16 KiB 이내여야 합니다. 단문은 중괄호를 문자 그대로 보존하며 `%s`와 `%d` 순서를 검사합니다.
- 게시 파일은 JSON 인코딩 후 64 MiB 이내여야 합니다. 초기 이관과 편집 때 이스케이프 문자와 향후 롤백에 필요한 최대 순번 길이까지 계산합니다. 한도를 넘으면 저장 전에 거절합니다.
- 게시·롤백 응답에서 `stored_generation`, `applied_generation`, `exported_generation`을 대조합니다. 응답의 `generation`과 `operation_id`는 해당 작업이 처음 기록된 시점을 나타냅니다. 같은 작업을 롤백 후 다시 요청하면 최초 영수증과 현재 저장 순번이 다를 수 있습니다. `status`만 실행하면 게시기를 연결하지 않으므로 `exported_generation`은 `null`입니다. API 재기동 후 새 문구를 확인합니다. 워커는 30초 간격으로 게시 파일을 대조합니다. `hololive_template_generation`과 `hololive_template_refresh_failures_total`로 반영 여부와 오류를 확인합니다. 한 발송 묶음 안에서는 같은 게시본을 사용합니다.

## 오류와 복구

- 초기화가 중단되면 API의 쓰기를 멈추고 `templates.db`와 모든 보조 파일을 서비스 전용 디렉터리(0700)에 보존합니다. 쓰기 가능한 별도 사본에서 `templates status`와 `templates operation postgres-initial`로 첫 게시 여부를 확인합니다. 이미 게시된 DB는 원본 PostgreSQL에서 다시 초기화하지 마십시오. 이력을 읽지 못하면 검증한 백업부터 복구합니다. 첫 설치 중 게시가 없었음을 확인한 경우에만 빈 경로와 보존한 PostgreSQL 원본으로 초기화합니다.

- 기준 순번이 달라졌으면 최신 게시본과 변경 내용을 대조하고 새 작업 ID를 사용합니다. 결과가 불확실하면 `templates operation ID`로 먼저 확인합니다. 같은 ID는 같은 요청에만 사용할 수 있습니다.
- SQLite 커밋 이후 파일 게시가 실패해도 이력은 유지됩니다. 잠금, 마운트, 여유 공간과 기존 게시 파일의 순번을 점검하고 `hololive-api templates export`로 현재 게시본을 다시 내보냅니다. 손상된 파일이나 더 높은 순번이 보이면 두 저장본의 출처부터 확인하십시오. SQLite가 최신임을 확인한 뒤 손상된 게시 파일을 비공개 별도 경로에 보존하고 빈 게시 경로에 `templates export`한 뒤 양쪽 검사를 반복합니다. 워커는 낮은 순번, 동일 순번의 다른 내용, 손상된 파일을 거부하고 마지막 정상본을 유지합니다.
- `rollback`은 과거 묶음을 다시 검증하여 새 순번을 추가합니다. 저장된 발송 요청의 본문과 ID는 유지합니다. SQLite 백업 API를 사용하거나 프로세스를 닫고 남은 WAL까지 보존하십시오. 게시 파일 하나로 이전 이력을 복구할 수 없습니다. 이력 보존에 필요한 공간을 별도로 관리합니다.
