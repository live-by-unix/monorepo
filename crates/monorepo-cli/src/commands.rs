//! Command implementations for the `monorepo` CLI.

use crate::client::MonorepoClient;
use crate::config::{Config, PendingItem, PendingOps};
use anyhow::{bail, Context, Result};
use base64::Engine;
use monorepo_core::api::*;
use monorepo_core::diff::{FileChange, Op};
use monorepo_core::merge::MergeStrategy;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command as ProcCommand;
use time::OffsetDateTime;
use uuid::Uuid;

pub fn b64d(s: &str) -> Result<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .context("invalid base64")
}

/// Build an authenticated client from config.
pub async fn client(cfg: &Config) -> Result<MonorepoClient> {
    let srv = cfg.active_server()?;
    let token = srv.token.clone();
    MonorepoClient::new(&srv.url, token)
}

/// Current repo name.
pub fn repo(cfg: &Config) -> Result<String> {
    cfg.current_repo()
}

/// Effective branch: explicit arg > config > repo default (fetched).
pub async fn resolve_branch(
    cfg: &Config,
    cli_branch: Option<&str>,
    c: &MonorepoClient,
    repo_name: &str,
) -> Result<String> {
    if let Some(b) = cli_branch {
        return Ok(b.to_string());
    }
    if let Some(b) = &cfg.branch {
        return Ok(b.clone());
    }
    let info = c.get_repo(repo_name).await?;
    Ok(info.default_branch)
}

/// Resolve a user-supplied commit id: full UUID or unique hex prefix.
/// Searches commit lists across all branches.
pub async fn resolve_commit_id(c: &MonorepoClient, repo_name: &str, s: &str) -> Result<Uuid> {
    if let Ok(u) = Uuid::parse_str(s) {
        return Ok(u);
    }
    let needle = s.to_lowercase();
    if needle.len() < 4 {
        bail!("id prefix `{s}` too short (need at least 4 chars)");
    }
    let branches = c.list_branches(repo_name).await?;
    let mut found: Option<Uuid> = None;
    for b in branches.items {
        let page = c.list_commits(repo_name, Some(&b.name), 500).await?;
        for ci in page.items {
            if ci.id.to_string().to_lowercase().starts_with(&needle) {
                if found.is_some_and(|f| f != ci.id) {
                    bail!("ambiguous commit id `{s}`");
                }
                found = Some(ci.id);
            }
        }
    }
    found.with_context(|| format!("no commit matching `{s}`"))
}

/// Resolve a change id: full UUID or unique hex prefix.
pub async fn resolve_change_id(c: &MonorepoClient, repo_name: &str, s: &str) -> Result<Uuid> {
    if let Ok(u) = Uuid::parse_str(s) {
        return Ok(u);
    }
    let needle = s.to_lowercase();
    if needle.len() < 4 {
        bail!("id prefix `{s}` too short (need at least 4 chars)");
    }
    let page = c.list_changes(repo_name, None).await?;
    let mut found: Option<Uuid> = None;
    for ch in page.items {
        if ch.id.to_string().to_lowercase().starts_with(&needle) {
            if found.is_some_and(|f| f != ch.id) {
                bail!("ambiguous change id `{s}`");
            }
            found = Some(ch.id);
        }
    }
    found.with_context(|| format!("no change matching `{s}`"))
}

fn ts(t: i64) -> String {
    OffsetDateTime::from_unix_timestamp(t)
        .map(|d| {
            d.format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default()
        })
        .unwrap_or_else(|_| t.to_string())
}

fn short_id(id: Uuid) -> String {
    id.to_string()[..8].to_string()
}

// ---------- formatting helpers ----------

pub fn print_ls(listing: &DirListing) {
    for e in &listing.entries {
        if e.is_dir {
            println!("{}/", e.name);
        } else {
            println!("{}\t{}", e.name, e.size);
        }
    }
}

fn op_symbol(op: &Op) -> &'static str {
    match op {
        Op::Add => "A",
        Op::Modify => "M",
        Op::Delete => "D",
        Op::Rename => "R",
    }
}

