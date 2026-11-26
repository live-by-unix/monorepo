# Branching

## Model

A branch is a named pointer to a commit plus metadata. Every branch has an
**independent diff history**: its own chain of commit records reachable via
`parents` links, rooted either at the repository's root commit or at the
commit it was created from.

```
main
 ├── c1 (root's child)
 ├── c2
 └── c3 ──────────────┐
                     │  feature-login (created from c3)
                     ├── c4
                     └── c5
```

Creating a branch copies **nothing** — it records a starting commit id.
History is shared structurally (records are deduplicated by content) but
each branch's *head* advances independently.

## Operations

| Operation | Endpoint | Notes |
|---|---|---|
| List | `GET /repos/{r}/branches` | includes head commit, default/protected flags |
| Create | `POST /repos/{r}/branches` | `{name, from_branch? \| from_commit?}` — defaults to repo default branch |
| Get | `GET /repos/{r}/branches/{b}` | |
| Delete | `DELETE /repos/{r}/branches/{b}` | refused for default/protected branches; never deletes commit records |
| Compare | `POST /repos/{r}/branches/compare` | `{a, b}` → merge base, ahead/behind, file diff |

## Ancestry and merge base

`Storage::is_ancestor(a, b)` walks `b`'s parent links (BFS/DFS over up to 2
parents per commit). `merge_base(a, b)` finds the lowest common ancestor —
the commit where two histories diverged — used as the base tree for three-way
merges.

## Protection

- The **default branch** (`main` unless changed via repo update) cannot be
  deleted.
- Branches flagged `protected` cannot be deleted.
- Branch heads only move forward through approved commits and merges; there
  is no force-push or history rewrite in the protocol.

## Deletion safety

Deleting a branch removes only the pointer. Its commits remain in storage
and remain reachable for diff inspection; they simply are no longer any
branch's ancestry, which is precisely what makes their diff records eligible
for administrative deletion (see
[storage-format.md](storage-format.md#deleting-history)).
