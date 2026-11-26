//! SQLite-backed metadata store for the Monorepo server.
//!
//! The database holds everything that is *not* file content: users, tokens,
//! repositories, branches, pending changes, editing sessions, pull requests,
//! reviews, comments, issues, permissions and the audit log. Commit diffs
//! themselves live as MNRD files under each repo's storage directory (see
//! `monorepo_core::storage`).

use anyhow::Result;
use rusqlite::{params, Connection};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use uuid::Uuid;

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[derive(Debug, Clone)]
pub struct UserRow {
    pub username: String,
    pub pass_hash: String,
    pub kind: String,
    pub is_admin: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct RepoRow {
    pub name: String,
    pub description: String,
    pub visibility: String,
    pub approval_policy: String,
    pub default_branch: String,
    pub created_at: i64,
    pub created_by: String,
    pub data_dir: String,
}

#[derive(Debug, Clone)]
pub struct BranchRow {
    pub repo: String,
    pub name: String,
    pub head_commit: Option<Uuid>,
    pub is_default: bool,
    pub protected: bool,
    pub created_at: i64,
    pub created_by: String,
}

#[derive(Debug, Clone)]
pub struct ChangeRow {
    pub id: Uuid,
    pub repo: String,
    pub branch: String,
    pub message: String,
    pub author: String,
    pub client: String,
    pub status: String,
    pub commit_id: Option<Uuid>,
    pub created_at: i64,
    pub decided_at: Option<i64>,
    pub decided_by: Option<String>,
    pub reject_reason: Option<String>,
    /// JSON-serialized Vec<api::ChangeOp>
    pub ops_json: String,
    /// JSON map path -> expected base sha256 (hex) or null, captured at submit.
    pub base_hashes_json: String,
    /// Branch head commit at submission time (for diff display).
    pub base_commit: Option<Uuid>,
    pub merge_source_head: Option<Uuid>,
    pub merge_source_branch: Option<String>,
    pub merge_strategy: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SessionRow {
    pub id: Uuid,
    pub repo: String,
    pub branch: String,
    pub path: String,
    pub base_sha256: Option<String>,
    pub staged_content: Option<Vec<u8>>,
    pub staged_sha256: Option<String>,
    pub created_by: String,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone)]
pub struct PrRow {
    pub id: i64,
    pub repo: String,
    pub title: String,
    pub body: String,
    pub head_branch: String,
    pub base_branch: String,
    pub author: String,
    pub state: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub merge_commit: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct ReviewRow {
    pub id: i64,
    pub pr_id: i64,
    pub reviewer: String,
    pub state: String,
    pub body: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct CommentRow {
    pub id: i64,
    pub pr_id: Option<i64>,
    pub issue_id: Option<i64>,
    pub author: String,
    pub body: String,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct IssueRow {
    pub id: i64,
    pub repo: String,
    pub title: String,
    pub body: String,
    pub labels_json: String,
    pub assignees_json: String,
    pub state: String,
    pub author: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone)]
pub struct AuditRow {
    pub id: i64,
    pub repo: String,
    pub actor: String,
    pub action: String,
    pub detail: String,
    pub created_at: i64,
}

pub struct Db {
    conn: Mutex<Connection>,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS users (
    username TEXT PRIMARY KEY,
    pass_hash TEXT NOT NULL,
    kind TEXT NOT NULL DEFAULT 'user',
    is_admin INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS tokens (
    token_hash TEXT PRIMARY KEY,
    username TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS repos (
    name TEXT PRIMARY KEY,
    description TEXT NOT NULL DEFAULT '',
    visibility TEXT NOT NULL DEFAULT 'private',
    approval_policy TEXT NOT NULL DEFAULT 'manual',
    default_branch TEXT NOT NULL DEFAULT 'main',
    created_at INTEGER NOT NULL,
    created_by TEXT NOT NULL,
    data_dir TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS branches (
    repo TEXT NOT NULL,
    name TEXT NOT NULL,
    head_commit TEXT,
    is_default INTEGER NOT NULL DEFAULT 0,
    protected INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    created_by TEXT NOT NULL,
    PRIMARY KEY (repo, name)
);
CREATE TABLE IF NOT EXISTS permissions (
    repo TEXT NOT NULL,
    username TEXT NOT NULL,
    perm TEXT NOT NULL,
    PRIMARY KEY (repo, username, perm)
);
CREATE TABLE IF NOT EXISTS changes (
    id TEXT PRIMARY KEY,
    repo TEXT NOT NULL,
    branch TEXT NOT NULL,
    message TEXT NOT NULL,
    author TEXT NOT NULL,
    client TEXT NOT NULL DEFAULT '',
    status TEXT NOT NULL DEFAULT 'pending',
    commit_id TEXT,
    created_at INTEGER NOT NULL,
    decided_at INTEGER,
    decided_by TEXT,
    reject_reason TEXT,
    ops_json TEXT NOT NULL,
    base_hashes_json TEXT NOT NULL DEFAULT '{}',
    merge_source_head TEXT,
    merge_source_branch TEXT,
    merge_strategy TEXT,
    base_commit TEXT
);
CREATE INDEX IF NOT EXISTS idx_changes_repo ON changes(repo, status);
CREATE TABLE IF NOT EXISTS sessions (
    id TEXT PRIMARY KEY,
    repo TEXT NOT NULL,
    branch TEXT NOT NULL,
    path TEXT NOT NULL,
    base_sha256 TEXT,
    staged_content BLOB,
    staged_sha256 TEXT,
    created_by TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS pull_requests (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    head_branch TEXT NOT NULL,
    base_branch TEXT NOT NULL,
    author TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'open',
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    merge_commit TEXT
);
CREATE INDEX IF NOT EXISTS idx_prs_repo ON pull_requests(repo, state);
CREATE TABLE IF NOT EXISTS reviews (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pr_id INTEGER NOT NULL,
    reviewer TEXT NOT NULL,
    state TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS comments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    pr_id INTEGER,
    issue_id INTEGER,
    author TEXT NOT NULL,
    body TEXT NOT NULL,
    created_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS issues (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo TEXT NOT NULL,
    title TEXT NOT NULL,
    body TEXT NOT NULL DEFAULT '',
    labels_json TEXT NOT NULL DEFAULT '[]',
    assignees_json TEXT NOT NULL DEFAULT '[]',
    state TEXT NOT NULL DEFAULT 'open',
    author TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_issues_repo ON issues(repo, state);
CREATE TABLE IF NOT EXISTS audit (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo TEXT NOT NULL DEFAULT '',
    actor TEXT NOT NULL,
    action TEXT NOT NULL,
    detail TEXT NOT NULL DEFAULT '',
    created_at INTEGER NOT NULL
);
"#;

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;
        conn.execute_batch(SCHEMA)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    // ---------- users ----------

    pub fn create_user(
        &self,
        username: &str,
        pass_hash: &str,
        kind: &str,
        is_admin: bool,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO users (username, pass_hash, kind, is_admin, created_at) VALUES (?1,?2,?3,?4,?5)",
            params![username, pass_hash, kind, is_admin as i64, now()],
        )?;
        Ok(())
    }

    pub fn get_user(&self, username: &str) -> Result<Option<UserRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT username, pass_hash, kind, is_admin, created_at FROM users WHERE username=?1",
        )?;
        let mut rows = stmt.query(params![username])?;
        Ok(rows.next()?.map(|r| UserRow {
            username: r.get(0).unwrap(),
            pass_hash: r.get(1).unwrap(),
            kind: r.get(2).unwrap(),
            is_admin: r.get::<_, i64>(3).unwrap() != 0,
            created_at: r.get(4).unwrap(),
        }))
    }

    pub fn user_exists(&self, username: &str) -> Result<bool> {
        Ok(self.get_user(username)?.is_some())
    }

    pub fn list_users(&self) -> Result<Vec<UserRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT username, pass_hash, kind, is_admin, created_at FROM users ORDER BY username",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(UserRow {
                username: r.get(0)?,
                pass_hash: r.get(1)?,
                kind: r.get(2)?,
                is_admin: r.get::<_, i64>(3)? != 0,
                created_at: r.get(4)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---------- tokens ----------

    /// Store a token by its SHA-256 hash; returns nothing (raw token is only
    /// ever returned to the caller once).
    pub fn create_token(&self, token_hash: &str, username: &str, ttl_secs: i64) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO tokens (token_hash, username, created_at, expires_at, revoked) VALUES (?1,?2,?3,?4,0)",
            params![token_hash, username, now(), now() + ttl_secs],
        )?;
        Ok(())
    }

    /// Look up a raw bearer token. Returns the username if valid.
    pub fn lookup_token(&self, token_hash: &str) -> Result<Option<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT username, expires_at, revoked FROM tokens WHERE token_hash=?1")?;
        let mut rows = stmt.query(params![token_hash])?;
        Ok(rows.next()?.and_then(|r| {
            let username: String = r.get(0).ok()?;
            let expires: i64 = r.get(1).ok()?;
            let revoked: i64 = r.get(2).ok()?;
            if revoked != 0 || expires < now() {
                None
            } else {
                Some(username)
            }
        }))
    }

    pub fn revoke_token(&self, token_hash: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tokens SET revoked=1 WHERE token_hash=?1",
            params![token_hash],
        )?;
        Ok(())
    }

    pub fn revoke_all_user_tokens(&self, username: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE tokens SET revoked=1 WHERE username=?1",
            params![username],
        )?;
        Ok(())
    }

