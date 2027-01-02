# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

## r1.2.116 - 2027-01-02

- 이번 배포는 중앙 API와 수집기 a~d, PO 발급기를 1.2.104로, 알림 워커를 1.0.46으로 교체합니다. DB 스키마와 게시된 메시지 문구는 바뀌지 않습니다.
- r1.2.115에 소스만 반영한 X 수집기의 대기 시각과 인용 글 경고, 유튜브 관측의 되돌리기 실패 기록이 이번 배포로 수집기에 적용됩니다.
- 공용 로그 크레이트 `iris-shared-logging` 0.4.1을 받습니다. 로그 파일을 쓰고 회전할 때 공유 잠금을 걸고, 파일을 열지 못해 잠그지 못하면 이름을 바꾸지 않고 다음 기록에서 다시 시도합니다. 쓰기 권한이 없는 파일은 전처럼 옮깁니다. Fallback delta: none.
- 공용 템플릿 크레이트 `iris-shared-templates-sqlite` 0.1.3을 받습니다. 첫 게시의 커밋 결과를 알 수 없거나 다른 작업과 충돌하면 템플릿 DB 파일을 지우지 않고, 실패한 파일을 정리하지 못하면 경고를 남깁니다. Fallback delta: none.

## r1.2.115 - 2027-01-02

- 이번 배포는 중앙 API만 1.2.103으로 교체합니다. 알림 워커와 수집기, PO 발급기, DB 스키마와 게시된 메시지 문구는 바뀌지 않습니다(아래 X 수집기·유튜브 관측 항목은 소스 반영분이며 해당 서비스 다음 배포에 적용됩니다).
- 일정 변경 감지의 대응 스키마(`MatchItem`)에 `date` 형식·`row` 최솟값·`detail_kind` 열거형과 인지 순서 `propertyOrdering`을 도입하고, 비-내용 변경·복수 공식 블록·인용 출처까지 일관되게 걸러 불필요한 재번역과 오탐을 줄입니다.
- 변경 감지 프롬프트의 최상위 XML 경계 태그(`<current_schedule>`, `<updated_schedule>`, `<post>`) 전체를 이스케이프하고, 휴방 외 행의 `title_ko` 보존(관리자 윤문 보존)·공식 일정 용어 정합성·릴레이 방송 외부 호스트 판별을 보강합니다.
- 일정표 행 번역 프롬프트(`prompts/translate.txt`)를 정적 프리픽스(기본 지시문·이름표·`glossary`·편집자 메모)와 동적 테일로 재배치해 Vertex 암묵적 컨텍스트 캐시 히트를 확보하고, `Schedule poster model usage` 로그에 `cached_tokens`(`cachedContentTokenCount`) 누적을 기록합니다.
- `translation.rows.translate.thinking_level` 기본값을 `MEDIUM`에서 `LOW`로 낮추고, Gemini 4 계열(`gemini-helium`, `gemini-4-*`) Vertex 요청에서 `temperature` 직렬화를 생략합니다(기존 설정 키는 하위 호환을 위해 허용하며 경고 로그를 남깁니다).
- Iris 연동 SDK를 Git 커밋이 아니라 crates.io에 게시된 `iris-client-rs` 0.5.0으로 고정합니다. 게시본의 소스는 이전 고정 커밋과 같아 동작은 바뀌지 않습니다. Fallback delta: none.
- 공통 LLM 크레이트 `iris-shared-llm`을 저장소 안의 사본 대신 crates.io에 게시된 0.1.0으로 받습니다. 소스는 사본과 같아 동작은 바뀌지 않습니다. Fallback delta: none.
- X 수집기는 X가 알려준 대기 시각과 자체 요청 상한이 겹치면 더 늦은 시각까지 기다립니다. 전에는 자체 상한의 시각이 X의 시각을 덮어써 일찍 다시 요청할 수 있었습니다. 첫 페이지가 비어 수집을 멈출 때도 응답에 적힌 한도를 지킵니다. Fallback delta: none.
- X 게시물의 인용 글을 해석하지 못하면 게시물 번호와 원인을 경고로 남깁니다. 게시물은 전처럼 인용 없이 저장합니다.
- 유튜브 관측, 대상 목록 갱신, 일정 포스터의 DB 트랜잭션을 되돌리지 못하면 오류로 남깁니다.

## r1.2.114 - 2027-01-02

- 이번 배포는 중앙 API만 1.2.102로 교체합니다. 알림 워커와 수집기, PO 발급기, DB 스키마와 게시된 메시지 문구, 모델 프롬프트·스키마는 바뀌지 않습니다.
- 일정 포스터 공식 일정 출연(`official_guest`)의 다중 시점(Multi-POV) 합방을 클러스터로 묶어 앵커를 단일화합니다. 뒤늦게 도착한 타 멤버 시점이나 본인 대기실, 제목·표기 정규화 차이는 새 알림과 모델 재호출 없이 단일 트랜잭션(`sync_stream_anchors`)으로 본문·`with_ko`·`place_ko`·`source_text`와 캐시 갱신 시각만 제자리 반영하며, 관리자 수동 편집(`edited_at IS NOT NULL`)과 `revoked` 앵커는 보존합니다.
- 공식 일정 출연 글은 DB 필터와 참석 확정(`youtube_confirmed_collabs`)을 거친 입력이므로 판별(`change_decision`)을 생략하고 바로 `relevant`로 기록하며, 명백한 신규·자리표시자·기존 일치 일정은 결정론적 Fast-path로 처리합니다.
- 공식 일정 조회(`official_streams`)와 본인 예정 방송 조회(`target_upcoming_streams`)에서 프리미어·쇼츠·프리챗·비공개·방송 전 취소 영상을 제외하고, 일정 변경 알림(`should_notify`)은 핵심 한국어 필드가 실제로 달라진 경우에만 발송합니다.