fn render_file_diff(fc: &FileChange) -> String {
    let mut out = String::new();
    let path_display = match &fc.old_path {
        Some(old) => format!("{old} -> {}", fc.path),
        None => fc.path.clone(),
    };
    out.push_str(&format!("{} {}\n", op_symbol(&fc.op), path_display));
    // Render a unified-ish diff for text content.
    let old_text = fc.old.as_ref().and_then(|b| std::str::from_utf8(b).ok());
    let new_text = fc.new.as_ref().and_then(|b| std::str::from_utf8(b).ok());
    match (old_text, new_text, fc.op) {
        (Some(o), Some(n), _) => {
            let diff = similar::TextDiff::from_lines(o, n);
            for change in diff.iter_all_changes() {
                let sign = match change.tag() {
                    similar::ChangeTag::Delete => "-",
                    similar::ChangeTag::Insert => "+",
                    similar::ChangeTag::Equal => " ",
                };
                out.push_str(sign);
                out.push_str(&change.to_string());
                if !change.to_string().ends_with('\n') {
                    out.push('\n');
                }
            }
        }
        _ => {
            if let Some(o) = &fc.old {
                out.push_str(&format!("- (binary or non-utf8, {} bytes)\n", o.len()));
            }
            if let Some(n) = &fc.new {
                out.push_str(&format!("+ (binary or non-utf8, {} bytes)\n", n.len()));
            }
        }
    }
    out
}

pub fn print_commit_diff(changes: &[FileChange]) {
    for fc in changes {
        print!("{}", render_file_diff(fc));
    }
}

// ---------- session / pending helpers ----------

fn pending_key(cfg: &Config) -> Result<(String, String, String)> {
    let srv = cfg.active_server()?;
    let repo = cfg.current_repo()?;
    let branch = cfg.branch.clone().unwrap_or_else(|| "main".into());
    Ok((srv.name, repo, branch))
}

fn load_pending(cfg: &Config) -> Result<PendingOps> {
    let (s, r, b) = pending_key(cfg)?;
    PendingOps::load(&s, &r, &b)
}

fn save_pending(cfg: &Config, p: &PendingOps) -> Result<()> {
    let (s, r, b) = pending_key(cfg)?;
    p.save(&s, &r, &b)
}

fn add_pending(cfg: &Config, item: PendingItem) -> Result<()> {
    let mut p = load_pending(cfg)?;
    // Replace existing item for the same path/session.
    let path_of = |i: &PendingItem| match i {
        PendingItem::Session { path, .. } => Some(path.clone()),
        PendingItem::Op { path, .. } => Some(path.clone()),
    };
    let new_path = path_of(&item);
    p.items.retain(|i| path_of(i) != new_path);
    p.items.push(item);
    save_pending(cfg, &p)
}

// ---------- commands ----------

pub async fn cmd_init() -> Result<()> {
    let dir = crate::config::config_dir();
    std::fs::create_dir_all(&dir)?;
    let path = crate::config::config_path();
    if path.exists() {
        println!("config already exists at {}", path.display());
    } else {
        Config::default().save()?;
        println!("initialized monorepo config at {}", path.display());
    }
    println!("next: `monorepo login --server default --url http://HOST:PORT --username USER --password PASS`");
    Ok(())
}

pub async fn cmd_login(
    server: &str,
    url: Option<&str>,
    username: Option<&str>,
    password: Option<&str>,
    token: Option<&str>,
) -> Result<()> {
    let mut cfg = Config::load()?;
    if let Some(t) = token {
        let u = url.unwrap_or("http://localhost:8080");
        cfg.servers.insert(
            server.to_string(),
            crate::config::ServerEntry {
                name: server.to_string(),
                url: u.to_string(),
                token: Some(t.to_string()),
                username: username.map(|s| s.to_string()),
            },
        );
        cfg.current_server = Some(server.to_string());
        cfg.save()?;
        println!("stored token for server `{server}`");
        return Ok(());
    }
    let (u, p) = match (username, password) {
        (Some(u), Some(p)) => (u, p),
        _ => bail!("provide --username and --password, or --token"),
    };
    // Need URL: from arg or existing config.
    let url = match url {
        Some(x) => x.to_string(),
        None => cfg
            .servers
            .get(server)
            .map(|s| s.url.clone())
            .context("no URL known for this server; pass --url")?,
    };
    let client = MonorepoClient::new(&url, None)?;
    let resp = client.login(u, p).await?;
    cfg.servers.insert(
        server.to_string(),
        crate::config::ServerEntry {
            name: server.to_string(),
            url,
            token: Some(resp.token),
            username: Some(resp.user.username.clone()),
        },
    );
    cfg.current_server = Some(server.to_string());
    cfg.save()?;
    println!("logged in as {} ({})", resp.user.username, resp.user.kind);
    Ok(())
}

pub async fn cmd_logout() -> Result<()> {
    let mut cfg = Config::load()?;
    let c = client(&cfg).await?;
    c.logout().await?;
    if let Some(name) = &cfg.current_server {
        if let Some(s) = cfg.servers.get_mut(name) {
            s.token = None;
        }
        cfg.save()?;
    }
    println!("logged out");
    Ok(())
}