    // ---------- repos ----------

    pub fn create_repo(&self, repo: &RepoRow) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO repos (name, description, visibility, approval_policy, default_branch, created_at, created_by, data_dir) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
            params![
                repo.name,
                repo.description,
                repo.visibility,
                repo.approval_policy,
                repo.default_branch,
                repo.created_at,
                repo.created_by,
                repo.data_dir
            ],
        )?;
        Ok(())
    }

    fn repo_from_row(r: &rusqlite::Row) -> rusqlite::Result<RepoRow> {
        Ok(RepoRow {
            name: r.get(0)?,
            description: r.get(1)?,
            visibility: r.get(2)?,
            approval_policy: r.get(3)?,
            default_branch: r.get(4)?,
            created_at: r.get(5)?,
            created_by: r.get(6)?,
            data_dir: r.get(7)?,
        })
    }

    const REPO_COLS: &str =
        "name, description, visibility, approval_policy, default_branch, created_at, created_by, data_dir";

    pub fn get_repo(&self, name: &str) -> Result<Option<RepoRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM repos WHERE name=?1",
            Self::REPO_COLS
        ))?;
        let mut rows = stmt.query(params![name])?;
        Ok(rows.next()?.map(|r| Self::repo_from_row(r).unwrap()))
    }

    pub fn list_repos(&self) -> Result<Vec<RepoRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM repos ORDER BY name",
            Self::REPO_COLS
        ))?;
        let rows = stmt.query_map([], Self::repo_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn update_repo(
        &self,
        name: &str,
        description: Option<&str>,
        visibility: Option<&str>,
        approval_policy: Option<&str>,
        default_branch: Option<&str>,
    ) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let mut sets = Vec::new();
        let mut vals: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();
        if let Some(d) = description {
            sets.push("description=?");
            vals.push(Box::new(d.to_string()));
        }
        if let Some(v) = visibility {
            sets.push("visibility=?");
            vals.push(Box::new(v.to_string()));
        }
        if let Some(p) = approval_policy {
            sets.push("approval_policy=?");
            vals.push(Box::new(p.to_string()));
        }
        if let Some(b) = default_branch {
            sets.push("default_branch=?");
            vals.push(Box::new(b.to_string()));
        }
        if sets.is_empty() {
            return Ok(self.get_repo(name)?.is_some());
        }
        let sql = format!("UPDATE repos SET {} WHERE name=?", sets.join(", "));
        let n = conn.execute(
            &sql,
            rusqlite::params_from_iter(vals.iter().map(|v| v.as_ref())),
        )?;
        Ok(n > 0)
    }

    // ---------- branches ----------

    pub fn create_branch(&self, b: &BranchRow) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO branches (repo,name,head_commit,is_default,protected,created_at,created_by) VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                b.repo,
                b.name,
                b.head_commit.map(|u| u.to_string()),
                b.is_default as i64,
                b.protected as i64,
                b.created_at,
                b.created_by
            ],
        )?;
        Ok(())
    }

    fn branch_from_row(r: &rusqlite::Row) -> rusqlite::Result<BranchRow> {
        let head: Option<String> = r.get(2)?;
        Ok(BranchRow {
            repo: r.get(0)?,
            name: r.get(1)?,
            head_commit: head.and_then(|s| Uuid::parse_str(&s).ok()),
            is_default: r.get::<_, i64>(3)? != 0,
            protected: r.get::<_, i64>(4)? != 0,
            created_at: r.get(5)?,
            created_by: r.get(6)?,
        })
    }

    const BRANCH_COLS: &str =
        "repo, name, head_commit, is_default, protected, created_at, created_by";

    pub fn get_branch(&self, repo: &str, name: &str) -> Result<Option<BranchRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM branches WHERE repo=?1 AND name=?2",
            Self::BRANCH_COLS
        ))?;
        let mut rows = stmt.query(params![repo, name])?;
        Ok(rows.next()?.map(|r| Self::branch_from_row(r).unwrap()))
    }

    pub fn list_branches(&self, repo: &str) -> Result<Vec<BranchRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM branches WHERE repo=?1 ORDER BY is_default DESC, name",
            Self::BRANCH_COLS
        ))?;
        let rows = stmt.query_map(params![repo], Self::branch_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn delete_branch(&self, repo: &str, name: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "DELETE FROM branches WHERE repo=?1 AND name=?2",
            params![repo, name],
        )?;
        Ok(n > 0)
    }

    pub fn update_branch_head(&self, repo: &str, name: &str, head: Uuid) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE branches SET head_commit=?3 WHERE repo=?1 AND name=?2",
            params![repo, name, head.to_string()],
        )?;
        Ok(())
    }

    pub fn set_branch_protected(&self, repo: &str, name: &str, protected: bool) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE branches SET protected=?3 WHERE repo=?1 AND name=?2",
            params![repo, name, protected as i64],
        )?;
        Ok(())
    }

    // ---------- permissions ----------

    pub fn grant_perm(&self, repo: &str, username: &str, perm: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO permissions (repo, username, perm) VALUES (?1,?2,?3)",
            params![repo, username, perm],
        )?;
        Ok(())
    }

    pub fn revoke_perm(&self, repo: &str, username: &str, perm: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let n = conn.execute(
            "DELETE FROM permissions WHERE repo=?1 AND username=?2 AND perm=?3",
            params![repo, username, perm],
        )?;
        Ok(n > 0)
    }

    pub fn user_perms(&self, repo: &str, username: &str) -> Result<HashSet<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare("SELECT perm FROM permissions WHERE repo=?1 AND username=?2")?;
        let rows = stmt.query_map(params![repo, username], |r| r.get::<_, String>(0))?;
        Ok(rows.collect::<rusqlite::Result<HashSet<_>>>()?)
    }

    /// All permission grants in a repo: username -> sorted perm list.
    pub fn repo_permissions(&self, repo: &str) -> Result<Vec<(String, Vec<String>)>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT username, perm FROM permissions WHERE repo=?1 ORDER BY username, perm",
        )?;
        let rows = stmt.query_map(params![repo], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut map: HashMap<String, Vec<String>> = HashMap::new();
        for row in rows {
            let (u, p) = row?;
            map.entry(u).or_default().push(p);
        }
        Ok(map.into_iter().collect())
    }

    // ---------- changes ----------

    pub fn insert_change(&self, c: &ChangeRow) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO changes (id,repo,branch,message,author,client,status,commit_id,created_at,decided_at,decided_by,reject_reason,ops_json,base_hashes_json,merge_source_head,merge_source_branch,merge_strategy,base_commit) VALUES (?1,?2,?3,?4,?5,?6,'pending',NULL,?7,NULL,NULL,NULL,?8,?9,?10,?11,?12,?13)",
            params![
                c.id.to_string(),
                c.repo,
                c.branch,
                c.message,
                c.author,
                c.client,
                c.created_at,
                c.ops_json,
                c.base_hashes_json,
                c.merge_source_head.map(|u| u.to_string()),
                c.merge_source_branch,
                c.merge_strategy,
                c.base_commit.map(|u| u.to_string())
            ],
        )?;
        Ok(())
    }

    fn change_from_row(r: &rusqlite::Row) -> rusqlite::Result<ChangeRow> {
        let parse = |s: Option<String>| s.and_then(|x| Uuid::parse_str(&x).ok());
        Ok(ChangeRow {
            id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_default(),
            repo: r.get(1)?,
            branch: r.get(2)?,
            message: r.get(3)?,
            author: r.get(4)?,
            client: r.get(5)?,
            status: r.get(6)?,
            commit_id: parse(r.get(7)?),
            created_at: r.get(8)?,
            decided_at: r.get(9)?,
            decided_by: r.get(10)?,
            reject_reason: r.get(11)?,
            ops_json: r.get(12)?,
            base_hashes_json: r.get(13)?,
            merge_source_head: parse(r.get(14)?),
            merge_source_branch: r.get(15)?,
            merge_strategy: r.get(16)?,
            base_commit: parse(r.get(17)?),
        })
    }

    const CHANGE_COLS: &str = "id,repo,branch,message,author,client,status,commit_id,created_at,decided_at,decided_by,reject_reason,ops_json,base_hashes_json,merge_source_head,merge_source_branch,merge_strategy,base_commit";

    pub fn get_change(&self, id: Uuid) -> Result<Option<ChangeRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM changes WHERE id=?1",
            Self::CHANGE_COLS
        ))?;
        let mut rows = stmt.query(params![id.to_string()])?;
        Ok(rows.next()?.map(|r| Self::change_from_row(r).unwrap()))
    }

    pub fn list_changes(&self, repo: &str, status: Option<&str>) -> Result<Vec<ChangeRow>> {
        let conn = self.conn.lock().unwrap();
        let (sql, p): (String, Vec<Box<dyn rusqlite::ToSql>>) = match status {
            Some(s) => (
                format!(
                    "SELECT {} FROM changes WHERE repo=?1 AND status=?2 ORDER BY created_at DESC",
                    Self::CHANGE_COLS
                ),
                vec![Box::new(repo.to_string()), Box::new(s.to_string())],
            ),
            None => (
                format!(
                    "SELECT {} FROM changes WHERE repo=?1 ORDER BY created_at DESC",
                    Self::CHANGE_COLS
                ),
                vec![Box::new(repo.to_string())],
            ),
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(
            rusqlite::params_from_iter(p.iter().map(|v| v.as_ref())),
            Self::change_from_row,
        )?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn decide_change(
        &self,
        id: Uuid,
        status: &str,
        commit_id: Option<Uuid>,
        decided_by: &str,
        reason: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE changes SET status=?2, commit_id=?3, decided_at=?4, decided_by=?5, reject_reason=?6 WHERE id=?1",
            params![
                id.to_string(),
                status,
                commit_id.map(|u| u.to_string()),
                now(),
                decided_by,
                reason
            ],
        )?;
        Ok(())
    }

    /// Pending changes that reference a given commit as merge source.
    pub fn pending_merges_from(&self, commit: Uuid) -> Result<Vec<ChangeRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM changes WHERE status='pending' AND merge_source_head=?1",
            Self::CHANGE_COLS
        ))?;
        let rows = stmt.query_map(params![commit.to_string()], Self::change_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---------- sessions ----------

    pub fn create_session(&self, s: &SessionRow) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO sessions (id,repo,branch,path,base_sha256,staged_content,staged_sha256,created_by,created_at,expires_at) VALUES (?1,?2,?3,?4,?5,NULL,NULL,?6,?7,?8)",
            params![
                s.id.to_string(),
                s.repo,
                s.branch,
                s.path,
                s.base_sha256,
                s.created_by,
                s.created_at,
                s.expires_at
            ],
        )?;
        Ok(())
    }

    fn session_from_row(r: &rusqlite::Row) -> rusqlite::Result<SessionRow> {
        Ok(SessionRow {
            id: Uuid::parse_str(&r.get::<_, String>(0)?).unwrap_or_default(),
            repo: r.get(1)?,
            branch: r.get(2)?,
            path: r.get(3)?,
            base_sha256: r.get(4)?,
            staged_content: r.get(5)?,
            staged_sha256: r.get(6)?,
            created_by: r.get(7)?,
            created_at: r.get(8)?,
            expires_at: r.get(9)?,
        })
    }

    const SESSION_COLS: &str =
        "id,repo,branch,path,base_sha256,staged_content,staged_sha256,created_by,created_at,expires_at";

    pub fn get_session(&self, id: Uuid) -> Result<Option<SessionRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM sessions WHERE id=?1",
            Self::SESSION_COLS
        ))?;
        let mut rows = stmt.query(params![id.to_string()])?;
        Ok(rows.next()?.map(|r| Self::session_from_row(r).unwrap()))
    }

    pub fn stage_session_content(&self, id: Uuid, content: &[u8], sha: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE sessions SET staged_content=?2, staged_sha256=?3 WHERE id=?1",
            params![id.to_string(), content, sha],
        )?;
        Ok(())
    }

    pub fn delete_session(&self, id: Uuid) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM sessions WHERE id=?1", params![id.to_string()])?;
        Ok(())
    }

    pub fn purge_expired_sessions(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("DELETE FROM sessions WHERE expires_at<?1", params![now()])?;
        Ok(())
    }

    // ---------- pull requests ----------

    pub fn create_pr(&self, pr: &PrRow) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO pull_requests (repo,title,body,head_branch,base_branch,author,state,created_at,updated_at,merge_commit) VALUES (?1,?2,?3,?4,?5,?6,'open',?7,?7,NULL)",
            params![pr.repo, pr.title, pr.body, pr.head_branch, pr.base_branch, pr.author, pr.created_at],
        )?;
        Ok(conn.last_insert_rowid())
    }

    fn pr_from_row(r: &rusqlite::Row) -> rusqlite::Result<PrRow> {
        let parse = |s: Option<String>| s.and_then(|x| Uuid::parse_str(&x).ok());
        Ok(PrRow {
            id: r.get(0)?,
            repo: r.get(1)?,
            title: r.get(2)?,
            body: r.get(3)?,
            head_branch: r.get(4)?,
            base_branch: r.get(5)?,
            author: r.get(6)?,
            state: r.get(7)?,
            created_at: r.get(8)?,
            updated_at: r.get(9)?,
            merge_commit: parse(r.get(10)?),
        })
    }

    const PR_COLS: &str =
        "id,repo,title,body,head_branch,base_branch,author,state,created_at,updated_at,merge_commit";

    pub fn get_pr(&self, id: i64) -> Result<Option<PrRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM pull_requests WHERE id=?1",
            Self::PR_COLS
        ))?;
        let mut rows = stmt.query(params![id])?;
        Ok(rows.next()?.map(|r| Self::pr_from_row(r).unwrap()))
    }

    pub fn list_prs(&self, repo: &str, state: Option<&str>) -> Result<Vec<PrRow>> {
        let conn = self.conn.lock().unwrap();
        let sql = match state {
            Some(_) => format!(
                "SELECT {} FROM pull_requests WHERE repo=?1 AND state=?2 ORDER BY id DESC",
                Self::PR_COLS
            ),
            None => format!(
                "SELECT {} FROM pull_requests WHERE repo=?1 ORDER BY id DESC",
                Self::PR_COLS
            ),
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows: Vec<PrRow> = if let Some(s) = state {
            stmt.query_map(params![repo, s], Self::pr_from_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            stmt.query_map(params![repo], Self::pr_from_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        Ok(rows)
    }

    pub fn update_pr(
        &self,
        id: i64,
        title: Option<&str>,
        body: Option<&str>,
        state: Option<&str>,
        merge_commit: Option<Uuid>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE pull_requests SET title=COALESCE(?2,title), body=COALESCE(?3,body), state=COALESCE(?4,state), merge_commit=COALESCE(?5,merge_commit), updated_at=?6 WHERE id=?1",
            params![id, title, body, state, merge_commit.map(|u| u.to_string()), now()],
        )?;
        Ok(())
    }

    /// Open PRs that reference a branch (as head or base).
    pub fn open_prs_for_branch(&self, repo: &str, branch: &str) -> Result<Vec<PrRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM pull_requests WHERE repo=?1 AND state='open' AND (head_branch=?2 OR base_branch=?2)",
            Self::PR_COLS
        ))?;
        let rows = stmt.query_map(params![repo, branch], Self::pr_from_row)?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---------- reviews ----------

    pub fn create_review(
        &self,
        pr_id: i64,
        reviewer: &str,
        state: &str,
        body: &str,
    ) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO reviews (pr_id,reviewer,state,body,created_at) VALUES (?1,?2,?3,?4,?5)",
            params![pr_id, reviewer, state, body, now()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_reviews(&self, pr_id: i64) -> Result<Vec<ReviewRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id,pr_id,reviewer,state,body,created_at FROM reviews WHERE pr_id=?1 ORDER BY id",
        )?;
        let rows = stmt.query_map(params![pr_id], |r| {
            Ok(ReviewRow {
                id: r.get(0)?,
                pr_id: r.get(1)?,
                reviewer: r.get(2)?,
                state: r.get(3)?,
                body: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---------- comments ----------

    pub fn create_comment(
        &self,
        pr_id: Option<i64>,
        issue_id: Option<i64>,
        author: &str,
        body: &str,
    ) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO comments (pr_id,issue_id,author,body,created_at) VALUES (?1,?2,?3,?4,?5)",
            params![pr_id, issue_id, author, body, now()],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn list_comments(
        &self,
        pr_id: Option<i64>,
        issue_id: Option<i64>,
    ) -> Result<Vec<CommentRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id,pr_id,issue_id,author,body,created_at FROM comments WHERE (?1 IS NULL OR pr_id=?1) AND (?2 IS NULL OR issue_id=?2) ORDER BY id",
        )?;
        let rows = stmt.query_map(params![pr_id, issue_id], |r| {
            Ok(CommentRow {
                id: r.get(0)?,
                pr_id: r.get(1)?,
                issue_id: r.get(2)?,
                author: r.get(3)?,
                body: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // ---------- issues ----------

    pub fn create_issue(&self, i: &IssueRow) -> Result<i64> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO issues (repo,title,body,labels_json,assignees_json,state,author,created_at,updated_at) VALUES (?1,?2,?3,?4,?5,'open',?6,?7,?7)",
            params![i.repo, i.title, i.body, i.labels_json, i.assignees_json, i.author, i.created_at],
        )?;
        Ok(conn.last_insert_rowid())
    }

    fn issue_from_row(r: &rusqlite::Row) -> rusqlite::Result<IssueRow> {
        Ok(IssueRow {
            id: r.get(0)?,
            repo: r.get(1)?,
            title: r.get(2)?,
            body: r.get(3)?,
            labels_json: r.get(4)?,
            assignees_json: r.get(5)?,
            state: r.get(6)?,
            author: r.get(7)?,
            created_at: r.get(8)?,
            updated_at: r.get(9)?,
        })
    }

    const ISSUE_COLS: &str =
        "id,repo,title,body,labels_json,assignees_json,state,author,created_at,updated_at";

    pub fn get_issue(&self, id: i64) -> Result<Option<IssueRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(&format!(
            "SELECT {} FROM issues WHERE id=?1",
            Self::ISSUE_COLS
        ))?;
        let mut rows = stmt.query(params![id])?;
        Ok(rows.next()?.map(|r| Self::issue_from_row(r).unwrap()))
    }

    pub fn list_issues(&self, repo: &str, state: Option<&str>) -> Result<Vec<IssueRow>> {
        let conn = self.conn.lock().unwrap();
        let sql = match state {
            Some(_) => format!(
                "SELECT {} FROM issues WHERE repo=?1 AND state=?2 ORDER BY id DESC",
                Self::ISSUE_COLS
            ),
            None => format!(
                "SELECT {} FROM issues WHERE repo=?1 ORDER BY id DESC",
                Self::ISSUE_COLS
            ),
        };
        let mut stmt = conn.prepare(&sql)?;
        let rows: Vec<IssueRow> = if let Some(s) = state {
            stmt.query_map(params![repo, s], Self::issue_from_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        } else {
            stmt.query_map(params![repo], Self::issue_from_row)?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        Ok(rows)
    }

    pub fn update_issue(
        &self,
        id: i64,
        title: Option<&str>,
        body: Option<&str>,
        labels_json: Option<&str>,
        assignees_json: Option<&str>,
        state: Option<&str>,
    ) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "UPDATE issues SET title=COALESCE(?2,title), body=COALESCE(?3,body), labels_json=COALESCE(?4,labels_json), assignees_json=COALESCE(?5,assignees_json), state=COALESCE(?6,state), updated_at=?7 WHERE id=?1",
            params![id, title, body, labels_json, assignees_json, state, now()],
        )?;
        Ok(())
    }

    // ---------- audit ----------

    pub fn audit(&self, repo: &str, actor: &str, action: &str, detail: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO audit (repo,actor,action,detail,created_at) VALUES (?1,?2,?3,?4,?5)",
            params![repo, actor, action, detail, now()],
        )?;
        Ok(())
    }

    pub fn list_audit(&self, repo: &str, limit: i64) -> Result<Vec<AuditRow>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT id,repo,actor,action,detail,created_at FROM audit WHERE repo=?1 ORDER BY id DESC LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![repo, limit], |r| {
            Ok(AuditRow {
                id: r.get(0)?,
                repo: r.get(1)?,
                actor: r.get(2)?,
                action: r.get(3)?,
                detail: r.get(4)?,
                created_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}
