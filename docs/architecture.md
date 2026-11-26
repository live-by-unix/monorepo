# Architecture

## Components

Monorepo is a Cargo workspace with three crates:

| Crate | Role |
|---|---|
| `monorepo-core` | Diff format, file trees, commit storage/reconstruction, three-way merge, path validation, shared protocol types. No I/O beyond the filesystem. |
| `monorepo-server` | axum HTTP server, SQLite metadata, auth, permissions, sessions, approval pipeline, PRs/issues, audit, rate limiting, optional TLS. |
| `monorepo-cli` | `monorepo` binary: client commands plus embedded server management (`server init/start/add-user`). Depends on both other crates. |

## Data flow

```
client ──HTTPS/HTTP+JSON──▶ axum router ──▶ AuthUser extractor (bearer token)
                                              │
                                    require_perm(repo, user, perm)
                                              │
                              ┌───────────────┼────────────────┐
                              ▼               ▼                ▼
                          handlers/      db.rs (SQLite)   state.rs (AppState)
                          files,                          commit_lock (tokio Mutex)
                          sessions,                       rate_limiter
                          changes,                        data_dir/repos/<repo>/
                          branches,                       commits/<id>.mrd
                          collab,                         monorepo.db
                          admin, repos
```

- **AppState** (`state.rs`) holds the `Db`, `data_dir`, a `commit_lock`
  (`tokio::sync::Mutex`) that serializes commit creation, and the rate
  limiter. All commit-producing paths (`approve_change_inner`, direct merge,
  PR merge) hold this lock so concurrent submissions cannot interleave
  read-modify-write cycles on a branch head.
- **Db** (`db.rs`) wraps a single `rusqlite::Connection` behind a mutex.
  Schema: users, tokens, repos, branches, permissions, changes, sessions,
  pull_requests, reviews, comments, issues, audit.
- **Storage** (`monorepo-core/src/storage.rs`) keeps one directory per repo
  under `<data_dir>/repos/<repo>/commits/`, one `*.mrd` file per commit.
  `tree_of(commit)` reconstructs the full file tree by walking parent links
  and applying diffs, memoized per call.

## Key design decisions

### Self-contained diff records

Each commit stores *both* pre-image and post-image contents for every touched
file (`docs/diff-format.md`). This makes a record independently verifiable
and reversible, at the cost of storage. There is no delta chaining — a commit
never depends on another commit's *content*, only on parent *ids* for
ancestry. This is what makes permanent diff deletion meaningful: removing a
record genuinely removes its restoration data.

### Changes vs commits

A **change** is a pending submission (ops or staged sessions). Approval is a
separate step that re-validates base hashes against the *current* branch head
and then creates the commit. The window between submit and approve is safe:
if the branch moved, `verify_base_hashes` rejects with HTTP 409 and the
client must resubmit.

### Sessions are server-side staging

`POST /sessions` binds (repo, branch, path) to the file's SHA-256 at open
time. `PUT` stages content server-side. Submission converts staged sessions
into ops after re-checking that the live file hash still equals the session's
base hash — the same optimistic-concurrency guarantee as inline ops, but
across an interactive editing session.

### Merge = commit with two parents

A merge commit has `parents = [target_head, source_head]` and its diff is
computed against `parents[0]`'s tree. Three-way merge uses the lowest common
ancestor (BFS over parent links, `storage::merge_base`) as the base tree.
Conflicts produce HTTP 409 with structured conflict details; `ours`/`theirs`
strategies resolve file-level conflicts wholesale.

### Trust boundaries

The server never trusts client-supplied state: paths are validated
(`pathutil::validate_rel_path`), base hashes are re-checked at approval
time, ops are re-validated against the live tree, and every endpoint checks
permissions. Clients only ever send *intent* (ops, content, session ids).

## Crash safety

- Commit records are written to a temp file then atomically renamed
  (`storage::save_commit`).
- DB updates (branch head, change status) happen after the commit file is
  durable; a crash between them leaves an orphaned `.mrd` file that is
  simply never referenced — never a corrupt branch.
- Sessions expire after 24h and are purged lazily.
