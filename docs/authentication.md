# Authentication

## Accounts

Two account kinds (`users.kind`):

- **`user`** — human users, interactive login.
- **`agent`** — machine/AI-agent clients. Identical protocol; the kind is
  recorded for audit clarity.

Server admins (`is_admin`) can create accounts via
`POST /api/v1/admin/users` or `monorepo server add-user`.

## Passwords

- Hashed with **argon2id** (`auth::hash_password`). Passwords are never
  stored or logged in plaintext.
- Minimum length enforced at user creation (8 chars).
- `POST /api/v1/auth/login {username, password}` → `{token, user}`.
  Failures return a generic 401 (no user enumeration via message).

## Tokens

- Login (and `init_data_dir`) issues a random bearer token.
- Only the **SHA-256 hash** of the token is stored (`tokens` table);
  a database leak does not expose usable credentials.
- Tokens expire (`TOKEN_TTL_SECS`) and can be revoked — `logout` deletes
  the server-side record, after which the token is immediately invalid.
- Clients send `Authorization: Bearer <token>` on every request. The
  `AuthUser` extractor resolves it on every protected endpoint; missing or
  unknown tokens get HTTP 401.

## Bootstrap token

`monorepo server init` creates the admin account and writes a bootstrap
token to `<data-dir>/admin-token` with mode `0600` (Unix). It is returned
to the caller for scripting. Treat it like a root password.

## CLI credential storage

`~/.config/monorepo/config.json` (or platform equivalent via `dirs`) stores
server URLs and tokens in plaintext — same trust model as `~/.git-credentials`
or SSH keys on disk. Protect the file with OS permissions; use `monorepo
logout` to revoke a token server-side.

## TLS

The server supports HTTPS via rustls (`--tls-cert`/`--tls-key`, PEM).
Without TLS, tokens and file contents traverse the network in cleartext —
run plain HTTP only on trusted networks or behind a TLS-terminating proxy.
The CLI sends tokens over whatever scheme the configured URL uses.
