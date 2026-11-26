# Changelog

All notable changes to Monorepo are documented here. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project
adheres to [Semantic Versioning](https://semver.org/).

## [0.1.0] — 2025-XX-XX (pre-1.0)

Initial public release.

### Added

- `monorepo-core`: versioned binary diff format ("MNRD" v1) with SHA-256
  integrity checksums, full pre/post-image storage, binary file support.
- File trees, commit persistence, history reconstruction, ancestry and
  merge-base computation.
- Line-level three-way merge with conflict reporting and ours/theirs
  strategies.
- `monorepo-server`: axum HTTP API with SQLite metadata.
- Authentication: argon2id password hashing, bearer tokens with expiry and
  revocation, user and agent account kinds.
- Per-repository permissions (read, browse, read_files, edit, submit,
  approve, create/delete branch, PR create/merge, issues, delete_diffs,
  admin).
- Remote editing sessions with server-side staged content, TTL expiry, and
  optimistic concurrency via content-hash checks (HTTP 409 on stale base).
- Change submission pipeline with manual/auto approval policies, rejection
  reasons, and audit logging.
- Revert (as an approval-gated reversing change) and permanent diff deletion
  with ancestry/dependency safeguards and `?confirm=true` requirement.
- Branches with independent diff histories, comparison, protection, and
  merge (direct or as an approvable change).
- Pull requests with reviews, comments, close/reopen, and merge.
- Issues with labels, assignees, comments, open/closed state.
- Repository archive export (tar) for `monorepo pull`.
- Rate limiting (per-IP), path-traversal validation, atomic commit writes,
  crash-safe recovery.
- Optional TLS via rustls (axum-server) with PEM cert/key.
- `monorepo` CLI: full command set — server management, login/logout,
  connect, repo/branch/file operations, edit/write/rm staging, commit,
  status/reset, log/show/diff, revert, changes approve/reject, merge,
  PRs, issues, permissions, pull.
- Documentation: README, architecture, protocol, storage/diff formats,
  branching, merging, remote editing, auth, permissions, server setup,
  CLI reference, security, contributing, FAQ.
- Tests: 14 core unit tests + 11 end-to-end API integration tests covering
  lifecycle, approval, sessions, stale-write conflicts, path traversal,
  binary files, authorization, merges, PRs/issues, revert, diff deletion,
  crash recovery, and concurrent submissions.

### Security

- Passwords hashed with argon2id; tokens stored as SHA-256 hashes only.
- Authorization checked on every protected endpoint; private repo contents
  are not listable/readable without `read_files`.
- All client-supplied paths validated against traversal (`..`, absolute
  paths, backslashes); archive extraction re-validated.
- Malformed diff records rejected via version check, op/content consistency
  rules, and trailing-byte detection.
