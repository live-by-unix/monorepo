# Diff format — "MNRD" version 1

Every commit is persisted as a single binary record. The format is
versioned, documented here, and self-describing — third-party tools can
parse it without the Monorepo codebase.

## Layout

All integers are little-endian. Strings and byte blobs are length-prefixed
with a `u32`.

```text
 offset  field            type     notes
 ─────────────────────────────────────────────────────────────
 0       magic            4 bytes  ASCII "MNRD"
 4       version          u8       currently 1
 5       commit_id        16 bytes UUID
 21      parent_count     u8       0 = root, 1 = normal, 2 = merge
 22      parents          16 bytes each
 ...     branch           str      branch the commit was created on
 ...     author           str
 ...     client           str      e.g. "monorepo-cli/0.1.0"
 ...     timestamp        i64      unix seconds
 ...     message          str
 ...     file_count       u64
 ...     files            ...      file_count entries (below)
 last32  checksum         32 bytes SHA-256 over all preceding bytes
```

### Per-file entry

```text
 op            u8     1=add  2=modify  3=delete  4=rename
 path          str    new path (destination path for renames)
 old_path      str    source path for renames; empty string otherwise
 old_present   u8     1 if old content follows
 old_len       u64    + old_len bytes   (only if old_present)
 new_present   u8     1 if new content follows
 new_len       u64    + new_len bytes   (only if new_present)
```

Presence flags (rather than null sentinels) are what allow empty files:
a 0-byte file is `present` with length 0, distinguishable from an absent
side of the change.

## Semantics

- **Full pre/post images.** `old` and `new` store complete file contents,
  not deltas. A record alone can show exactly what the file was and what it
  became — including binary content.
- **Op/content consistency** is enforced on decode: `add` must not carry
  old content, `delete` must not carry new content, `modify` must carry
  both.
- **Checksum.** The trailing SHA-256 covers the entire preceding record.
  Any corruption — bit rot, truncation, tampering — fails verification.
  Decode also rejects bad magic, unsupported versions, implausible counts,
  invalid UTF-8 in string fields, and trailing garbage.

## Why full images instead of deltas

1. **Reversibility.** Reverting or inspecting any commit needs no other
   record's content.
2. **Deletion semantics.** Removing a record removes all restoration data —
   there are no hidden dependencies on other diffs' content.
3. **Simplicity.** No delta-chain reconstruction, no base-selection logic.
   Storage cost is higher; correctness and auditability are simpler.

## Versioning policy

`version` is a `u8`. Version 1 is current. Decoders MUST reject unknown
versions rather than guess. Any format change ships as version 2 with a
migration path documented in the release notes.
