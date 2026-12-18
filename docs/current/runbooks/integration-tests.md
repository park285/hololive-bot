# Integration Tests

PostgreSQL·Valkey가 필요한 시험은 별도 integration 단계 없이 Rust 워크스페이스 시험에 들어 있습니다. `scripts/ci/rust-gate.sh`가 일회용 PostgreSQL·Valkey를 rootless Podman으로 띄우고 `cargo test --workspace --locked`로 함께 실행하며, 종료·중단 때 컨테이너와 인증서를 지웁니다. `local-ci.sh`, pre-push 전체 모드와 원격 `rust` job이 이 게이트를 실행합니다.

```bash
bash scripts/ci/rust-gate.sh
RUST_GATE_PACKAGES="hololive-alarm-worker hololive-api" bash scripts/ci/rust-gate.sh
```

시험은 `HOLOLIVE_TEST_POSTGRES_URL`·`HOLOLIVE_TEST_POSTGRES_CA`·`HOLOLIVE_TEST_POSTGRES_SOCKET_DIR`와 `HOLOLIVE_TEST_VALKEY_HOST`·`_PORT`·`_CA`·`_USER`·`_PASSWORD`로 접속 정보를 받습니다. 게이트 밖에서 DB 시험을 실행하면 `HOLOLIVE_TEST_POSTGRES_URL is required`로 실패합니다. `hololive-dbtest`는 게이트가 서버의 `postgres` DB에 심은 `ci_ephemeral_sentinel` 토큰(`HOLOLIVE_TEST_POSTGRES_OWNER_TOKEN`)이 맞을 때만 역할과 DB를 만들고 지웁니다. 토큰 없이 다른 전용 일회용 서버를 쓰려면 `HOLOLIVE_TEST_POSTGRES_ALLOW_EXTERNAL=true`를 줍니다. 기본 이미지는 `POSTGRES_TEST_IMAGE`·`VALKEY_TEST_IMAGE`로만 바꿉니다.

alarm dispatch ledger(`hololive/hololive-alarm-core/src/ledger`), admin dispatch 운영, `hololive-collector-lease`, `hololive-youtube-canonical`, `hololive-youtube-observation` DB 회귀는 실제 migration schema를 쓰는 일반 시험입니다. 외부 공급자(Gemini, Holodex, YouTube)를 실제로 호출하는 시험은 없습니다.
