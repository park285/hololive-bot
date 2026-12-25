# Hololive

In iris-stack, load the stack rules once if missing: `../AGENTS.md` here or `../../../AGENTS.md` in `.worktrees/<group>/<repo>`.

- Let's build and test from this root on kapu only. Use the [project map](docs/current/PROJECT_MAP.md) for ownership and [migration conventions](hololive/hololive-api/scripts/migrations/CONVENTIONS.md) for schema changes. `iris-console` owns the management UI.
- Use `use-modern-rust` for Rust and `modern-javascript-typescript` for JS/TS. Reserve comments for machine directives.

## Verify

- Select affected [packages](Cargo.toml) and their consumers, separated by spaces: `RUST_GATE_PACKAGES="hololive-api hololive-alarm-worker" bash scripts/ci/rust-gate.sh`. Selecting `hololive-api` alone does not test workers. Use `all` for every product. The gate starts [disposable PostgreSQL and Valkey](docs/current/runbooks/integration-tests.md) as needed.
- For deployment and runtime scripts, run [script tests](scripts/ci/local-ci-packages.sh) separately: `cargo test --locked -p hololive-scripttest --test collectorpause -- --test-threads=4`. Use `--tests` instead of `--test collectorpause` for all scripts. See [development helpers](README.md#개발-및-검증-development--test).
- `./build-all.sh --build-only --no-bump` includes local CI. `FULL_PRE_PUSH=true` adds audits at push. Preserve `fast-gate` and [security scans](.github/workflows/security.yml).
- [Clippy](scripts/ci/rust-gate.sh), tests and [product checks](docs/current/architecture/ci-gates.md) block success. Fix root causes or report the failing commands and unresolved findings. Keep exclusions limited to vendor and generated code; retain test and directory coverage.
- Scope a bypass to a named false positive or approved emergency. Record the reason and linter, minimize the exception and cover it with a regression test.

## Code Review Rules

- Preserve error `source` chains, structured `tracing` fields and `hololive_shared::secret::Secret`. Flag a retired name only when it causes a defect.
- [Quarantine closeout](docs/current/runbooks/alarm-dispatch-quarantine-closeout.md) closes the case without replay. Preserve the decision, delivery evidence and provider outcome.
- The API publishes [message templates](docs/current/runbooks/message-templates.md) to SQLite. Workers read the published snapshot, not historical PostgreSQL overrides.

## Release

For an approved [GitHub release](docs/current/runbooks/release.md), preview GitHub-generated notes, then publish only through `scripts/publish-release.sh`. For approved deployments, use `hololive-bot-ops` and the [runbooks](docs/current/runbooks/README.md) to deploy the same verified artifacts built on kapu. Host `compose.env` owns bind addresses.