pub async fn cmd_connect(
    repo_name: &str,
    server: Option<&str>,
    branch: Option<&str>,
) -> Result<()> {
    let mut cfg = Config::load()?;
    if let Some(s) = server {
        cfg.current_server = Some(s.to_string());
    }
    let c = client(&cfg).await?;
    let info = c.get_repo(repo_name).await?;
    cfg.repo = Some(info.name.clone());
    if let Some(b) = branch {
        cfg.branch = Some(b.to_string());
    } else {
        cfg.branch = Some(info.default_branch.clone());
    }
    cfg.save()?;
    println!(
        "connected to {} (default branch: {})",
        info.name, info.default_branch
    );
    Ok(())
}

pub async fn cmd_repo_create(
    name: &str,
    description: &str,
    public: bool,
    auto: bool,
) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = c
        .create_repo(&CreateRepoRequest {
            name: name.into(),
            description: description.into(),
            visibility: if public {
                Visibility::Public
            } else {
                Visibility::Private
            },
            approval_policy: if auto {
                ApprovalPolicy::Auto
            } else {
                ApprovalPolicy::Manual
            },
        })
        .await?;
    println!(
        "created repository {} ({})",
        repo.name,
        repo.visibility_str()
    );
    Ok(())
}

trait VisStr {
    fn visibility_str(&self) -> &'static str;
}
impl VisStr for RepoInfo {
    fn visibility_str(&self) -> &'static str {
        match self.visibility {
            Visibility::Public => "public",
            Visibility::Private => "private",
        }
    }
}

pub async fn cmd_repo_list() -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let page = c.list_repos().await?;
    for r in page.items {
        println!(
            "{:<20} {:<8} {:<8} {}",
            r.name,
            r.visibility_str(),
            r.approval_policy_str(),
            r.description
        );
    }
    Ok(())
}

trait PolStr {
    fn approval_policy_str(&self) -> &'static str;
}
impl PolStr for RepoInfo {
    fn approval_policy_str(&self) -> &'static str {
        match self.approval_policy {
            ApprovalPolicy::Auto => "auto",
            ApprovalPolicy::Manual => "manual",
        }
    }
}

pub async fn cmd_repo_info(name: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let n = name.map(|s| s.to_string()).unwrap_or(repo(&cfg)?);
    let r = c.get_repo(&n).await?;
    println!("name:          {}", r.name);
    println!("description:   {}", r.description);
    println!("visibility:    {}", r.visibility_str());
    println!("approval:      {}", r.approval_policy_str());
    println!("default branch:{}", r.default_branch);
    println!("created:       {} by {}", ts(r.created_at), r.created_by);
    Ok(())
}

pub async fn cmd_ls(path: Option<&str>, branch: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let b = resolve_branch(&cfg, branch, &c, &repo).await?;
    let listing = c.ls(&repo, Some(&b), path.unwrap_or("")).await?;
    print_ls(&listing);
    Ok(())
}

pub async fn cmd_cat(path: &str, branch: Option<&str>, output: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let b = resolve_branch(&cfg, branch, &c, &repo).await?;
    let f = c.read_file(&repo, Some(&b), path).await?;
    let data = b64d(&f.content_base64)?;
    match output {
        Some(o) => {
            std::fs::write(o, &data)?;
            eprintln!("wrote {} ({} bytes)", o, data.len());
        }
        None => {
            let stdout = std::io::stdout();
            let mut h = stdout.lock();
            h.write_all(&data)?;
        }
    }
    Ok(())
}

/// Open a session and stage `content` server-side; record it as pending.
async fn stage_session(
    cfg: &Config,
    c: &MonorepoClient,
    repo_name: &str,
    branch_name: &str,
    path: &str,
    content: &[u8],
) -> Result<()> {
    let resp = c.open_session(repo_name, branch_name, path).await?;
    let id_str = resp["session"]["id"].as_str().context("no session id")?;
    let id = Uuid::parse_str(id_str)?;
    c.put_session(repo_name, id, content).await?;
    add_pending(
        cfg,
        PendingItem::Session {
            id: id.to_string(),
            path: path.to_string(),
        },
    )?;
    println!("staged `{path}` in session {id} — run `monorepo commit -m \"msg\"` to submit");
    Ok(())
}

