# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

- PostgreSQL 진단이 현재 알림 워커의 선점 쿼리를 인식하고 실제 워커 SQL로 실행 계획을 만들도록 수정했습니다. 알림 보관 기간 정리는 한 연결에서 두 문장을 순서대로 실행합니다.
- 리뷰 번들 생성 시 파일마다 실행하던 해시 명령을 없애고 두 형식의 파일 선택과 검증 코드를 통합했습니다.
- Quadlet 설정 출처와 환경 변수를 한 번에 검사하고, 오사카 배포의 릴리스 수용·복구 및 systemd 검증 로직을 Python으로 분리했습니다. 중앙 호스트에 처음 반영할 때는 전체 동기화가 필요합니다.
- CI 및 리뷰 검증 코드를 Python과 SQL 파일로 분리하고, 테스트용 PostgreSQL과 Valkey의 인증서 발급 및 준비 확인 절차를 공통화했습니다.

## r1.2.67 - 2026-12-12

- 일정 포스터와 일정 변경 글을 수집할 때 FxTwitter가 HTTP 500을 반환하면 같은 페이지를 한 번 더 읽습니다. 각 수집 주기에 계정마다 한 번만 허용하며, 원래 페이지의 30초 제한을 유지합니다. 계속 실패해도 이미 읽은 글은 보존하고 다음 주기에 누락분을 다시 확인합니다.
- 발행된 직전 버전이 스쿼시 병합된 경우, 같은 트리의 선행 커밋을 검증하고 원래 태그로 릴리즈 노트를 생성합니다. 불완전하거나 모호한 비교 결과는 거절합니다.

## r1.2.66 - 2026-12-12

- iris-client-rs 0.3.3, iris-shared-workercontract 0.2.1, Tokio 1.54.2, aws-lc-rs 1.20.0을 적용했습니다. 수집 도구는 Node 26.15.0과 새 쿠키 처리 의존성을 사용합니다.
- 공지를 합칠 때 렌더링한 일정 변경 이력을 대조합니다. 후보를 다시 선택할 때는 최신 판정을 반영하고 이미 발송한 항목을 보호합니다.
- 답글이 포함된 페이지의 시간 범위는 보존하고 포스터와 일정 변경 판정에는 원글을 사용합니다.
- 빌드된 Nginx의 실제 버전을 확인하고, 배포가 중단되면 전환 단계에 맞춰 복구합니다.
- X 글 수집이 중단된 경우 공식 일정을 반영한 뒤에도 해당 멤버의 X 글은 보류합니다. 다음 수집이 완료되면 보류한 글을 처리합니다.
- 수집 도중 시작한 짧은 X Spaces 방송의 시작 알림이 누락되는 경우를 수정했습니다. 다음 조회 예약은 기존 간격을 유지합니다.
- 그룹 일정은 한 번에 두 명까지 조회하고 원래 구성원 순서대로 표시합니다. 조회에 실패하면 다음 그룹원이 남아 있어도 중단합니다.
- 포스터 후보와 변경 글을 수집할 때 마지막 페이지, 상한 도달, 반복 커서, 원천 오류를 같은 기준으로 구분합니다. 수집한 자료와 기존 지표 이름을 유지합니다.
- **rustls 0.23.49:** `rustls`를 0.23.49로 올리고 `Cargo.toml` 하한도 같은 판으로 맞췄습니다. 0.23.45부터 TLS 1.3 서버가 HelloRetryRequest 뒤 `pre_shared_key`가 빠진 두 번째 ClientHello를 거부하던 회귀(rustls/rustls#3520)가 이 판에서 고쳐졌습니다. 이 판부터 TLS 1.3 클라이언트는 키 공유를 `X25519MLKEM768`과 `SECP384R1`로 보내고(이전 `X25519MLKEM768`·`X25519`), 서버는 클라이언트가 지원하는 그룹 가운데 가장 안전한 것을 고릅니다. 0.23.49에서 프로세스 기본 provider를 암묵적으로 쓰는 `ClientConfig::builder()`·`ServerConfig::builder()`·`WebPkiClientVerifier::builder()`가 폐기 예정이 되어, PostgreSQL TLS, Holodex·provider HTTP 클라이언트와 시험에서 쓰던 aws-lc-rs provider와 기본 프로토콜 버전을 `builder_with_provider(...)`와 `with_safe_default_protocol_versions()`로 명시했습니다. provider와 프로토콜 버전 집합이 같아 동작은 그대로입니다. PostgreSQL TLS 설정은 프로토콜 버전 구성 실패를 `ConfigError::TlsProtocolUnavailable`로 돌려줍니다(aws-lc-rs 기본 provider에서는 일어나지 않음). Fallback delta: none.

## r1.2.65 - 2026-12-11

- **npm·Python 의존성 갱신:** po-sandbox `jsdom` 31.2.0(간접 `bcp-47`·`bcp-47-match` 3, `lru-cache` 11.6.0, `whatwg-url` 17.3.1), YouTube.js helper `@types/node` 26.6.12로 올렸습니다. mekpark-host 실험은 scikit-learn 1.10.0으로 올리고, 1.10에서 폐기 예정인 `LogisticRegression(C=…)`를 같은 결과를 내는 `alpha=1/C`로 바꿨습니다. 1.9.1과 비교해 holdout 지표·예측·fold·데이터셋이 같고, 직렬화된 모델 해시만 달라집니다. Fallback delta: none.

- **의존성 갱신과 h3 패닉 노출 제거:** `iris-shared-h3` 0.3.1, `iris-shared-healthprobe` 0.3.1, `iris-shared-sqlitedb` 0.3.0, `iris-client-rs` 0.3.2로 올리고 호환 범위 의존성을 갱신했습니다. 이전 `iris-shared-h3` 0.3.0은 h3 0.0.8을 써서, HTTP/3 서버에 인증 전 상대가 잘린 DATA 프레임과 FIN을 보내면 요청 태스크가 h3 단언으로 패닉했습니다(hyperium/h3#386). 이제 연결이 `H3_FRAME_ERROR`로 닫힙니다. h3 0.0.9로 iris-client 전송 future가 커져 alarm-worker의 `transmit`가 그 future를 `Box::pin`으로 힙에 둡니다(clippy `large_futures`, 전송 시도마다 할당 1회). `rusqlite` 0.44(`libsqlite3-sys` 0.41)로 번들 SQLite가 3.54.1에서 3.55.0으로 바뀝니다. `cpufeatures` 0.3.2가 새로 들인 빌드 스크립트(`rustc --print target-features`로 `OUT_DIR`에 매크로 생성)를 검토해 `deny.toml` 허용 목록에 버전을 고정해 넣었습니다. `AlarmDispatchClaim` 모델의 `seal.sha256`을 갱신했습니다(모델 동작에 닿는 변경 없음). Fallback delta: none.
