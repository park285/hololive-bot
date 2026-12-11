# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

## r1.2.65 - 2026-12-11

- **npm·Python 의존성 갱신:** po-sandbox `jsdom` 31.2.0(간접 `bcp-47`·`bcp-47-match` 3, `lru-cache` 11.6.0, `whatwg-url` 17.3.1), YouTube.js helper `@types/node` 26.6.12로 올렸습니다. mekpark-host 실험은 scikit-learn 1.10.0으로 올리고, 1.10에서 폐기 예정인 `LogisticRegression(C=…)`를 같은 결과를 내는 `alpha=1/C`로 바꿨습니다. 1.9.1과 비교해 holdout 지표·예측·fold·데이터셋이 같고, 직렬화된 모델 해시만 달라집니다. Fallback delta: none.

- **의존성 갱신과 h3 패닉 노출 제거:** `iris-shared-h3` 0.3.1, `iris-shared-healthprobe` 0.3.1, `iris-shared-sqlitedb` 0.3.0, `iris-client-rs` 0.3.2로 올리고 호환 범위 의존성을 갱신했습니다. 이전 `iris-shared-h3` 0.3.0은 h3 0.0.8을 써서, HTTP/3 서버에 인증 전 상대가 잘린 DATA 프레임과 FIN을 보내면 요청 태스크가 h3 단언으로 패닉했습니다(hyperium/h3#386). 이제 연결이 `H3_FRAME_ERROR`로 닫힙니다. h3 0.0.9로 iris-client 전송 future가 커져 alarm-worker의 `transmit`가 그 future를 `Box::pin`으로 힙에 둡니다(clippy `large_futures`, 전송 시도마다 할당 1회). `rusqlite` 0.44(`libsqlite3-sys` 0.41)로 번들 SQLite가 3.54.1에서 3.55.0으로 바뀝니다. `cpufeatures` 0.3.2가 새로 들인 빌드 스크립트(`rustc --print target-features`로 `OUT_DIR`에 매크로 생성)를 검토해 `deny.toml` 허용 목록에 버전을 고정해 넣었습니다. `AlarmDispatchClaim` 모델의 `seal.sha256`을 갱신했습니다(모델 동작에 닿는 변경 없음). Fallback delta: none.

## r1.2.64 - 2026-12-11

- **Holodex mentions로 콜라보 게스트를 일정 변경 감지에 반영함:** 공식 일정 출연 감지는 공식 일정(`hololive_official`)의 출연자 목록만 봤습니다. 그래서 공식 일정이 출연자를 적지 않은 콜라보는 게스트 멤버의 일정에 반영되지 않았습니다. 예를 들어 2026-12-11 18:00 JST 라덴 채널의 `f3YUur8iiP0`(제목에 `儒烏風亭らでん/宙科そぴあ`)은 공식 일정 카드에 라덴만 있었습니다. 이제 Holodex collector가 `/live` 요청에 `include=mentions`를 붙입니다. mentions 가운데 감시 채널 명단에 든 채널 ID만, 여는 채널을 빼고 정렬해 32개까지 holodex 일정 행의 `collabo_talent_names`에 담습니다. 공식 일정 출연 후보 조회와 공식 일정 블록은 공식 일정 출연자와 Holodex 채널 ID를 합쳐 보고, `With` 줄에는 같은 멤버를 한 번만 일본어 이름으로 적습니다. 2026-12-11 `/live` 실측 45건에서 mentions가 붙은 방송은 15건입니다. 그 가운데 공식 일정에 출연자가 적힌 5건은 Holodex 태그가 공식 출연자를 모두 담았고, 1건은 공식 채널(`hololive English`) 태그가 더 붙었습니다. 공식·유닛 채널도 `members`에 있어 감시 명단에 들면 함께 담기며, 일정 포스터 대상이 아니므로 `With` 줄에만 이름으로 보입니다. 응답은 약 28KB에서 40KB로 늘고 요청 수는 같습니다. 알림의 `콜라보:` 표시는 그대로 공식 일정만 씁니다. X 글이 링크한 방송에 붙이는 공식 일정 블록도 같은 조회를 쓰므로, 배포 뒤 Holodex 출연자가 처음 채워진 주기에 이미 수집한 글 가운데 블록이 새로 붙거나 `With` 줄이 길어지는 글이 다시 판정됩니다(프로세스가 다시 뜨거나 글을 다시 읽을 때). 옛 collector가 같은 영상을 다시 수집하면 holodex 행의 출연자를 빈 목록으로 덮으므로, `holodex_schedule`을 맡을 수 있는 collector를 모두 이 버전으로 올려야 합니다. hololive-api는 collector보다 먼저 배포해도 됩니다. Fallback delta: none.
- **projection refresh의 배타 대기를 2초로 묶고 collector 풀 상한을 5로 내림:** API의 projection refresh는 guard 배타 잠금을 refresh 시한(기본 10초)까지 기다렸습니다. 기다리는 배타 요청 뒤에는 collector의 공유 요청이 모두 줄을 서므로, 공유 잠금을 쥔 collector 연결 하나가 tailnet 단절로 멈추면 네 collector가 함께 멈췄습니다(2026-12-10 09:10·16:02 UTC, 각 4초 남짓). 이제 refresh transaction은 `lock_timeout` 2초 안에 guard를 잡지 못하면 `55P03`으로 rollback하고 다음 주기(기본 5초)에 다시 시도합니다. 지난 7일 동안 배타 대기가 2초를 넘은 것은 12번입니다. 이때 refresh가 한 번 실패하고 `youtube plane projection refresh failed` 오류 로그가 남지만, projection validity(기본 1시간) 안이라 수집은 계속됩니다. 같은 단절에서 collector는 멈춘 연결을 버리고 새로 열었고, 서버에 남은 옛 연결과 겹쳐 역할 연결 한도(7)를 넘었습니다. collector a~d의 풀 상한을 6에서 5로 내려 한도까지 여유를 2개로 늘립니다(`postgres-capacity-policy.tsv`, collector-b·c·d unit). 지난 7일 collector별 실제 사용 중(active·idle in transaction) 연결은 최대 3~4개, 열린 연결의 99백분위는 5개였습니다. Fallback delta: none.
- **collector a·d 교체 도구가 풀 상한 5와 Vault 관문 drop-in을 받아들임:** Osaka a 배포는 host env가 이전 release와 `STACK_WORKER_PROFILE_FILE` 줄만 달라야 해서, 풀 상한을 6에서 5로 바꾼 env를 이전 release 고정 검사에서 거부했습니다. 이제 `POSTGRES_POOL_MAX_CONNS=6`에서 `5`로 바뀐 줄만 허용합니다. 2026-12-10 Key Vault 관문이 설치한 `50-iris-vault-gate.conf`는 d 교체에서 불명 Quadlet drop-in으로 거부됐고(main #1041로 해결), a 수용 단계에서는 collector의 `ExecCondition`이 permanent drop-in 수 × `test` 두 줄과 같아야 해서 관문의 `/bin/sh` 줄 때문에 실패했습니다. 수용 검사는 이제 drop-in 순서대로 관문 drop-in에는 관문 명령 한 줄, permanent drop-in에는 `test` 두 줄을 기대합니다. Fallback delta: none.

## r1.2.63 - 2026-12-11

- **공식 봇 방의 방송 알림을 카드로 보냄(migration 021):** 공식 봇 방의 방송 알림은 한 건이면 썸네일 카드(`🔴 <멤버> 방송 시작` 제목, 방송 제목·콜라보 설명, 썸네일과 `방송 보기` 버튼이 방송을 엶)로, 묶음이면 리스트 카드(헤더 `⏰ 방송 5분 전 · N개`, 항목마다 멤버·제목·썸네일·방송 링크)로 옵니다. 묶음이 5개를 넘으면 다섯 개만 보이고 헤더에 `5+2개`처럼 나머지 수를 적으며 `더보기` 버튼이 새 페이지 `https://short.holoshi.com/streams?v=…`에서 그 알림의 방송 전체를 보여 줍니다. 기념일·X Spaces·이벤트 등급 알림과 Iris 방은 바뀌지 않습니다. `021_epoch4_alarm_kakao_card_route.sql`은 알림 원장 `alarm_dispatch_send_units`의 `request_route`에 `kakaocard`를 허용하며, `revert/021`은 이 경로의 행이 남아 있으면 거부합니다. 중앙 ingress와 Seoul short-link 설정이 `/streams`도 hololive-api로 넘깁니다. 배포에 migration이 포함되므로 별도 정비 창에서 적용합니다.

## r1.2.62 - 2026-12-11

- **일정 포스터의 X 수집이 답글 포함 목록을 읽음:** FxTwitter의 기본 게시물 목록(`/2/profile/id:<id>/statuses`)이 2026-12-10 21:52 UTC부터 모든 계정에 500을 돌려줘 포스터 수집과 변경 감지가 멈췄습니다. 답글 포함 목록(`with_replies=1`)은 같은 시각에도 200이라, 두 수집 모두 이 목록을 읽습니다. 답글과 리포스트는 기존처럼 걸러 본인 원글만 봅니다. 한 쪽에 답글이 섞여 같은 쪽수로 덮는 기간이 짧아지므로(2026-12-11 대상 4명 실측: 5쪽이 7.7~14.4일) 쪽 상한을 포스터 수집 5→10, 변경 감지 10→20으로 올려 8일·한 주 범위를 그대로 덮습니다. 두 수집은 기간 하한에 닿으면 멈추므로 평소 요청 수는 포스터 수집만 대상당 몇 쪽 늘어납니다. `count` 쿼리는 FxTwitter가 무시해 쪽 크기는 20건 남짓 그대로입니다. 답글 포함 목록은 대화 묶음의 첫 글을 함께 펼쳐, 오래된 본인 원글이 최근 답글 앞에 다시 나옵니다. 그래서 두 수집의 멈춤 판단은 원글이 아니라 리포스트를 뺀 본인 글 전체(답글 포함)로 합니다. 원글만 보면 포스터 아래 며칠 뒤 단 답글이 든 쪽에서 수집이 끝나 다음 쪽의 변경 글을 놓칩니다. 포스터 수집이 쪽 상한에 닿으면 Warn `Schedule poster collection stopped at the page limit`을 남깁니다. Fallback delta: none.