/// Open an edit session, run $EDITOR, stage the result.
async fn edit_flow(
    cfg: &Config,
    c: &MonorepoClient,
    repo_name: &str,
    branch_name: &str,
    path: &str,
) -> Result<()> {
    let resp = c.open_session(repo_name, branch_name, path).await?;
    let session = &resp["session"];
    let id_str = session["id"].as_str().context("no session id")?;
    let id = Uuid::parse_str(id_str)?;
    let content_b64 = resp["content_base64"].as_str().unwrap_or("");
    let mut content = if content_b64.is_empty() {
        Vec::new()
    } else {
        b64d(content_b64)?
    };

    let editor = std::env::var("EDITOR")
        .or_else(|_| std::env::var("VISUAL"))
        .unwrap_or_else(|_| "vi".into());
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("monorepo-edit");
    std::fs::write(&file, &content)?;
    let status = ProcCommand::new(&editor).arg(&file).status()?;
    if !status.success() {
        // Still stage whatever is there? No — abort.
        let _ = c.close_session(repo_name, id).await;
        bail!("editor exited with {status}");
    }
    content = std::fs::read(&file)?;
    c.put_session(repo_name, id, &content).await?;
    add_pending(
        cfg,
        PendingItem::Session {
            id: id.to_string(),
            path: path.to_string(),
        },
    )?;
    println!("staged `{path}` in session {id} — run `monorepo commit -m \"msg\"` to submit");
    Ok(())
}

pub async fn cmd_edit(path: &str, branch: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let b = resolve_branch(&cfg, branch, &c, &repo).await?;
    edit_flow(&cfg, &c, &repo, &b, path).await
}

pub async fn cmd_write(
    path: &str,
    file: Option<&str>,
    stdin: bool,
    branch: Option<&str>,
) -> Result<()> {
    let data = if stdin {
        let mut buf = Vec::new();
        std::io::stdin().read_to_end(&mut buf)?;
        buf
    } else if let Some(f) = file {
        std::fs::read(f)?
    } else {
        bail!("provide --file PATH or --stdin");
    };
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let b = resolve_branch(&cfg, branch, &c, &repo).await?;
    stage_session(&cfg, &c, &repo, &b, path, &data).await
}

pub async fn cmd_rm(path: &str, branch: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let b = resolve_branch(&cfg, branch, &c, &repo).await?;
    // Verify file exists.
    let f = c.read_file(&repo, Some(&b), path).await?;
    let sha = f.sha256.clone();
    let _ = sha;
    add_pending(
        &cfg,
        PendingItem::Op {
            op: "delete".into(),
            path: path.to_string(),
            content_base64: None,
        },
    )?;
    println!("staged deletion of `{path}` — run `monorepo commit -m \"msg\"` to submit");
    Ok(())
}

pub async fn cmd_commit(message: Option<&str>, branch: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let b = resolve_branch(&cfg, branch, &c, &repo).await?;
    // pending file keyed by cfg.branch — but commit may target different branch;
    // use the pending file for the *current config branch context* is wrong if
    // --branch differs. We key pending by resolved branch: reload cfg branch.
    let mut pending = {
        let key_branch = cfg.branch.clone().unwrap_or_else(|| b.clone());
        let srv = cfg.active_server()?;
        PendingOps::load(&srv.name, &repo, &key_branch)?
    };
    if pending.items.is_empty() {
        bail!("nothing staged; use `monorepo edit`/`write`/`rm` first");
    }
    let mut ops = Vec::new();
    let mut session_ids = Vec::new();
    for item in pending.items.drain(..) {
        match item {
            PendingItem::Session { id, .. } => session_ids.push(Uuid::parse_str(&id)?),
            PendingItem::Op {
                op,
                path,
                content_base64,
            } => ops.push(ChangeOp {
                op,
                path,
                content_base64,
                base_sha256: None,
            }),
        }
    }
    let msg = message
        .map(|s| s.to_string())
        .unwrap_or_else(|| format!("Update {} file(s)", ops.len() + session_ids.len()));
    let change = c
        .submit_change(
            &repo,
            &SubmitChangeRequest {
                branch: b.clone(),
                message: msg,
                ops,
                session_ids,
            },
        )
        .await?;
    // Clear pending on success.
    let srv = cfg.active_server()?;
    let key_branch = cfg.branch.clone().unwrap_or_else(|| b.clone());
    PendingOps::default().save(&srv.name, &repo, &key_branch)?;
    match change.status {
        ChangeStatus::Approved => println!(
            "committed {} on {} (change {})",
            change.commit_id.map(short_id).unwrap_or_default(),
            change.branch,
            short_id(change.id)
        ),
        _ => println!(
            "submitted change {} on {} — pending approval",
            short_id(change.id),
            change.branch
        ),
    }
    Ok(())
}

