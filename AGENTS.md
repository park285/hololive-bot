# Hololive

In iris-stack, read `../AGENTS.md` once from this root (`../../../AGENTS.md` in `.worktrees/<group>/<repo>`).

- Build and test only on kapu from this root. See [ownership](docs/current/PROJECT_MAP.md) and [migrations](hololive/hololive-api/scripts/migrations/CONVENTIONS.md). Management UI belongs in `iris-console`.
- Apply `use-modern-rust` for Rust, `modern-javascript-typescript` for JS/TS. Only machine directives may be comments.

## Verify

- Products → `RUST_GATE_PACKAGES=hololive-api bash scripts/ci/rust-gate.sh`. Set the selector to `all` for all products. The gate starts disposable PostgreSQL and Valkey as needed.
- Test deploy/runtime scripts separately. Choose [targets](scripts/ci/local-ci-packages.sh), e.g. `bash scripts/ci/run-script-tests.sh --test collectorpause`, or omit the filter for all. See [helpers](README.md#개발-및-검증-development--test).
- `./build-all.sh --build-only --no-bump` includes local CI. `FULL_PRE_PUSH=true` adds audits at push. Preserve `fast-gate` and [security scans](.github/workflows/security.yml).
- Keep [Clippy](scripts/ci/cargo-clippy-gate.py), tests and [product checks](docs/current/architecture/ci-gates.md) blocking. Fix causes or report unresolved commands and findings. Preserve vendor/generated exclusions without hiding tests or directories. Bypasses need a named false positive or approved emergency, minimal scope, reason, linter and regression coverage.

## Code Review Rules

- Preserve error `source` chains, structured `tracing` fields and `hololive_shared::secret::Secret`. Retired names alone are not defects.
- [Quarantine closeout](docs/current/runbooks/alarm-dispatch-quarantine-closeout.md) records a decision against replay. Preserve delivery evidence and provider outcome.

## Release

For authorized [GitHub releases](docs/current/runbooks/release.md) use only `scripts/publish-release.sh`. Preview GitHub-generated notes first. Deploy verified artifacts via `hololive-bot-ops` and [runbooks](docs/current/runbooks/README.md) without remote rebuilds. Host `compose.env` owns bind addresses.
