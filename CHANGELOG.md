# 변경 이력

현재 릴리즈 버전은 루트 `VERSION`에서 관리하고 Git tag는 `r<version>` 형식을 사용합니다. 번호는 r1.0.0부터 다시 시작했으며, `v<version>` tag와 절은 이전 번호 체계의 기록입니다.
버전은 배포하거나 게시할 때만 올리며, 절차는 [릴리즈 버전 관리](docs/current/runbooks/release.md)를 따릅니다.
이 문서는 `미출시`와 최근 세 버전 구간(그 사이의 tag 없는 준비 구간은 세지 않음)만 유지하며, 이전 기록은 이 파일의 Git 이력과 tag에서 확인합니다.

## 미출시

## r1.2.47 - 2026-12-05

- **collector 배포 도구가 Rust 세대를 받게 고침:** osaka native `--apply`는 호스트 env에서 release 경로 줄만 바꿀 수 있는데 r1.2.46이 Go 전용 줄(`GOMEMLIMIT`, `GOGC`, `GIN_MODE`)을 빼서 기준선 검사가 osaka 교체를 거부했습니다. 이 줄을 되돌렸습니다(Rust는 읽지 않음). 중앙 c의 `verify-pair`·`quiesce-verified`와 b staged 경로의 manifest 검사가 `go.goarch`만 읽어 Rust 세대를 거부하던 것도 `architecture`를 읽게 고쳤습니다. Rust 공용 PostgreSQL 단일 접속(엔드포인트 점검)은 풀린 주소를 차례로 TCP 연결해 처음 닿은 주소로 한 번만 인증하고, 로그 파일 동일성 판정은 파일 종류까지 비교합니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.47, hololive-api 1.2.39. migration이 없습니다. osaka a(`ap-host-native-deploy.sh osaka --apply`)와 kapu d(`kapu-d-cutover.py`)를 이 릴리스의 Rust collector로 교체합니다. 중앙 c와 b는 r1.2.46 Rust 세대로 이미 교체했고 다시 배포하지 않습니다. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.46 - 2026-12-05

- **collector와 PO broker를 Rust로 전환:** `hololive-collector`(수집 런타임, `healthcheck`, `hololive-collector-wrapper` 대상 바이너리)와 PO sandbox의 `po-broker`를 Rust 크레이트(`hololive-collector`, `hololive-shared`)로 옮겼습니다. DB 스키마, SQL, 리스·세대 트랜잭션 경계, 자문 잠금 키, 역할명, `hololive_*` 지표 이름, 환경 변수, 진단·준비 응답 형식은 Go와 같습니다. 이미지는 scratch 위에 고정 digest distroless 단계의 glibc 파일과 CA 번들만 얹고 `cargo auditable`로 빌드해 최종 이미지 스캔이 크레이트 목록을 읽습니다. native 산출물 manifest는 schema 2(`architecture`, `rust`)로 바뀌고 바이너리마다 Cargo.lock 해시와 패키지 식별을 ELF 섹션에 담으며, osaka 배포는 `AP_TARGET_CPU`·`AP_GLIBC_MAX`로 CPU 수준과 glibc 상한을 검사합니다. 종료 시 요청이 없는 유휴 HTTP/3 연결은 1초 유예 뒤 끊어 종료 마감을 넘기지 않습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.46, hololive-api 1.2.38. migration이 없습니다. collector c와 PO issuer를 `po-central-cutover.sh c`로 먼저 교체하고, 같은 릴리스로 b(`po-central-cutover.sh b`), osaka a(`ap-host-native-deploy.sh osaka`), kapu d(`kapu-d-cutover.py`)를 차례로 교체합니다. hololive-api와 hololive-alarm-worker는 바뀌지 않아 다시 배포하지 않습니다. 롤백은 각 도구가 보존한 이전 Go 세대로 되돌립니다.

## r1.2.45 - 2026-12-04

