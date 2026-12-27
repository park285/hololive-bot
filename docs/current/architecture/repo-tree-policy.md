# Repository Tree Policy (`repo-tree-policy.md`)

## Scope

This document defines where repository-level files, docs, generated artifacts, local runtime data, and Rust crates belong.

## Root

Root is reserved for repository entrypoints, workspace wiring, and repository-level config. Nothing else is tracked at root.

Allowed at root:

- Entrypoints and readme: `README.md`, `AGENTS.md`, `LICENSE`
- Release versioning: `VERSION` (release SSOT read by `scripts/check-release-version.sh`), `CHANGELOG.md`
- Rust workspace: `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `rustfmt.toml`, `clippy.toml`, `deny.toml`. The root is a virtual workspace. Service entry points, shared infrastructure and test harnesses live under `hololive/`. Feature libraries live under `crates/`.
- Repository config: `.gitignore`, `.python-version`, `.dockerignore`, `sgconfig.yml`, `.ast-grep/`
- Build entry script: `build-all.sh`
- Canonical env sample: `.env.example`
- Reserved local-runtime placeholders: `logs/`, `runtime-config/`, `artifacts/` (see §Local Runtime Data and §Artifacts)
- Module and content directories: `.github/`, `hololive/`, `crates/`, `deploy/`, `docs/`, `scripts/`, `verification/`

Not at root — these were relocated and must not return:

- Module tests belong beside their source; a root crate
- Local logs, backups, data dumps, generated review bundles, key/pem files, or unclassified design kits (covered by §Local Runtime Data and the artifact gate)

## Docs

- `docs/current/` contains current operational source-of-truth documents.
- `docs/current/` root is limited to core current docs and short compatibility bridges. Runbooks, service docs, contracts, architecture guidance, and review bundle policy belong in their purpose-specific subdirectories.
- 완료한 계획과 인계·검증 자료는 Git 이력에서 확인합니다.

## Artifacts

- Generated artifacts remain ignored unless a current governance document explicitly requires tracking them.

## Local Runtime Data

`logs/`, `data/`, `backups/`, `.review-bundles/`, key files, local env files, and generated archives are local machine state. They must not be deleted, moved, or tracked as part of tree cleanup unless a separate secret/artifact handling task explicitly approves it.

## Rust Crates

Crate directories stay stable and are the members of the root `Cargo.toml` workspace:

- `hololive/hololive-process/`
- `hololive/hololive-shared/`
- `crates/model/`
- `crates/db/`
- `crates/store/`
- `crates/holodex/`
- `crates/valkey/`
- `crates/http/`
- `hololive/hololive-dbtest/`
- `hololive/hololive-api/`
- `crates/api-shared/`
- `crates/admin/`
- `crates/schedule-poster/`
- `crates/bot-commands/`
- `crates/bot-durability/`
- `crates/youtube/`
- `crates/youtube-canonical/`
- `crates/youtube-reconcile/`
- `crates/youtube-observation/`
- `hololive/hololive-collector/`
- `crates/collector-core/`
- `crates/collector-youtube-js/`
- `crates/collector-providers/`
- `crates/collector-lease/`
- `hololive/hololive-po-broker/`
- `hololive/hololive-alarm-worker/`
- `crates/alarm-core/`
- `crates/alarm-dispatch/`
- `crates/alarm-checker/`
- `crates/alarm-sources/`
- `crates/alarm-youtube/`
- `hololive/hololive-render/`
- `crates/render-schedule/`
- `crates/render-calendar/`
- `hololive/hololive-scripttest/` (스크립트 동작 시험 전용, 배포하지 않음)

Shared Iris crates come from the registry through `Cargo.lock`; no sibling checkout is part of the build.

Keep this list in sync with the workspace manifest when a crate is split or merged. Module-only refactors preserve workspace membership. Both kinds of changes must preserve Docker Compose build targets, runtime binary names, and architecture boundary gates.

`crates/youtube/src/projection` owns the projection policy and its SQL. Runtime errors expose `Error`, `Invalid` and `RetentionResult`. The roster and policy builders stay inside the crate. The runtime owns roster reads within the projection transaction.

## Module Tree Depth

- Crate-root modules that other crates use should remain small facades or entrypoint wiring when their implementation grows beyond a single responsibility.
- Implementation files belong under role-specific modules; keep items `pub(crate)` or narrower unless another crate needs them.
- Further nested modules should be created by behavior family only when the new module has a stable contract and module-local tests.

## Validation

```bash
./scripts/architecture/check-tracked-local-artifacts.sh
```