pub async fn cmd_status(branch: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let pending = load_pending(&cfg)?;
    println!("staged items: {}", pending.items.len());
    for i in &pending.items {
        match i {
            PendingItem::Session { path, .. } => println!("  ~ {} (edit session)", path),
            PendingItem::Op { op, path, .. } => println!("  {} {}", op, path),
        }
    }
    let b = resolve_branch(&cfg, branch, &c, &repo).await?;
    let changes = c.list_changes(&repo, Some("pending")).await?;
    let mine: Vec<_> = changes.items.iter().filter(|ch| ch.branch == b).collect();
    println!("pending changes on {}: {}", b, mine.len());
    for ch in mine.iter().take(10) {
        println!("  {} {} by {}", short_id(ch.id), ch.message, ch.author);
    }
    Ok(())
}

pub async fn cmd_reset(path: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let mut pending = load_pending(&cfg)?;
    let before = pending.items.len();
    pending.items.retain(|i| match (path, i) {
        (Some(p), PendingItem::Session { path: ip, .. }) => ip != p,
        (Some(p), PendingItem::Op { path: ip, .. }) => ip != p,
        _ => false,
    });
    // close sessions being removed
    for i in pending.items.iter() {
        let _ = i;
    }
    save_pending(&cfg, &pending)?;
    println!("cleared {} staged item(s)", before - pending.items.len());
    let _ = (c, repo);
    Ok(())
}

pub async fn cmd_branch_list() -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let page = c.list_branches(&repo).await?;
    for b in page.items {
        let head = b.head_commit.map(short_id).unwrap_or_else(|| "-".into());
        println!(
            "{:<20} {:<10} {}{}",
            b.name,
            head,
            if b.is_default { "(default) " } else { "" },
            if b.protected { "(protected)" } else { "" }
        );
    }
    Ok(())
}

pub async fn cmd_branch_create(name: &str, from: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let b = c
        .create_branch(
            &repo,
            &CreateBranchRequest {
                name: name.into(),
                from_branch: from.map(|s| s.to_string()),
                from_commit: None,
            },
        )
        .await?;
    println!(
        "created branch {} at {}",
        b.name,
        b.head_commit.map(short_id).unwrap_or_default()
    );
    Ok(())
}

pub async fn cmd_branch_delete(name: &str) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    c.delete_branch(&repo, name).await?;
    println!("deleted branch {}", name);
    Ok(())
}

pub async fn cmd_branch_switch(name: &str) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    // verify exists
    c.list_branches(&repo)
        .await?
        .items
        .iter()
        .find(|b| b.name == name)
        .with_context(|| format!("branch `{name}` not found"))?;
    let mut cfg = cfg;
    cfg.branch = Some(name.to_string());
    cfg.save()?;
    println!("switched to branch {}", name);
    Ok(())
}

pub async fn cmd_branch_compare(a: &str, b: &str) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let r = c.compare(&repo, a, b).await?;
    println!(
        "merge base: {}",
        r.merge_base.map(short_id).unwrap_or_else(|| "none".into())
    );
    println!(
        "ahead {} / behind {} commits, {} file(s) changed",
        r.ahead, r.behind, r.files_changed
    );
    for fc in &r.diff {
        print!("{}", render_file_diff(fc));
    }
    Ok(())
}

pub async fn cmd_log(branch: Option<&str>, limit: usize) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let b = resolve_branch(&cfg, branch, &c, &repo).await?;
    let page = c.list_commits(&repo, Some(&b), limit).await?;
    for ci in page.items {
        println!(
            "{} {} {} {}",
            short_id(ci.id),
            ts(ci.timestamp),
            ci.author,
            ci.message.lines().next().unwrap_or("")
        );
    }
    Ok(())
}

pub async fn cmd_show(id: &str) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let id = resolve_commit_id(&c, &repo, id).await?;
    let d = c.get_commit(&repo, id).await?;
    println!("commit {}", d.info.id);
    println!(
        "parents:  {}",
        d.info
            .parents
            .iter()
            .map(|p| short_id(*p))
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!("branch:   {}", d.info.branch);
    println!("author:   {} ({})", d.info.author, d.info.client);
    println!("date:     {}", ts(d.info.timestamp));
    println!("message:  {}", d.info.message);
    println!(
        "files:    {}  +{} -{} bytes",
        d.info.files_changed, d.info.additions, d.info.deletions
    );
    println!();
    print_commit_diff(&d.changes);
    Ok(())
}

