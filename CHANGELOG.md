# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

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

## r1.2.64 - 2026-12-11

- **Holodex mentions로 콜라보 게스트를 일정 변경 감지에 반영함:** 공식 일정 출연 감지는 공식 일정(`hololive_official`)의 출연자 목록만 봤습니다. 그래서 공식 일정이 출연자를 적지 않은 콜라보는 게스트 멤버의 일정에 반영되지 않았습니다. 예를 들어 2026-12-11 18:00 JST 라덴 채널의 `f3YUur8iiP0`(제목에 `儒烏風亭らでん/宙科そぴあ`)은 공식 일정 카드에 라덴만 있었습니다. 이제 Holodex collector가 `/live` 요청에 `include=mentions`를 붙입니다. mentions 가운데 감시 채널 명단에 든 채널 ID만, 여는 채널을 빼고 정렬해 32개까지 holodex 일정 행의 `collabo_talent_names`에 담습니다. 공식 일정 출연 후보 조회와 공식 일정 블록은 공식 일정 출연자와 Holodex 채널 ID를 합쳐 보고, `With` 줄에는 같은 멤버를 한 번만 일본어 이름으로 적습니다. 2026-12-11 `/live` 실측 45건에서 mentions가 붙은 방송은 15건입니다. 그 가운데 공식 일정에 출연자가 적힌 5건은 Holodex 태그가 공식 출연자를 모두 담았고, 1건은 공식 채널(`hololive English`) 태그가 더 붙었습니다. 공식·유닛 채널도 `members`에 있어 감시 명단에 들면 함께 담기며, 일정 포스터 대상이 아니므로 `With` 줄에만 이름으로 보입니다. 응답은 약 28KB에서 40KB로 늘고 요청 수는 같습니다. 알림의 `콜라보:` 표시는 그대로 공식 일정만 씁니다. X 글이 링크한 방송에 붙이는 공식 일정 블록도 같은 조회를 쓰므로, 배포 뒤 Holodex 출연자가 처음 채워진 주기에 이미 수집한 글 가운데 블록이 새로 붙거나 `With` 줄이 길어지는 글이 다시 판정됩니다(프로세스가 다시 뜨거나 글을 다시 읽을 때). 옛 collector가 같은 영상을 다시 수집하면 holodex 행의 출연자를 빈 목록으로 덮으므로, `holodex_schedule`을 맡을 수 있는 collector를 모두 이 버전으로 올려야 합니다. hololive-api는 collector보다 먼저 배포해도 됩니다. Fallback delta: none.
- **projection refresh의 배타 대기를 2초로 묶고 collector 풀 상한을 5로 내림:** API의 projection refresh는 guard 배타 잠금을 refresh 시한(기본 10초)까지 기다렸습니다. 기다리는 배타 요청 뒤에는 collector의 공유 요청이 모두 줄을 서므로, 공유 잠금을 쥔 collector 연결 하나가 tailnet 단절로 멈추면 네 collector가 함께 멈췄습니다(2026-12-10 09:10·16:02 UTC, 각 4초 남짓). 이제 refresh transaction은 `lock_timeout` 2초 안에 guard를 잡지 못하면 `55P03`으로 rollback하고 다음 주기(기본 5초)에 다시 시도합니다. 지난 7일 동안 배타 대기가 2초를 넘은 것은 12번입니다. 이때 refresh가 한 번 실패하고 `youtube plane projection refresh failed` 오류 로그가 남지만, projection validity(기본 1시간) 안이라 수집은 계속됩니다. 같은 단절에서 collector는 멈춘 연결을 버리고 새로 열었고, 서버에 남은 옛 연결과 겹쳐 역할 연결 한도(7)를 넘었습니다. collector a~d의 풀 상한을 6에서 5로 내려 한도까지 여유를 2개로 늘립니다(`postgres-capacity-policy.tsv`, collector-b·c·d unit). 지난 7일 collector별 실제 사용 중(active·idle in transaction) 연결은 최대 3~4개, 열린 연결의 99백분위는 5개였습니다. Fallback delta: none.
- **collector a·d 교체 도구가 풀 상한 5와 Vault 관문 drop-in을 받아들임:** Osaka a 배포는 host env가 이전 release와 `STACK_WORKER_PROFILE_FILE` 줄만 달라야 해서, 풀 상한을 6에서 5로 바꾼 env를 이전 release 고정 검사에서 거부했습니다. 이제 `POSTGRES_POOL_MAX_CONNS=6`에서 `5`로 바뀐 줄만 허용합니다. 2026-12-10 Key Vault 관문이 설치한 `50-iris-vault-gate.conf`는 d 교체에서 불명 Quadlet drop-in으로 거부됐고(main #1041로 해결), a 수용 단계에서는 collector의 `ExecCondition`이 permanent drop-in 수 × `test` 두 줄과 같아야 해서 관문의 `/bin/sh` 줄 때문에 실패했습니다. 수용 검사는 이제 drop-in 순서대로 관문 drop-in에는 관문 명령 한 줄, permanent drop-in에는 `test` 두 줄을 기대합니다. Fallback delta: none.
