# CLI reference

`monorepo` — server-authoritative, remote-first VCS client.

Global: `monorepo --help`, `monorepo --version`. Commands exit non-zero on
error; API conflicts (409) print the server's structured details.

## Setup & auth

### `monorepo init`
Create `~/.config/monorepo/config.json`.

### `monorepo login`
```
monorepo login --server NAME --url URL --username U --password P
monorepo login --server NAME --token TOKEN
```
Stores the token for `NAME` and makes it current. `--url` required the
first time a server name is used.

### `monorepo logout`
Revokes the current server's token.

### `monorepo connect REPO [--server S] [--branch B]`
Select the active repository (and branch). Verifies the repo exists.

### `monorepo server ...`
- `server init --data-dir D --admin-user U [--admin-pass P]` — create data dir + admin.
- `server start --data-dir D [--host H] [--port P] [--tls-cert C --tls-key K]` — run server.
- `server status [--url U]` — check reachability.
- `server add-user --data-dir D --username U --password P [--kind user|agent] [--admin]`.

## Repositories

- `monorepo repo create NAME [--description D] [--public] [--auto-approve]`
- `monorepo repo list`
- `monorepo repo info [NAME]`

## Files (remote, no checkout)

- `monorepo ls [PATH] [--branch B]` — list directory.
- `monorepo cat PATH [--branch B] [-o OUT]` — print file (or write to OUT).
- `monorepo edit PATH [--branch B]` — open `$EDITOR` on a server session, stage result.
- `monorepo write PATH (--file F | --stdin) [--branch B]` — stage new content.
- `monorepo rm PATH [--branch B]` — stage deletion.
- `monorepo status [--branch B]` — show staged items + pending server changes.
- `monorepo reset [PATH]` — discard staged items.
- `monorepo commit [-m MSG] [--branch B]` — submit staged items as one change.
- `monorepo pull [DIR]` — download branch as tar into DIR (default `./<repo>`).

## History

- `monorepo log [--branch B] [--limit N]` — commit list.
- `monorepo show ID` — commit metadata + diff.
- `monorepo diff [ID]` — diff of a commit, or of pending changes with no arg.
- `monorepo revert ID [--branch B] [-m MSG]` — submit a reversing change.
- `monorepo diff-delete ID` — permanently delete a diff record (server requires
  `delete_diffs` + confirmation; the CLI passes it after warning).

## Changes & approval

- `monorepo changes [--status pending|approved|rejected]`
- `monorepo approve ID`
- `monorepo reject ID [--reason R]`

## Branches

- `monorepo branch list`
- `monorepo branch create NAME [--from B]`
- `monorepo branch delete NAME`
- `monorepo branch switch NAME` — set local branch context.
- `monorepo branch compare A B` — merge base, ahead/behind, diff.
- `monorepo merge SOURCE [--target T] [--as-change] [--strategy merge|ours|theirs]`

## Pull requests

- `monorepo pr create --title T --head H --base B [--body D]`
- `monorepo pr list [--state open|closed|merged]`
- `monorepo pr view ID`
- `monorepo pr review ID [--approve | --request-changes] [--body D]`
- `monorepo pr comment ID BODY`
- `monorepo pr merge ID [--strategy ...]`
- `monorepo pr close ID` / `monorepo pr reopen ID`

## Issues

- `monorepo issue create TITLE [--body D] [--label L ...] [--assignee U ...]`
- `monorepo issue list [--state ...]` / `issue view ID`
- `monorepo issue comment ID BODY`
- `monorepo issue close ID` / `issue reopen ID`

## Permissions

- `monorepo permissions list`
- `monorepo permissions grant USER PERM [PERM...]`
- `monorepo permissions revoke USER [PERM...]` (no perms = revoke all)

## Environment

- `EDITOR` / `VISUAL` — editor for `monorepo edit` (default `vi`).
- `RUST_LOG` — tracing filter for server/client diagnostics.