pub async fn cmd_diff(id: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    match id {
        Some(s) => {
            let cid = resolve_commit_id(&c, &repo, s).await?;
            let d = c.get_commit(&repo, cid).await?;
            print_commit_diff(&d.changes);
        }
        None => {
            // Diff of staged/pending? Show pending change diffs.
            let changes = c.list_changes(&repo, Some("pending")).await?;
            if changes.items.is_empty() {
                println!("no pending changes");
                return Ok(());
            }
            for ch in changes.items {
                println!("--- change {} ({}) ---", short_id(ch.id), ch.message);
                let d = c.change_diff(&repo, ch.id).await?;
                print_commit_diff(&d);
            }
        }
    }
    Ok(())
}

pub async fn cmd_diff_delete(id: &str) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let id = resolve_commit_id(&c, &repo, id).await?;
    eprintln!(
        "WARNING: permanently deleting the diff record for commit {id}. \
         Historical restoration of this commit will become impossible."
    );
    c.delete_commit_diff(&repo, id).await?;
    println!(
        "deleted diff for commit {} — historical restoration is now impossible",
        id
    );
    Ok(())
}

pub async fn cmd_revert(id: &str, branch: Option<&str>, message: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let id = resolve_commit_id(&c, &repo, id).await?;
    let b = resolve_branch(&cfg, branch, &c, &repo).await?;
    let change = c
        .revert_commit(&repo, id, &b, message.map(|s| s.to_string()))
        .await?;
    match change.status {
        ChangeStatus::Approved => println!(
            "reverted {} -> commit {}",
            short_id(id),
            change.commit_id.map(short_id).unwrap_or_default()
        ),
        _ => println!(
            "revert submitted as change {} — pending approval",
            short_id(change.id)
        ),
    }
    Ok(())
}

pub async fn cmd_changes(status: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let page = c.list_changes(&repo, status).await?;
    for ch in page.items {
        println!(
            "{} [{:<8}] {:<10} {} by {}",
            short_id(ch.id),
            format!("{:?}", ch.status).to_lowercase(),
            ch.branch,
            ch.message,
            ch.author
        );
    }
    Ok(())
}

pub async fn cmd_approve(id: &str) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let id = resolve_change_id(&c, &repo, id).await?;
    let r = c.approve_change(&repo, id).await?;
    println!(
        "approved change {} -> commit {}",
        short_id(id),
        r["commit_id"].as_str().unwrap_or("?")
    );
    Ok(())
}

pub async fn cmd_reject(id: &str, reason: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let id = resolve_change_id(&c, &repo, id).await?;
    c.reject_change(&repo, id, reason.unwrap_or("")).await?;
    println!("rejected change {}", short_id(id));
    Ok(())
}

pub async fn cmd_merge(
    source: &str,
    target: Option<&str>,
    as_change: bool,
    strategy: Option<&str>,
) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let t = match target {
        Some(x) => x.to_string(),
        None => resolve_branch(&cfg, None, &c, &repo).await?,
    };
    let strat = strategy.map(|s| match s {
        "ours" => MergeStrategy::Ours,
        "theirs" => MergeStrategy::Theirs,
        _ => MergeStrategy::Merge,
    });
    let r = c
        .merge(
            &repo,
            &crate::client::MergeRequestBody {
                source_branch: source.into(),
                target_branch: t.clone(),
                message: None,
                strategy: strat,
                as_change,
            },
        )
        .await?;
    if as_change {
        println!(
            "merge submitted as change {}",
            r["change"]["id"].as_str().unwrap_or("?")
        );
    } else {
        println!(
            "merged {} into {} -> commit {}",
            source,
            t,
            r["commit_id"].as_str().unwrap_or("?")
        );
    }
    Ok(())
}

// ---------- pull requests ----------

pub async fn cmd_pr_create(title: &str, head: &str, base: &str, body: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let pr = c
        .create_pr(
            &repo,
            &CreatePrRequest {
                title: title.into(),
                body: body.unwrap_or("").into(),
                head_branch: head.into(),
                base_branch: base.into(),
            },
        )
        .await?;
    println!("created PR #{}: {}", pr.id, pr.title);
    Ok(())
}

pub async fn cmd_pr_list(state: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let page = c.list_prs(&repo, state).await?;
    for pr in page.items {
        println!(
            "#{:<5} [{:<7}] {} -> {}  {}",
            pr.id,
            format!("{:?}", pr.state).to_lowercase(),
            pr.head_branch,
            pr.base_branch,
            pr.title
        );
    }
    Ok(())
}

