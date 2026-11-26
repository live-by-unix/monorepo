# Remote editing

Remote editing lets clients modify repository files **without downloading
the repository**. All editing happens through server-mediated sessions.

## Session lifecycle

```
POST /repos/{r}/sessions      open: {branch, path}
        │  → {session, content_base64}   (current file content)
        ▼
PUT  /repos/{r}/sessions/{id} stage: {content_base64}
        │  → SessionInfo (staged_sha256, has_staged_content)
        ▼
POST /repos/{r}/changes       submit: {branch, message, session_ids:[...]}
        │  → ChangeInfo (pending or auto-approved)
        ▼
(approval) → commit created; session consumed
or
DELETE /repos/{r}/sessions/{id}  abandon
```

- Sessions expire after **24 hours** (`expires_at`); expired sessions return
  HTTP 410 and are purged lazily.
- Sessions are owned by their creator; only the owner (or a server admin)
  can read, stage, submit, or close them.
- `GET /sessions/{id}` returns session info plus *effective* content —
  staged content if present, else the live file content — enabling
  reconnection: a client that lost local state can re-fetch and continue.

## The `monorepo edit` flow

1. `monorepo edit path` opens a session; the server returns the file's
   current content.
2. Content is written to a temp file and `$EDITOR`/`$VISUAL` (default `vi`)
   is spawned on it.
3. On editor exit, the result is `PUT` back to the session (server-side
   staging) and recorded in the client's pending-ops file.
4. `monorepo commit -m "msg"` submits all staged sessions plus inline ops
   (`write`, `rm`) as **one change**.
5. `monorepo status` / `monorepo reset [path]` inspect or discard staging.

`monorepo write path --file f` / `--stdin` stages content directly through
the same session machinery (works for new files too — a session on an
absent path has `base_sha256: null` and submits as an `add`).

## Optimistic concurrency

Two layers of stale-write protection:

1. **At session submit** — the server compares the file's *current* SHA-256
   against the session's `base_sha256`. If another client committed a
   change to that file since the session opened, submission fails with
   **HTTP 409** and details (`session_base_sha256`, `current_sha256`).
   The session is preserved so the client can rebase and retry.
2. **At approval** — every op's recorded `base_sha256` is re-verified
   against the branch head tree. A pending change whose base moved fails
   approval with HTTP 409 "base changed since submission."

Inline ops (`ChangeOp.base_sha256`) get the same treatment at submission
time: supplying a stale expected hash yields HTTP 409 immediately.

**No silent overwrites.** Concurrent submissions to the same file serialize
through `commit_lock`; exactly one wins, the loser gets 409 (verified by the
`concurrent_submissions_serialized` integration test).

## Server-side validation

Every staged byte passes through the same pipeline as inline ops:
path validation, existence rules (add vs modify vs delete), base-hash
checks, and tree application — so a session can never smuggle in an
invalid op.
