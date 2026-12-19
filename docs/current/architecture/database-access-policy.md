# Database Access Policy

## Verified Baseline

The Rust workspace manifests have no ORM or query-framework crate (`diesel`,
`sea-orm`, `sqlx`). Re-check the owned surfaces with:

```bash
rg -n 'diesel|sea-orm|sea_orm|sqlx' Cargo.toml hololive/*/Cargo.toml crates/*/Cargo.toml
```

## Workspace Scope Note

This inventory covers the crates of the root `Cargo.toml` workspace. Registry
crates such as `iris-shared-*` and `iris-client-rs` follow their own repository
policy.

## Policy

Hololive database access uses explicit SQL through `tokio-postgres` behind
`hololive_db::postgres` (`Pool`, `Lease`, `Statement`, `Template`, `Querier`):

- tests create schema from production migration SQL through `hololive-dbtest`;
- rows are read by explicit column access;
- writes and transactions use explicit SQL and explicit transaction ownership.

## Allowed SQL Surfaces

Migration SQL remains the schema source of truth. Module-local SQL assets loaded
with `include_str!` into `Statement::asset`/`Template::asset`, `hololive_db::postgres`
calls, and allowlisted SQL templates remain allowed. This policy does not ban SQL asset
embedding or reviewed SQL templates.

## Disallowed Defaults

Do not reintroduce broad ORM/query-framework defaults that hide or infer
database behavior. Crate manifests must not add (enforced in review and
dependency approval; there is no grep gate):

- `diesel`
- `sea-orm`
- `sqlx`

The banned behavior is hidden or implicit transaction boundaries, auto
migration as runtime or test schema source of truth, implicit association
loading, model inference, and broad ORM/query framework defaulting.
