# Security

Monorepo treats the server as the trust boundary: every byte of client
input is validated, every operation is authorized, and repository state can
only change through the audited commit pipeline.

## Authentication & session security

- Passwords: argon2id hashes only; never stored, logged, or returned.
- Tokens: random, SHA-256-hashed at rest, expiring, revocable via logout.
  Only the hash is stored — a leaked database does not leak usable tokens.
- Bootstrap admin token written `0600`.
- Login failures are generic (no username enumeration).

## Authorization

- Per-repo, per-user permissions checked on **every** protected endpoint —
  including file *contents* (`read_files` is separate from `browse`, so
  filename listing never implies content access).
- Session ownership enforced in addition to repo permissions.
- Server admins bypass repo checks but every action is audit-logged.

## Input validation

- **Path traversal**: all client-supplied paths go through
  `pathutil::validate_rel_path` — rejects `..` components, absolute paths,
  drive prefixes, and backslash tricks. Applied to file reads, session
  open/stage, change ops, and archive extraction.
- **Diff records**: decode verifies magic, version, SHA-256 trailer
  checksum, op/content consistency, count sanity limits, UTF-8 validity,
  and absence of trailing bytes. Malformed records are rejected wholesale.
- **Base64**: strict decoding; oversized payloads bounded by request limits.

## Concurrency & integrity

- `commit_lock` serializes all commit creation — concurrent submissions
  cannot interleave branch-head updates.
- Optimistic concurrency: base SHA-256 checks at submit *and* approval;
  stale writers get HTTP 409, never silent overwrite.
- Atomic commit writes (temp + rename); DB updates follow durable writes,
  so a crash leaves an unreferenced `.mrd`, never a corrupt head.
- Merge commits preserve two-parent ancestry; merges re-validate that the
  source head hasn't moved between submit and approve.

## Transport

- Optional TLS (rustls, PEM cert/key) for HTTPS.
- Without TLS, use a trusted network or a TLS-terminating proxy — tokens
  and contents are cleartext otherwise (server logs a warning).

## Rate limiting & abuse

- 600 req/min per client IP on all API routes (production middleware).
- Session TTL (24h) bounds abandoned-edit resource usage.
- Username/password/kind validated at account creation.

## Audit

Append-only `audit` table records: logins/logouts, repo create/update,
permission grants/revokes, session open, change submit/approve/reject,
commit create, merge, diff delete, user creation. Query via
`GET /repos/{r}/audit` or the global log.

## Known limitations

- No per-file size limit beyond memory (large files are base64-in-JSON —
  practical ceiling is tens of MB).
- Rate limiter is per-IP in-memory (single-process); multi-instance
  deployments need an external limiter.
- CLI stores tokens in plaintext config (OS-permission protected).
