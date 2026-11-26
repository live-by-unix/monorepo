# Protocol

Monorepo's client protocol is **REST over HTTP with JSON bodies** (protocol
version `1`, reported by `GET /api/v1/info`). Binary content travels as
base64 inside JSON; the archive endpoint returns a raw `application/x-tar`
stream. Any HTTP client can implement a third-party client — no Monorepo
library is required.

Base path: `/api/v1`. All endpoints except `/healthz`, `/info`, and
`/auth/login` require `Authorization: Bearer <token>`.

Errors are JSON: `{"error": "message", "details": {...}?}` with an
appropriate HTTP status. Conflict responses that carry structured detail
(e.g. stale base, merge conflicts) put machine-readable data in `details`.

## Auth & server

| Method | Path | Description |
|---|---|---|
| GET | `/healthz` | Liveness probe → `ok` |
| GET | `/info` | `{name, version, protocol}` |
| POST | `/auth/login` | `{username, password}` → `{token, user}` |
| POST | `/auth/logout` | Revoke the presented token |
| GET | `/auth/me` | Current `UserInfo` |

## Repos

| Method | Path | Description |
|---|---|---|
| GET | `/repos` | List repos visible to the caller |
| POST | `/repos` | Create `{name, description?, visibility?, approval_policy?}` → 201 `RepoInfo` |
| GET | `/repos/{name}` | Repo info (perm: `read`) |
| PATCH | `/repos/{name}` | Update description/visibility/policy/default_branch |
| GET | `/repos/{name}/archive?branch=` | Tar stream of branch tree (perm: `read_files`) |
| GET | `/repos/{name}/audit?limit=` | Audit log entries |
| GET/POST | `/repos/{name}/permissions` | List / grant `{username, permissions[]}` |
| POST | `/repos/{name}/permissions/revoke` | Revoke `{username, permissions[]}` (empty = all) |

`visibility`: `private` (default) | `public`. `approval_policy`: `manual`
(default) | `auto`.

## Branches

| Method | Path | Description |
|---|---|---|
| GET | `/repos/{name}/branches` | List `BranchInfo[]` |
| POST | `/repos/{name}/branches` | Create `{name, from_branch?, from_commit?}` |
| GET | `/repos/{name}/branches/{branch}` | Branch info |
| DELETE | `/repos/{name}/branches/{branch}` | Delete (not default/protected) |
| POST | `/repos/{name}/branches/compare` | `{a, b}` → `CompareResult` (merge_base, ahead, behind, file diff) |

Branch names and `a`/`b` accept branch names or commit UUIDs where noted.

## Files

| Method | Path | Description |
|---|---|---|
| GET | `/repos/{name}/files?branch=&path=` | Directory listing → `DirListing` (perm: `browse`) |
| GET | `/repos/{name}/file?branch=&path=` | File content → `FileContent` (perm: `read_files`) |

Both accept `branch` (default: repo default) or `commit` (UUID) selectors.
`path` defaults to `""` (root). Paths are repo-relative; traversal is
rejected with 400.

## Sessions

| Method | Path | Body → Response |
|---|---|---|
| POST | `/repos/{name}/sessions` | `{branch, path}` → 201 `{session: SessionInfo, content_base64}` |
| GET | `/repos/{name}/sessions/{id}` | → `{session, content_base64}` (effective content) |
| PUT | `/repos/{name}/sessions/{id}` | `{content_base64}` → `SessionInfo` |
| DELETE | `/repos/{name}/sessions/{id}` | → `{closed: id}` |

`SessionInfo` includes `base_sha256` (file hash at open), `staged_sha256`,
`has_staged_content`, `expires_at`. Requires `edit` (+ ownership).

## Changes (submissions)

| Method | Path | Description |
|---|---|---|
| POST | `/repos/{name}/changes` | Submit `{branch, message, ops?, session_ids?}` → 201 `ChangeInfo` |
| GET | `/repos/{name}/changes?status=` | List changes (`pending`/`approved`/`rejected`) |
| GET | `/repos/{name}/changes/{id}` | `ChangeInfo` |
| GET | `/repos/{name}/changes/{id}/diff` | `FileChange[]` the change would produce |
| POST | `/repos/{name}/changes/{id}/approve` | → `{approved, commit_id}` |
| POST | `/repos/{name}/changes/{id}/reject` | `{reason?}` → `{rejected}` |

`ChangeOp`: `{op: "add"\|"modify"\|"delete", path, content_base64?,
base_sha256?}`. `base_sha256` is the expected current file hash — a mismatch
yields **409** with `{path, submitted_sha256, current_sha256}` details.

`session_ids` stages server-side session content as ops; stale sessions
yield 409 with `{path, session_base_sha256, current_sha256}`.

## Commits

| Method | Path | Description |
|---|---|---|
| GET | `/repos/{name}/commits?branch=&limit=` | `Page<CommitInfo>` (newest first) |
| GET | `/repos/{name}/commits/{id}` | `CommitDetail` (info + `FileChange[]`) |
| DELETE | `/repos/{name}/commits/{id}/diff?confirm=true` | Permanently delete diff record (perm: `delete_diffs`) |
| POST | `/repos/{name}/commits/{id}/revert` | `{branch, message?}` → reversing `ChangeInfo` |
| POST | `/repos/{name}/merge` | `{source_branch, target_branch, message?, strategy?, as_change?}` → `{commit_id}` or `{change}` |

Diff deletion returns 400 without `confirm=true`, 409 if the commit is in
any live branch ancestry or referenced by pending changes.

## Pull requests

| Method | Path | Description |
|---|---|---|
| GET/POST | `/repos/{name}/prs` | List (`?state=open\|closed\|merged`) / create `{title, body?, head_branch, base_branch}` |
| GET/PATCH | `/repos/{name}/prs/{id}` | PR info / update `{title?, body?, state?}` |
| GET/POST | `/repos/{name}/prs/{id}/reviews` | List / create `{state: approved\|changes_requested\|commented, body?}` |
| GET/POST | `/repos/{name}/prs/{id}/comments` | List / create `{body}` |
| POST | `/repos/{name}/prs/{id}/merge` | `{message?, strategy?}` → `MergeResult` |
| POST | `/repos/{name}/prs/{id}/close` `/reopen` | State transitions |

## Issues

| Method | Path | Description |
|---|---|---|
| GET/POST | `/repos/{name}/issues` | List (`?state=open\|closed`) / create `{title, body?, labels?, assignees?}` |
| GET/PATCH | `/repos/{name}/issues/{id}` | Issue / update `{title?, body?, labels?, assignees?, state?}` |
| GET/POST | `/repos/{name}/issues/{id}/comments` | List / create `{body}` |

## Admin

| Method | Path | Description |
|---|---|---|
| GET/POST | `/admin/users` | List / create `{username, password, kind?, is_admin?}` (server admin) |

## Status codes

`200` ok · `201` created · `400` validation · `401` unauthenticated ·
`403` forbidden · `404` not found · `409` conflict (stale base, merge
conflicts, state violations — see `details`) · `410` session expired ·
`429` rate limited.