- **`!달력` 이미지 캐시 TTL 30일 상향 및 캐시 조회 `path` 라벨 분리:** 월간 달력 이미지 Valkey 캐시(`bot:calendar:album:v9:...`) TTL을 7일에서 30일로 늘려(달력 데이터 스냅샷 TTL과 항목 해시 검증은 유지) 월 내 변동이 적은 달력 이미지의 공유 캐시 유지 기간을 확보했습니다. 또한 `bot_render_cache_requests_total`에 `path` 라벨(`request`, `prewarm`)을 추가해 달력·스케줄 카드의 실제 사용자 요청 캐시 적중률과 사전 렌더링 워밍 검사 miss를 분리 관측할 수 있게 했습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.45, hololive-api 1.2.37. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.44 - 2026-12-04

- **`!달력`·`!스케쥴` 사전 렌더링 Dirty Set, 바이트 제한 O(1) LRU, singleflight 통합 및 버퍼·일관성 최적화:** `CardPrerenderer`에 변경된 멤버·채널·달력 월만 선택 갱신하는 Dirty Set을 도입하고(`scheduleposter`·`photosync`·`MemberAdminService` 변경 대상 전파 및 멤버 조회 실패 시 dirty set 재적재), 인메모리 이미지 캐시를 HashMap + 이중 연결 리스트 기반 O(1) LRU와 항목 수·총 바이트 제한(달력 64건/32 MiB, 스케줄 128건/64 MiB)으로 전환했습니다. 일반 요청과 사전 렌더링의 singleflight 경로를 통합하고(`CalendarCardRenderer`·`ScheduleCardRenderer`), 메모리 캐시에 검증된 페이지를 직접 보관해 워밍 검사의 이미지 복사·레코드 파싱을 제거(0 B/op, 0 allocs/op)했으며 flight 내부 quiet 조회·`skipSharedRead`로 miss 중복 집계와 Valkey 중복 `GET`을 없앴습니다. 범위별 세대 번호와 64-stripe 커밋 직렬화로 구버전 렌더의 메모리·Valkey 지연 덮어쓰기를 차단하고, 프로파일링 결과에 따라 `FillLinear` 마스크 합성 전환, `CatmullRom` 스케일러 캐싱 및 `sync.Pool` 기반 캔버스·스크래치 버퍼 재사용으로 콜드 렌더 할당량과 객체 수를 크게 줄였습니다. 캐시 적중률·지연 시간(`bot_render_cache_*`, `bot_render_duration_seconds`, `bot_prerender_dirty_items_total`) Prometheus 지표와 벤치마크를 추가했습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.44, hololive-api 1.2.36. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.

## r1.2.43 - 2026-12-04

- **`!달력`·`!스케쥴` 3:4(1080×1440) 비율 통일 및 이미지 최적화:** `!달력` 7개 테마 전체의 출력을 `!스케쥴`과 동일한 `1080×1440`(3:4 고정)으로 통일(4~6주 월별 적응형 확장·축소 레이아웃)하고, 두 카드의 JPEG 품질을 Q85(`128 KiB` 사전 버퍼)로 최적화하며 Valkey 캐시 버전을 달력 `v9`·스케줄 `v6`로 갱신했습니다. `ScheduleCardRenderer` 로컬 캐시 상한을 `128`로 늘려 사전 렌더 LRU 스래싱을 줄였고, 달력 렌더링 세마포어 직렬화 및 `FillLinear` LUT·`boxBlur` 정수 연산 최적화를 적용했습니다. `!도움말` 정적 카드 3장을 `1448×1086` 해상도를 유지한 8-bit 인덱스 팔레트 PNG(256색, `2,641 KB→172 KB`, 93.5% 절감)로 최적화하고, `!방송이력 썸네일` 다운로더에 성공 응답 전용 인메모리 LRU+TTL 캐시(`64`건/`16 MiB`/1시간)와 `singleflight` 동시 요청 병합을 추가했습니다. migration이 없습니다. Fallback delta: none.
- **릴리스:** 루트 VERSION 1.2.43, hololive-api 1.2.35. migration이 없습니다. hololive-api만 다시 빌드해 단일 서비스 배포 helper로 교체합니다. hololive-alarm-worker, collector와 PO issuer는 바뀌지 않아 다시 배포하지 않습니다.
