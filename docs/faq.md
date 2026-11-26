# FAQ

## Is Monorepo a Git replacement?

It is a different model, not a drop-in replacement. Git's strength is fully
offline, peer-to-peer history. Monorepo's strength is server-mediated,
auditable, approval-gated collaboration — especially with remote and
automated clients. Many teams will use both.

## Do clients need a local copy of the repo?

No. `ls`, `cat`, `edit`, `write`, `log`, `show`, `diff` all operate on
server state. `monorepo pull` downloads a tar snapshot only when you
explicitly want one. There is no `.git`-style object store on the client.

## What happens if two people edit the same file?

Sessions record the file's SHA-256 at open. Whichever change submits (or is
approved) first wins; the second gets HTTP 409 with the current hash and
must re-open/rebase. No silent overwrite — ever.

## Can history be rewritten or deleted?

Rewriting: no — heads only move forward; there is no force-push.
Deletion: yes, deliberately. `DELETE /commits/{id}/diff?confirm=true`
permanently removes a commit's diff record, but only when the commit is not
in any live branch's ancestry and isn't referenced by pending changes.
This is Monorepo's analog of history excision — a feature, with guards.

## How does approval work?

Repos are `manual` (default) or `auto`. Manual: submissions sit as
`pending` changes until a user with `approve` accepts or rejects them.
Auto: submission commits immediately. Merge changes can always be routed
through approval with `as_change`.

## Are binary files supported?

Yes — diff records store raw bytes; the API carries base64. Empty files are
supported via presence flags (0-byte ≠ absent).

## Can AI agents use Monorepo?

Yes — that's a design goal. Create `kind: "agent"` accounts, hand out tokens
with scoped repo permissions, and drive the same REST protocol (or the CLI)
non-interactively. Every agent action is attributed and audited.

## What are the current limitations?

Honest list (v0.1.0):

- **Storage efficiency**: full pre/post images per commit — simple and
  correct, but larger than delta chains for big repos.
- **No partial/sparse checkout**: `pull` fetches the whole branch tree.
- **No file locking beyond optimistic concurrency**: last-writer-wins is
  prevented, but there's no advisory lock.
- **Single-node server**: SQLite + filesystem; no built-in replication.
- **In-memory rate limiter**: per-process, per-IP.
- **Session content in SQLite**: staged session bytes live in the DB —
  fine for typical files, not for huge blobs.
- **Pre-1.0**: API and diff format may change before v1.0.0; the protocol
  version field exists for this reason.

## Where is the protocol documented?

[docs/protocol.md](protocol.md) — every endpoint, request/response shapes,
and status codes. The Rust types in `monorepo-core/src/api.rs` are the
canonical schema.
