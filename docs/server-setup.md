# Server setup

## Requirements

- Rust-built `monorepo` binary (server and CLI are the same binary).
- A data directory on local disk with enough space for repository content
  (diff records store full file images — see
  [diff-format.md](diff-format.md#why-full-images-instead-of-deltas)).
- Optional: TLS certificate + key (PEM) for HTTPS.

## Initialize

```bash
monorepo server init \
    --data-dir /var/lib/monorepo \
    --admin-user admin \
    --admin-pass 'choose-a-strong-password'
```

This creates the directory structure, opens/creates `monorepo.db`, creates
the admin user (server admin + all repo perms on repos they create), and
writes a bootstrap token to `/var/lib/monorepo/admin-token` (mode 0600).
Omit `--admin-pass` to have a random one generated and printed.

Add more users without running the server:

```bash
monorepo server add-user --data-dir /var/lib/monorepo \
    --username alice --password '...' --kind user
monorepo server add-user ... --kind agent        # machine client
monorepo server add-user ... --admin             # server admin
```

## Run

```bash
# Plain HTTP (trusted networks / behind a TLS proxy only)
monorepo server start --data-dir /var/lib/monorepo \
    --host 0.0.0.0 --port 8080

# HTTPS
monorepo server start --data-dir /var/lib/monorepo \
    --host 0.0.0.0 --port 8443 \
    --tls-cert /etc/monorepo/cert.pem \
    --tls-key  /etc/monorepo/key.pem
```

Both `--tls-cert` and `--tls-key` are required together; mismatched
configuration fails fast at startup. Without TLS the server logs a warning
— tokens and file contents are cleartext.

`RUST_LOG` controls tracing output (`monorepo` uses `tracing`).

## Operational notes

- **Backups**: stop the server (or accept SQLite's own consistency) and
  copy the whole data dir. `monorepo.db` + `repos/` are the entire state.
- **Crash recovery**: commit records are written atomically (temp +
  rename); a crash can orphan a `.mrd` file but never corrupt a branch.
  Restarting re-opens the same SQLite DB — verified by the
  `crash_recovery_reopen` test.
- **Rate limiting**: 600 requests/minute per client IP, applied to all
  `/api/v1` routes in production (`app_with_middleware`).
- **Session expiry**: editing sessions live 24h; purge is lazy.
- **Token hygiene**: rotate by having users `logout` + `login`; revoke
  individual tokens by deleting rows in `tokens` (hashed) or expiring
  them. The `admin-token` file should be removed or protected once
  interactive logins are established.

## systemd example

```ini
[Unit]
Description=Monorepo server
After=network.target

[Service]
ExecStart=/usr/local/bin/monorepo server start \
    --data-dir /var/lib/monorepo --host 127.0.0.1 --port 8080
Restart=on-failure
User=monorepo

[Install]
WantedBy=multi-user.target
```

Put a TLS-terminating reverse proxy (nginx/Caddy) in front for HTTPS, or
use the built-in `--tls-*` flags directly.
