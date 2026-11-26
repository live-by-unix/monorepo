# Monorepo

**A server-authoritative, remote-first version control system built in Rust.**

Monorepo is a new kind of VCS. Where Git assumes every clone is a full,
independent repository that can serve as a source of truth, Monorepo puts the
server in charge: clients are *participants*, not repository hosts. You edit
files remotely through server-managed sessions, submit changes for approval,
and history is stored as a chain of individual, reversible diff records.

- **Server-authoritative.** The server owns repository state, branch heads,
  users, permissions, pull requests, issues, and audit logs. Clients never
  hold a trusted copy of the repository.
- **Diff-based history.** Every commit is a self-contained binary "MNRD"
  record storing full pre- and post-images of every touched file. History is
  reconstructable, inspectable, and — as an administrative operation —
  permanently deletable.
- **Independent branch histories.** Each branch keeps its own chain of diff
  records rooted at a specific starting commit. Branches share storage but
  not history.
- **Remote-first editing.** `monorepo edit src/main.rs` opens a session on
  the server, runs your `$EDITOR` against the remote content, and stages the
  result — no local checkout required. Optimistic concurrency (content-hash
  checks) prevents silently overwriting other clients' work.
- **Approval-gated changes.** Submissions become *changes* that are either
  auto-approved (per repository policy) or reviewed and approved/rejected by
  authorized users. Rejections never touch repository state.
- **First-class automation.** Users and machine/agent clients authenticate
  with bearer tokens; every operation is authorized per repository.

## How it differs from Git

| | Git | Monorepo |
|---|---|---|
| Source of truth | Every clone | The server |
| Local checkout | Required to work | Optional (`monorepo pull`) |
| Editing | Local files | Server-mediated sessions |
| History | DAG of snapshots/deltas | Per-commit reversible diff records |
| Landing changes | `commit` + `push` | Submit change → approval → commit |
| History deletion | Rewrite (`filter-repo`, force-push) | First-class `diff delete` with safeguards |

Monorepo is not a Git replacement for every workflow — it is a different
point in the design space, optimized for server-mediated collaboration,
remote agents, and auditable history.

## Architecture

```
┌─────────────────────┐         HTTP/JSON (REST)         ┌──────────────────────────┐
│   monorepo-cli      │ ───────────────────────────────▶ │    monorepo-server       │
│   (humans/agents)   │ ◀─────────────────────────────── │  axum + SQLite + files   │
└─────────────────────┘                                   └───────────┬──────────────┘
        │                                                              │
        │                                                  ┌───────────▼──────────┐
        │                                                  │   monorepo-core      │
        └──────── shared wire types & diff format ────────▶│ diff/tree/storage/   │
                                                           │ merge (library)      │
                                                           └──────────────────────┘
```

- **`monorepo-core`** — the diff format ("MNRD" v1), file trees, commit
  storage and reconstruction, three-way merge, path validation, and the
  shared protocol types (`api.rs`) used by both server and CLI.
- **`monorepo-server`** — axum HTTP API, SQLite metadata (users, tokens,
  repos, branches, changes, sessions, PRs, reviews, comments, issues,
  audit), permission enforcement, rate limiting, optional TLS.
- **`monorepo-cli`** — the `monorepo` command-line client plus embedded
  server management (`server init/start/add-user`).

## Quick start

### Run a server

```bash
# Initialize a data directory (creates admin user + bootstrap token)
monorepo server init --data-dir ./monorepo-data --admin-user admin
# (a random admin password is generated and printed; or pass --admin-pass)

# Start it
monorepo server start --data-dir ./monorepo-data --host 0.0.0.0 --port 8080
# add --tls-cert cert.pem --tls-key key.pem for HTTPS
```

### Use the CLI

```bash
monorepo init
monorepo login --server default --url http://localhost:8080 \
    --username admin --password '<password>'
monorepo repo create my-project --description "my project" --auto-approve
monorepo connect my-project

monorepo write src/main.rs --stdin <<'EOF'
fn main() { println!("hi"); }
EOF
monorepo commit -m "initial import"

monorepo ls
monorepo cat src/main.rs
monorepo log
monorepo pull            # download a tar of the branch
```

Manual-approval workflow:

```bash
monorepo repo create review-me            # default: manual approval
monorepo edit src/lib.rs                  # stages via a server session
monorepo commit -m "change lib"
monorepo changes                          # shows pending change
monorepo approve <change-id>              # or: monorepo reject <id> --reason "..."
```

## Documentation

- [Architecture](docs/architecture.md) — components, data flow, design decisions
- [Protocol](docs/protocol.md) — every REST endpoint, request/response shapes
- [Diff format](docs/diff-format.md) — the versioned MNRD binary record
- [Storage format](docs/storage-format.md) — on-disk layout and reconstruction
- [Branching](docs/branching.md) — independent histories, ancestry, protection
- [Merging](docs/merging.md) — three-way merge semantics and conflicts
- [Remote editing](docs/remote-editing.md) — sessions, staging, optimistic concurrency
- [Authentication](docs/authentication.md) — passwords, tokens, agents
- [Permissions](docs/permissions.md) — the permission model
- [Server setup](docs/server-setup.md) — deployment, TLS, data directory
- [CLI reference](docs/cli-reference.md) — every command
- [Security](docs/security.md) — threat model and defenses
- [Contributing](docs/contributing.md) — development workflow
- [FAQ](docs/faq.md)

## Installation

```bash
cargo install --path crates/monorepo-cli   # from source
# or download release binaries from GitHub Releases
```

Requires Rust 1.85+ to build. No Node.js, Python, or other runtime needed.

## Platforms

macOS, Linux, and Windows are supported targets (pure Rust; the only
platform-specific code is Unix file permissions on the bootstrap token).

## License

BSD 3-Clause — see [LICENSE](LICENSE).

## Project status

Monorepo is at **v0.1.0 (pre-1.0)**. The core system — server, CLI, diff
history, sessions, approval, branches, merges, PRs, issues, permissions,
audit, and tests — is implemented and covered by an integration suite.
See [CHANGELOG.md](CHANGELOG.md) and [docs/faq.md](docs/faq.md#limitations)
for current limitations.
