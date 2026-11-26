# Contributing

Thanks for interest in Monorepo. This document covers the dev workflow.

## Setup

```bash
git clone https://github.com/live-by-unix/monorepo
cd monorepo
cargo build --workspace
```

Rust stable (1.85+). No other toolchain needed.

## Layout

```
crates/
  monorepo-core/    diff format, tree, storage, merge, api types — no server deps
  monorepo-server/  axum + SQLite server, handlers/, db.rs, auth.rs
  monorepo-cli/     monorepo binary, client.rs, commands.rs, config.rs
```

Keep the crates' responsibilities clean: wire types and storage logic live
in `monorepo-core` so third parties can reuse them; HTTP concerns stay in
`monorepo-server`; UX stays in `monorepo-cli`.

## Workflow

1. Branch from `main`.
2. Write tests with the change (unit tests next to code; API changes get
   integration coverage in `crates/monorepo-server/tests/api.rs`).
3. `cargo fmt`, `cargo clippy --workspace --all-targets` (must be clean),
   `cargo test --workspace`.
4. Update docs — protocol changes MUST update `docs/protocol.md` and the
   relevant format doc; CLI changes update `docs/cli-reference.md`.
5. Open a PR. CI runs fmt/clippy/tests on Linux, macOS, and Windows.

## Rules of the house

- No placeholder or fake implementations; no TODO-only features.
- Docs describe implemented behavior only.
- Errors are never swallowed; use `anyhow`/`thiserror` consistently with
  surrounding code.
- Security fixes and permission changes need tests.
- Keep dependencies minimal; justify additions.

## Releasing

Releases are cut by maintainers: bump `version` in the workspace
`Cargo.toml`, update `CHANGELOG.md`, tag `vX.Y.Z`, and let the release
workflow build binaries.
