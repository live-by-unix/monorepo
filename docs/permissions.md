# Permissions

Permissions are **per repository, per user**, stored in the `permissions`
table. There are no global repo roles — least privilege is the default.

## Permission strings

| Permission | Allows |
|---|---|
| `read` | See repo metadata (`GET /repos/{r}`) |
| `browse` | List directories (`GET /files`) |
| `read_files` | Read file contents (`GET /file`, session content, archive) |
| `edit` | Open sessions, stage content |
| `submit` | Submit changes (ops or sessions) |
| `approve` | Approve/reject pending changes |
| `create_branch` | Create branches |
| `delete_branch` | Delete branches |
| `create_pr` | Create pull requests |
| `merge_pr` | Merge PRs and direct merges |
| `issues` | Create/comment/update issues |
| `delete_diffs` | Permanently delete commit diff records |
| `admin` | Manage repo permissions |

`read_files` is deliberately separate from `browse`: listing filenames does
not grant content access.

## Rules

- **Repo creator** receives *all* permissions automatically.
- **Server admins** (`is_admin`) bypass repo permission checks and can
  manage users; they are still audited.
- Grant/revoke: `POST /repos/{r}/permissions` `{username, permissions[]}`
  (requires `admin` on the repo), `POST .../permissions/revoke`.
  CLI: `monorepo permissions grant|revoke|list`.
- Unknown permission strings are rejected at grant time.
- Permission checks run on **every** protected endpoint before any data
  access — there is no "list then filter" pattern that could leak metadata.

## Session ownership

In addition to repo permissions, sessions are owned: only the creating
user (or a server admin) can stage, submit, read, or close a session.
Submissions referencing someone else's session get HTTP 403.

## Approval policy interaction

- `auto` repos: approved changes commit immediately on submission (still
  requires `submit`).
- `manual` repos: changes stay `pending` until a user with `approve`
  calls `POST /changes/{id}/approve` or `/reject`.
- Branch protection and diff-deletion safeguards are orthogonal to
  permissions — `delete_diffs` + `confirm=true` + ancestry checks all apply.