pub async fn cmd_pr_view(id: i64) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let pr = c.get_pr(&repo, id).await?;
    println!("PR #{}: {}", pr.id, pr.title);
    println!(
        "{} -> {}  state: {:?}",
        pr.head_branch, pr.base_branch, pr.state
    );
    println!("author: {}  created: {}", pr.author, ts(pr.created_at));
    if !pr.body.is_empty() {
        println!("\n{}", pr.body);
    }
    let reviews = c.list_reviews(&repo, id).await?;
    if !reviews.is_empty() {
        println!("\nreviews:");
        for r in reviews {
            println!(
                "  {} {}: {}",
                r.reviewer,
                format!("{:?}", r.state).to_lowercase(),
                r.body
            );
        }
    }
    let comments = c.list_pr_comments(&repo, id).await?;
    if !comments.is_empty() {
        println!("\ncomments:");
        for cm in comments {
            println!("  {} ({}): {}", cm.author, ts(cm.created_at), cm.body);
        }
    }
    Ok(())
}

pub async fn cmd_pr_review(
    id: i64,
    approve: bool,
    request_changes: bool,
    body: Option<&str>,
) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let state = if approve {
        ReviewState::Approved
    } else if request_changes {
        ReviewState::ChangesRequested
    } else {
        ReviewState::Commented
    };
    let r = c
        .create_review(
            &repo,
            id,
            &CreateReviewRequest {
                state,
                body: body.unwrap_or("").into(),
            },
        )
        .await?;
    println!(
        "review {} on PR #{}",
        format!("{:?}", r.state).to_lowercase(),
        id
    );
    Ok(())
}

pub async fn cmd_pr_comment(id: i64, body: &str) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    c.create_pr_comment(&repo, id, body).await?;
    println!("commented on PR #{}", id);
    Ok(())
}

pub async fn cmd_pr_merge(id: i64, strategy: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let strat = strategy.map(|s| match s {
        "ours" => MergeStrategy::Ours,
        "theirs" => MergeStrategy::Theirs,
        _ => MergeStrategy::Merge,
    });
    let r = c
        .merge_pr(
            &repo,
            id,
            &MergePrRequest {
                message: None,
                strategy: strat,
            },
        )
        .await?;
    println!("merged PR #{} -> commit {}", r.pr_id, short_id(r.commit_id));
    Ok(())
}

pub async fn cmd_pr_close(id: i64, reopen: bool) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    if reopen {
        c.reopen_pr(&repo, id).await?;
        println!("reopened PR #{}", id);
    } else {
        c.close_pr(&repo, id).await?;
        println!("closed PR #{}", id);
    }
    Ok(())
}

// ---------- issues ----------

pub async fn cmd_issue_create(
    title: &str,
    body: Option<&str>,
    labels: Vec<String>,
    assignees: Vec<String>,
) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let i = c
        .create_issue(
            &repo,
            &CreateIssueRequest {
                title: title.into(),
                body: body.unwrap_or("").into(),
                labels,
                assignees,
            },
        )
        .await?;
    println!("created issue #{}: {}", i.id, i.title);
    Ok(())
}

pub async fn cmd_issue_list(state: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let page = c.list_issues(&repo, state).await?;
    for i in page.items {
        println!(
            "#{:<5} [{:<7}] {}  {}",
            i.id,
            format!("{:?}", i.state).to_lowercase(),
            i.title,
            if i.labels.is_empty() {
                String::new()
            } else {
                format!("[{}]", i.labels.join(","))
            }
        );
    }
    Ok(())
}

pub async fn cmd_issue_view(id: i64) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let i = c.get_issue(&repo, id).await?;
    println!("issue #{}: {}", i.id, i.title);
    println!(
        "state: {:?}  author: {}  created: {}",
        i.state,
        i.author,
        ts(i.created_at)
    );
    if !i.labels.is_empty() {
        println!("labels: {}", i.labels.join(", "));
    }
    if !i.assignees.is_empty() {
        println!("assignees: {}", i.assignees.join(", "));
    }
    if !i.body.is_empty() {
        println!("\n{}", i.body);
    }
    let comments = c.list_issue_comments(&repo, id).await?;
    if !comments.is_empty() {
        println!("\ncomments:");
        for cm in comments {
            println!("  {} ({}): {}", cm.author, ts(cm.created_at), cm.body);
        }
    }
    Ok(())
}

pub async fn cmd_issue_comment(id: i64, body: &str) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    c.create_issue_comment(&repo, id, body).await?;
    println!("commented on issue #{}", id);
    Ok(())
}

