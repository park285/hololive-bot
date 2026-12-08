# 지금 하는 방송과 다음 일정 찾기

방송 중인 채널을 찾거나 특정 멤버가 언제 방송할지 확인한다.

## 하위 기능

라이브·예정 목록, 멤버 필터, 전체·표시 개수, 멤버별 기간 일정, 관리자 조직별 목록을 구분한다. 일정 조회와 [이미지 포스터](posters.md)는 다른 경로다.

## 사용자 경로

- `!라이브` (`live`, `방송중`, `생방송`), `!예정` (`upcoming`)에 멤버 이름을 줄 수 있다. `!예정 전체`와 숫자 제한은 `hololive/hololive-api/src/bot/messaging/stream.rs`에서 해석한다.
- `!일정 미코 7`, `!일정 미코 3일`, `!schedule 미코`, `!멤버 미코`, `!member 미코`: 마지막 단어가 정수(뒤에 `일`을 붙여도 된다)일 때만 일수로 읽고, 나머지 단어는 모두 멤버 이름이다(`!일정 FLOW GLOW 3`). 일수는 기본 7일이고, 0 이하이면 7일, 30을 넘으면 30일로 맞춘다. 별칭이나 부분 일치가 여러 멤버와 겹치면 Hololive 소속이 하나뿐일 때만 그 멤버를 고르고, 아니면 후보를 최대 10명까지 안내한다. 영문 이름 전체가 여러 멤버와 같으면 소속(`(Hololive)` 등)을 적지 않는 한 후보를 안내한다. 인자 없는 `!멤버`는 프로필 조회로 넘어간다.
- Console → H3 `GET /api/holo/streams/live`, `GET /api/holo/streams/upcoming` (`org` 선택). 관리자 API와 bot의 데이터 조합·표시는 같지 않을 수 있다.

## Rust 핸들러 테스트로 구동

```bash
cargo test -p hololive-api --lib -- bot::handlers::tests::live::live_sends_text_with_collabs_for_all_group_and_member bot::handlers::tests::schedule::schedule_covers_single_member_empty_group_and_multichunk_group
cargo test -p hololive-api --lib -- admin::api::tests::streams::partial_org_results_answer_like_go_without_a_partial_body
```

첫 명령은 주입된 방송·일정으로 메시지 내용을 확인한다. 두 번째는 조직 전체 조회에서 일부 실패를 정상적인 전체 목록으로 돌려주지 않는지 본다.

## 함정

런타임에는 Holodex·공식 일정 응답 데이터가 없다. 실제 방송이 없다는 결론을 빈 응답이나 네트워크 오류에서 도출하지 않는다. [수집 리스 모델](../../verification/tla/CollectionJobLease/COVERAGE.md#상태도)은 슬롯 소유권만 다루며 표시된 시간의 정확성은 보장하지 않는다.
