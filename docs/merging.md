# Merging

Monorepo performs real three-way merges — never blind file copying.

## Inputs

For merging source head `S` into target head `T`:

- **base tree** — reconstructed from `merge_base(T, S)`, the lowest common
  ancestor found by walking parent links. If the histories share no
  ancestor, the base is the empty tree.
- **ours** — `T`'s tree.
- **theirs** — `S`'s tree.

`merge::merge_trees(base, ours, theirs, strategy)` performs a file-level
three-way merge; files changed on only one side are taken as-is, files
changed identically on both sides converge, and files changed differently
on both sides are **conflicts**.

Within a conflicting file, a line-level merge (via the `similar` crate) is
attempted: non-overlapping line edits merge cleanly, overlapping edits are
reported as conflicts.

## Conflict handling

A merge with unresolved conflicts returns **HTTP 409** with structured
details:

```json
{
  "error": "merge has conflicts",
  "details": { "conflicts": ["path/or/conflicted-file.txt", "..."] }
}
```

Nothing is committed. The caller may retry with a strategy:

| Strategy | Behavior on conflict |
|---|---|
| `merge` (default) | line-level merge where possible; conflicts → 409 |
| `ours` | keep target-branch version of conflicting files |
| `theirs` | keep source-branch version of conflicting files |

Strategies apply at file granularity for wholesale conflicts; cleanly
merging files are unaffected.

## Merge paths

1. **Direct merge** — `POST /repos/{r}/merge` with `merge_pr` permission
   (or `as_change: true` to route through approval). Creates a commit with
   `parents = [target_head, source_head]` and diff against the target tree.
2. **Merge-as-change** — same endpoint with `as_change: true`, or a PR merge
   on a manual-approval repo. The merge is stored as a pending change; at
   approval time the server re-verifies that the source branch head has not
   moved since submission (HTTP 409 "source branch advanced" otherwise).
3. **Pull request merge** — `POST /repos/{r}/prs/{id}/merge`. Same machinery;
   marks the PR `merged` and records `merge_commit`.

## Merge commit anatomy

A merge commit's diff record stores the *result* tree diffed against
`parents[0]` (the target). Reconstruction always uses `parents[0]`, so the
record is self-contained exactly like any other commit. `parents[1]`
preserves ancestry for `is_ancestor`, `merge_base`, and history display.