pub async fn cmd_issue_close(id: i64, reopen: bool) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    c.update_issue(
        &repo,
        id,
        &UpdateIssueRequest {
            title: None,
            body: None,
            labels: None,
            assignees: None,
            state: Some(if reopen {
                IssueState::Open
            } else {
                IssueState::Closed
            }),
        },
    )
    .await?;
    println!(
        "{} issue #{}",
        if reopen { "reopened" } else { "closed" },
        id
    );
    Ok(())
}

// ---------- permissions ----------

pub async fn cmd_perms_list() -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let entries = c.list_permissions(&repo).await?;
    for e in entries {
        println!("{:<20} {}", e.username, e.permissions.join(", "));
    }
    Ok(())
}

pub async fn cmd_perms_grant(username: &str, perms: Vec<String>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    c.grant_permissions(
        &repo,
        &GrantRequest {
            username: username.into(),
            permissions: perms,
        },
    )
    .await?;
    println!("granted permissions to {}", username);
    Ok(())
}

pub async fn cmd_perms_revoke(username: &str, perms: Vec<String>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    c.revoke_permissions(&repo, username, perms).await?;
    println!("revoked permissions from {}", username);
    Ok(())
}

// ---------- pull ----------

pub async fn cmd_pull(dir: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let c = client(&cfg).await?;
    let repo = repo(&cfg)?;
    let b = resolve_branch(&cfg, None, &c, &repo).await?;
    let tar_bytes = c.archive_bytes(&repo, Some(&b)).await?;
    let dest = dir
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(&repo));
    std::fs::create_dir_all(&dest)?;
    let mut archive = tar::Archive::new(std::io::Cursor::new(tar_bytes));
    let mut count = 0usize;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_path_buf();
        // Path safety: entries are repo-relative; reject anything escaping.
        let rel = path.to_str().context("non-utf8 path in archive")?;
        monorepo_core::pathutil::validate_rel_path(rel).context("unsafe path in archive")?;
        let out = dest.join(&path);
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::File::create(&out)?;
        std::io::copy(&mut entry, &mut f)?;
        count += 1;
    }
    println!("pulled {} ({} files) into {}", b, count, dest.display());
    Ok(())
}

// ---------- server ----------

pub async fn cmd_server_init(data_dir: &Path, admin_user: &str, admin_pass: &str) -> Result<()> {
    let token = monorepo_server::init_data_dir(data_dir, admin_user, admin_pass)?;
    println!("initialized server data at {}", data_dir.display());
    println!("admin user: {admin_user}");
    println!(
        "bootstrap admin token (also in {}/admin-token):",
        data_dir.display()
    );
    println!("  {token}");
    println!(
        "start with: monorepo server start --data-dir {}",
        data_dir.display()
    );
    Ok(())
}

pub async fn cmd_server_start(
    data_dir: &Path,
    host: &str,
    port: u16,
    tls_cert: Option<&Path>,
    tls_key: Option<&Path>,
) -> Result<()> {
    monorepo_server::serve(monorepo_server::ServerConfig {
        data_dir: data_dir.to_path_buf(),
        host: host.to_string(),
        port,
        tls_cert: tls_cert.map(|p| p.to_path_buf()),
        tls_key: tls_key.map(|p| p.to_path_buf()),
    })
    .await
}

pub async fn cmd_server_status(url: Option<&str>) -> Result<()> {
    let cfg = Config::load()?;
    let u = url
        .map(|s| s.to_string())
        .or_else(|| {
            cfg.servers
                .get(cfg.current_server.as_deref().unwrap_or("default"))
                .map(|s| s.url.clone())
        })
        .unwrap_or_else(|| "http://localhost:8080".into());
    let c = MonorepoClient::new(&u, None)?;
    match c.server_info().await {
        Ok(info) => println!(
            "{} v{} (protocol {}) at {}",
            info.name, info.version, info.protocol, u
        ),
        Err(e) => {
            println!("no server responding at {u}: {e}");
            std::process::exit(1);
        }
    }
    Ok(())
}

pub async fn cmd_server_add_user(
    data_dir: &Path,
    username: &str,
    password: &str,
    kind: &str,
    admin: bool,
) -> Result<()> {
    let db = monorepo_server::db::Db::open(&data_dir.join("monorepo.db"))?;
    if db.user_exists(username)? {
        bail!("user `{username}` already exists");
    }
    let hash = monorepo_server::auth::hash_password(password);
    db.create_user(username, &hash, kind, admin)?;
    println!(
        "created {} user `{}`{}",
        if admin { "admin" } else { kind },
        username,
        if admin { " (admin)" } else { "" }
    );
    Ok(())
}
