# Hololive

- Work from the repository root. Use the inherited iris-stack guidance. For service boundaries use [PROJECT_MAP](docs/current/PROJECT_MAP.md); the management UI belongs to `iris-console`.
- For deployment use [current runbooks](docs/current/runbooks/README.md) and `hololive-bot-ops`, not historical handoffs. Compile/test/build only on kapu; remote cutovers use verified artifacts without rebuilding. Host `compose.env` owns bind addresses.
- For development, run the affected crate tests (`RUST_GATE_PACKAGES="<crate>..." bash scripts/ci/rust-gate.sh`) or helper tests. Review docs directly. For image builds use `./build-all.sh --build-only --no-bump`; for authorized publication use `scripts/ci/pre-push-gate.sh`. See [verification ownership](README.md#개발-및-검증-development--test).
- GitHub Release create/edit: follow the [release runbook](docs/current/runbooks/release.md) through `scripts/publish-release.sh` only (preview first, GitHub-generated notes only).
- PR/main use the secret-free `fast-gate`. `security.yml` owns non-PR main/scheduled/manual scans. Local build CI excludes dependency hygiene; pre-push runs `scripts/ci/rust-gate.sh --audit` (cargo audit, cargo deny).
- Language work must apply the corresponding installed modern-language skill (Rust: `use-modern-rust`; Go script tests: `use-modern-go`; JavaScript/TypeScript: `modern-javascript-typescript`) alongside task skills.
- No comments or doc comments (stack ban; machine directives only, enforced by `bash scripts/ci/verify-tools.sh scan`). Secrets stay in `hololive_shared::secret::Secret`; errors keep their cause in the `source` chain; log with `tracing` fields.
- Fix causes before suppressing findings; existing debt needs scoped fix or command/finding report. Bypasses require named false positive or approved emergency, smallest scope/reason/linter, nolintlint and retained regression check. Never hide directories/classes/test files; existing generated/third-party exclusions may remain.
- For gate changes, use the current `clippy.toml` and `scripts/ci/cargo-clippy-gate.py`, `.golangci.yml` (script tests only), CI entry points and [gate inventory](docs/current/architecture/ci-gates.md). Keep clippy, the Rust tests, script-test lint and product checks blocking; a retired name alone is not a defect.
- Migrations: [conventions](hololive/hololive-api/scripts/migrations/CONVENTIONS.md).
