# Storage format

## Server data directory

```
<data-dir>/
├── monorepo.db          SQLite database (metadata only — never file content)
├── admin-token          bootstrap admin token, mode 0600 (written by `server init`)
└── repos/
    └── <repo-name>/
        └── commits/
            ├── <commit-uuid>.mrd
            └── ...
```

There is no `.diff/` directory of per-branch subtrees and no working-tree
checkout on the server: **the repository state is the set of `.mrd` records
plus the branch-head pointers in SQLite.** A branch is a row
`(repo, name) -> head_commit`; its history is the chain of commits reachable
by following `parents` links.

## Commit record (`*.mrd`)

One file per commit, in the versioned "MNRD" binary format — see
[diff-format.md](diff-format.md) for the byte-level layout. Each record is
self-contained: commit metadata plus full pre/post images of every touched
file, terminated by a SHA-256 checksum over all preceding bytes.

Writes are atomic: `save_commit` writes `<id>.mrd.tmp` then renames. Reads
verify the checksum and all structural invariants; a corrupted record is
rejected, not partially applied.

## Reconstructing state

`Storage::tree_of(commit_id)`:

1. If memoized, return cached tree.
2. Load and decode the commit record.
3. Recursively reconstruct `parents[0]`'s tree (or empty for a root commit).
4. Apply this commit's `FileChange`s to obtain the new tree.

Trees are memoized within a single reconstruction, so deep histories are
O(commits-in-path), not exponential. Merge commits reconstruct from
`parents[0]` (the target branch), which is the tree the recorded diff
applies to.

## Deleting history

`DELETE /repos/{name}/commits/{id}/diff?confirm=true` removes the `.mrd`
file after checking:

- the caller has `delete_diffs` permission,
- `confirm=true` is passed (irreversibility must be explicit),
- the commit is not an ancestor of any live branch head,
- no pending change uses it as a merge source or submission base.

If any check fails the delete is refused with HTTP 409. Once deleted, the
commit's files cannot be reconstructed — this is the intended semantic of
"permanently delete historical diffs," with safeguards against destroying
history other branches still need.

## SQLite schema (abridged)

| Table | Contents |
|---|---|
| `users` | username, argon2id hash, kind (`user`/`agent`), is_admin |
| `tokens` | SHA-256 token hash, username, expiry, revoked flag |
| `repos` | name, description, visibility, approval_policy, default_branch, data_dir |
| `branches` | repo, name, head_commit, is_default, protected |
| `permissions` | repo, username, permission string |
| `changes` | id, repo, branch, message, author, client, status, commit_id, ops_json, base_hashes_json, merge metadata, base_commit |
| `sessions` | id, repo, branch, path, base_sha256, staged_content, staged_sha256, created_by, expires_at |
| `pull_requests`, `reviews`, `comments` | PR workflow |
| `issues` | title, body, labels, assignees, state |
| `audit` | actor, action, detail, timestamp — append-only |

File *contents* never touch SQLite; only paths, hashes, and metadata.
