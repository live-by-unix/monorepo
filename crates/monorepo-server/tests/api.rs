//! End-to-end API tests: a real server on an ephemeral port, real HTTP via
//! reqwest. Covers auth, sessions, concurrency, path traversal, binary files,
//! branches/merges, PRs, issues, diff deletion, and crash recovery.

use base64::Engine;
use monorepo_core::api::*;
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::collections::HashMap;
use tempfile::TempDir;
use uuid::Uuid;

// ---------- harness ----------

struct TestServer {
    url: String,
    _dir: TempDir,
    client: Client,
}

async fn spawn() -> TestServer {
    let dir = tempfile::tempdir().unwrap();
    monorepo_server::init_data_dir(dir.path(), "admin", "adminpass123").unwrap();
    let state = monorepo_server::open_state(dir.path()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, monorepo_server::app(state).into_make_service())
            .await
            .unwrap();
    });
    TestServer {
        url: format!("http://{addr}"),
        _dir: dir,
        client: Client::new(),
    }
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn unb64(s: &str) -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(s).unwrap()
}

impl TestServer {
    async fn req(
        &self,
        method: reqwest::Method,
        path: &str,
        token: Option<&str>,
        body: Option<serde_json::Value>,
    ) -> reqwest::Response {
        let mut r = self.client.request(method, format!("{}{}", self.url, path));
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        r.send().await.unwrap()
    }

    async fn j<T: DeserializeOwned>(
        &self,
        method: reqwest::Method,
        path: &str,
        token: Option<&str>,
        body: Option<serde_json::Value>,
    ) -> (u16, T) {
        let resp = self.req(method.clone(), path, token, body).await;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        let v = serde_json::from_str::<T>(&text)
            .unwrap_or_else(|e| panic!("bad json for {method} {path}: {e}\n{text}"));
        (status, v)
    }

    /// Login and return bearer token.
    async fn login(&self, username: &str, password: &str) -> String {
        let (status, resp) = self
            .j::<LoginResponse>(
                reqwest::Method::POST,
                "/api/v1/auth/login",
                None,
                Some(json!({"username": username, "password": password})),
            )
            .await;
        assert_eq!(status, 200, "login failed");
        resp.token
    }

    /// Admin creates a user; returns nothing.
    async fn create_user(
        &self,
        admin_token: &str,
        username: &str,
        password: &str,
        kind: &str,
        is_admin: bool,
    ) {
        let (status, _) = self
            .j::<serde_json::Value>(
                reqwest::Method::POST,
                "/api/v1/admin/users",
                Some(admin_token),
                Some(json!({"username": username, "password": password, "kind": kind, "is_admin": is_admin})),
            )
            .await;
        assert!(
            status == 200 || status == 201,
            "create_user {username} -> {status}"
        );
    }

    async fn create_repo(&self, token: &str, name: &str, auto: bool, public: bool) {
        let (status, _) = self
            .j::<serde_json::Value>(
                reqwest::Method::POST,
                "/api/v1/repos",
                Some(token),
                Some(json!({
                    "name": name,
                    "description": "test repo",
                    "visibility": if public { "public" } else { "private" },
                    "approval_policy": if auto { "auto" } else { "manual" },
                })),
            )
            .await;
        assert_eq!(status, 201, "create repo {name}");
    }

    /// Submit an ops-only change.
    async fn submit_ops(
        &self,
        token: &str,
        repo: &str,
        branch: &str,
        msg: &str,
        ops: Vec<ChangeOp>,
    ) -> (u16, ChangeInfo) {
        self.j(
            reqwest::Method::POST,
            &format!("/api/v1/repos/{repo}/changes"),
            Some(token),
            Some(json!({"branch": branch, "message": msg, "ops": ops})),
        )
        .await
    }

    async fn add_file(
        &self,
        token: &str,
        repo: &str,
        branch: &str,
        path: &str,
        content: &[u8],
        msg: &str,
    ) -> ChangeInfo {
        let (status, ch) = self
            .submit_ops(
                token,
                repo,
                branch,
                msg,
                vec![ChangeOp {
                    op: "add".into(),
                    path: path.into(),
                    content_base64: Some(b64(content)),
                    base_sha256: None,
                }],
            )
            .await;
        assert_eq!(status, 201, "add_file {path}");
        assert_eq!(ch.status, ChangeStatus::Approved, "expected auto-approval");
        ch
    }

    async fn read_file(
        &self,
        token: &str,
        repo: &str,
        branch: &str,
        path: &str,
    ) -> (u16, FileContent) {
        self.j(
            reqwest::Method::GET,
            &format!(
                "/api/v1/repos/{repo}/file?branch={branch}&path={}",
                urlencoding(path)
            ),
            Some(token),
            None,
        )
        .await
    }

    /// Status-only file read for negative assertions.
    async fn file_status(&self, token: &str, repo: &str, branch: &str, path: &str) -> u16 {
        self.req(
            reqwest::Method::GET,
            &format!(
                "/api/v1/repos/{repo}/file?branch={branch}&path={}",
                urlencoding(path)
            ),
            Some(token),
            None,
        )
        .await
        .status()
        .as_u16()
    }

    async fn ls(&self, token: &str, repo: &str, branch: &str, path: &str) -> DirListing {
        let (status, l) = self
            .j::<DirListing>(
                reqwest::Method::GET,
                &format!(
                    "/api/v1/repos/{repo}/files?branch={branch}&path={}",
                    urlencoding(path)
                ),
                Some(token),
                None,
            )
            .await;
        assert_eq!(status, 200);
        l
    }

    async fn open_session(
        &self,
        token: &str,
        repo: &str,
        branch: &str,
        path: &str,
    ) -> (Uuid, String) {
        let resp = self
            .req(
                reqwest::Method::POST,
                &format!("/api/v1/repos/{repo}/sessions"),
                Some(token),
                Some(json!({"branch": branch, "path": path})),
            )
            .await;
        let status = resp.status().as_u16();
        let body: serde_json::Value = resp.json().await.unwrap();
        assert_eq!(status, 201, "open_session {path}: {body}");
        let id = Uuid::parse_str(body["session"]["id"].as_str().unwrap()).unwrap();
        let content = body["content_base64"].as_str().unwrap_or("").to_string();
        (id, content)
    }

    async fn put_session(&self, token: &str, repo: &str, id: Uuid, content: &[u8]) -> u16 {
        self.req(
            reqwest::Method::PUT,
            &format!("/api/v1/repos/{repo}/sessions/{id}"),
            Some(token),
            Some(json!({"content_base64": b64(content)})),
        )
        .await
        .status()
        .as_u16()
    }

    async fn submit_sessions(
        &self,
        token: &str,
        repo: &str,
        branch: &str,
        msg: &str,
        ids: &[Uuid],
    ) -> (u16, serde_json::Value) {
        self.j(
            reqwest::Method::POST,
            &format!("/api/v1/repos/{repo}/changes"),
            Some(token),
            Some(json!({"branch": branch, "message": msg, "session_ids": ids})),
        )
        .await
    }

    async fn grant(&self, token: &str, repo: &str, username: &str, perms: &[&str]) {
        let (status, _) = self
            .j::<serde_json::Value>(
                reqwest::Method::POST,
                &format!("/api/v1/repos/{repo}/permissions"),
                Some(token),
                Some(json!({"username": username, "permissions": perms})),
            )
            .await;
        assert_eq!(status, 200, "grant {username}");
    }
}

fn urlencoding(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_' | '.' | '/' => c.to_string(),
            _ => format!("%{:02X}", c as u32),
        })
        .collect()
}

// ---------- tests ----------

#[tokio::test]
async fn full_lifecycle_auto_repo() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_repo(&admin, "proj", true, false).await;

    // Add nested files.
    let ch = s
        .add_file(
            &admin,
            "proj",
            "main",
            "src/main.rs",
            b"fn main() {}\n",
            "initial",
        )
        .await;
    assert!(ch.commit_id.is_some());
    s.add_file(&admin, "proj", "main", "README.md", b"# proj\n", "readme")
        .await;

    // List root and src.
    let root = s.ls(&admin, "proj", "main", "").await;
    let names: Vec<_> = root.entries.iter().map(|e| e.name.as_str()).collect();
    assert!(
        names.contains(&"src") && names.contains(&"README.md"),
        "{names:?}"
    );
    let src = s.ls(&admin, "proj", "main", "src").await;
    assert_eq!(src.entries[0].name, "main.rs");

    // Read file.
    let (st, f) = s.read_file(&admin, "proj", "main", "src/main.rs").await;
    assert_eq!(st, 200);
    assert_eq!(unb64(&f.content_base64), b"fn main() {}\n");

    // Log.
    let (st, page) = s
        .j::<Page<CommitInfo>>(
            reqwest::Method::GET,
            "/api/v1/repos/proj/commits?branch=main",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(
        page.items.len(),
        3,
        "root + 2 commits: {:?}",
        page.items.iter().map(|c| &c.message).collect::<Vec<_>>()
    );

    // Commit detail includes the diff.
    let readme = page
        .items
        .iter()
        .find(|c| c.message == "readme")
        .expect("readme commit");
    let (st, detail) = s
        .j::<CommitDetail>(
            reqwest::Method::GET,
            &format!("/api/v1/repos/proj/commits/{}", readme.id),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(st, 200);
    assert_eq!(detail.changes.len(), 1);

    // Archive export.
    let resp = s
        .req(
            reqwest::Method::GET,
            "/api/v1/repos/proj/archive?branch=main",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(resp.status().as_u16(), 200);
    let tar_bytes = resp.bytes().await.unwrap();
    let mut archive = tar::Archive::new(std::io::Cursor::new(tar_bytes.to_vec()));
    let mut found = HashMap::new();
    for e in archive.entries().unwrap() {
        let mut e = e.unwrap();
        let p = e.path().unwrap().to_path_buf();
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut e, &mut buf).unwrap();
        found.insert(p.to_string_lossy().to_string(), buf);
    }
    assert!(found.values().any(|v| v == b"fn main() {}\n"));
}

#[tokio::test]
async fn manual_approval_and_reject() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_user(&admin, "alice", "alicepassword1", "user", false)
        .await;
    let alice = s.login("alice", "alicepassword1").await;
    s.create_repo(&admin, "manual", false, false).await;
    s.grant(
        &admin,
        "manual",
        "alice",
        &[
            "read",
            "browse",
            "read_files",
            "edit",
            "submit",
            "approve",
            "create_branch",
            "create_pr",
            "merge_pr",
            "issues",
            "delete_branch",
        ],
    )
    .await;

    // Alice submits; repo is manual so it stays pending.
    let (st, ch) = s
        .submit_ops(
            &alice,
            "manual",
            "main",
            "add file",
            vec![ChangeOp {
                op: "add".into(),
                path: "a.txt".into(),
                content_base64: Some(b64(b"hello\n")),
                base_sha256: None,
            }],
        )
        .await;
    assert_eq!(st, 201);
    assert_eq!(ch.status, ChangeStatus::Pending);
    assert!(ch.commit_id.is_none());

    // File must NOT be visible yet (branch has no commits -> read fails).
    assert_ne!(s.file_status(&alice, "manual", "main", "a.txt").await, 200);

    // Reject path on a second change.
    let (st, ch2) = s
        .submit_ops(
            &alice,
            "manual",
            "main",
            "bad change",
            vec![ChangeOp {
                op: "add".into(),
                path: "bad.txt".into(),
                content_base64: Some(b64(b"x")),
                base_sha256: None,
            }],
        )
        .await;
    assert_eq!(st, 201);
    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            &format!("/api/v1/repos/manual/changes/{}/reject", ch2.id),
            Some(&admin),
            Some(json!({"reason": "not wanted"})),
        )
        .await;
    assert_eq!(st, 200);

    // Approve the first.
    let (st, v) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            &format!("/api/v1/repos/manual/changes/{}/approve", ch.id),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(st, 200, "{v}");
    assert!(v["commit_id"].as_str().is_some());

    let (st, f) = s.read_file(&alice, "manual", "main", "a.txt").await;
    assert_eq!(st, 200);
    assert_eq!(unb64(&f.content_base64), b"hello\n");

    // Rejected change is not committable: approving it should fail.
    let resp = s
        .req(
            reqwest::Method::POST,
            &format!("/api/v1/repos/manual/changes/{}/approve", ch2.id),
            Some(&admin),
            None,
        )
        .await;
    assert!(resp.status().is_client_error());
}

#[tokio::test]
async fn session_edit_and_stale_conflict() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_repo(&admin, "sess", true, false).await;
    s.add_file(&admin, "sess", "main", "f.txt", b"v1\n", "v1")
        .await;

    // Two clients open sessions on the same file.
    let (sid1, content1) = s.open_session(&admin, "sess", "main", "f.txt").await;
    assert_eq!(unb64(&content1), b"v1\n");
    let (sid2, _) = s.open_session(&admin, "sess", "main", "f.txt").await;

    // Client 1 stages and submits — auto-approved.
    assert_eq!(s.put_session(&admin, "sess", sid1, b"v2\n").await, 200);
    let (st, v) = s
        .submit_sessions(&admin, "sess", "main", "v2", &[sid1])
        .await;
    assert_eq!(st, 201, "{v}");

    // Client 2's session is now stale: file moved under it.
    assert_eq!(
        s.put_session(&admin, "sess", sid2, b"v2-other\n").await,
        200
    );
    let resp = s
        .req(
            reqwest::Method::POST,
            "/api/v1/repos/sess/changes",
            Some(&admin),
            Some(json!({"branch": "main", "message": "stale", "session_ids": [sid2]})),
        )
        .await;
    assert_eq!(resp.status().as_u16(), 409);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(body["details"]["current_sha256"].is_string());
}

#[tokio::test]
async fn path_traversal_rejected() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_repo(&admin, "trav", true, false).await;
    s.add_file(&admin, "trav", "main", "ok.txt", b"ok", "ok")
        .await;

    for evil in [
        "../etc/passwd",
        "..%2F..%2Fetc%2Fpasswd",
        "a/../../b",
        "/abs/path",
        "..\\win",
    ] {
        let path = format!(
            "/api/v1/repos/trav/file?branch=main&path={}",
            urlencoding(evil)
        );
        let (st, _) = s
            .j::<serde_json::Value>(reqwest::Method::GET, &path, Some(&admin), None)
            .await;
        assert!(st == 400 || st == 404, "{evil} -> {st}");
    }

    // Session open with traversal path.
    let resp = s
        .req(
            reqwest::Method::POST,
            "/api/v1/repos/trav/sessions",
            Some(&admin),
            Some(json!({"branch": "main", "path": "../escape"})),
        )
        .await;
    assert_eq!(resp.status().as_u16(), 400);

    // Change op with traversal path.
    let resp = s
        .req(
            reqwest::Method::POST,
            "/api/v1/repos/trav/changes",
            Some(&admin),
            Some(json!({
                "branch": "main",
                "message": "evil",
                "ops": [{"op": "add", "path": "../evil.txt", "content_base64": b64(b"x")}]
            })),
        )
        .await;
    assert_eq!(resp.status().as_u16(), 400);
}

#[tokio::test]
async fn binary_file_roundtrip() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_repo(&admin, "bin", true, false).await;

    let data: Vec<u8> = (0u8..=255).cycle().take(4096).collect();
    let (sid, _) = s.open_session(&admin, "bin", "main", "blob.bin").await;
    assert_eq!(s.put_session(&admin, "bin", sid, &data).await, 200);
    let (st, _) = s
        .submit_sessions(&admin, "bin", "main", "binary", &[sid])
        .await;
    assert_eq!(st, 201);

    let (st, f) = s.read_file(&admin, "bin", "main", "blob.bin").await;
    assert_eq!(st, 200);
    assert_eq!(unb64(&f.content_base64), data);
}

#[tokio::test]
async fn authorization_enforced() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_user(&admin, "bob", "bobpassword12", "user", false)
        .await;
    let bob = s.login("bob", "bobpassword12").await;
    s.create_repo(&admin, "secret", true, false).await; // private
    s.add_file(&admin, "secret", "main", "key.txt", b"sekret", "init")
        .await;

    // Bob has no permissions on the private repo.
    let st = s.file_status(&bob, "secret", "main", "key.txt").await;
    assert!(st == 403 || st == 404, "read -> {st}");

    let resp = s
        .req(
            reqwest::Method::POST,
            "/api/v1/repos/secret/sessions",
            Some(&bob),
            Some(json!({"branch": "main", "path": "key.txt"})),
        )
        .await;
    assert!(resp.status().is_client_error());

    // Unauthenticated request.
    let resp = s
        .req(
            reqwest::Method::GET,
            "/api/v1/repos/secret/file?branch=main&path=key.txt",
            None,
            None,
        )
        .await;
    assert_eq!(resp.status().as_u16(), 401);

    // Bad token.
    let resp = s
        .req(
            reqwest::Method::GET,
            "/api/v1/repos/secret/file?branch=main&path=key.txt",
            Some("bogus-token"),
            None,
        )
        .await;
    assert_eq!(resp.status().as_u16(), 401);

    // Wrong password login.
    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            "/api/v1/auth/login",
            None,
            Some(json!({"username": "bob", "password": "wrong-password"})),
        )
        .await;
    assert_eq!(st, 401);
}

#[tokio::test]
async fn branches_and_merge_conflict() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_repo(&admin, "br", true, false).await;
    s.add_file(
        &admin,
        "br",
        "main",
        "shared.txt",
        b"line1\nline2\nline3\n",
        "base",
    )
    .await;

    // Create feature branch.
    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            "/api/v1/repos/br/branches",
            Some(&admin),
            Some(json!({"name": "feature"})),
        )
        .await;
    assert_eq!(st, 201);

    // Modify same region on both branches (conflicting).
    s.submit_ops(
        &admin,
        "br",
        "main",
        "main edit",
        vec![ChangeOp {
            op: "modify".into(),
            path: "shared.txt".into(),
            content_base64: Some(b64(b"line1\nMAIN\nline3\n")),
            base_sha256: None,
        }],
    )
    .await;
    s.submit_ops(
        &admin,
        "br",
        "feature",
        "feature edit",
        vec![ChangeOp {
            op: "modify".into(),
            path: "shared.txt".into(),
            content_base64: Some(b64(b"line1\nFEATURE\nline3\n")),
            base_sha256: None,
        }],
    )
    .await;

    // Merge should report conflicts.
    let resp = s
        .req(
            reqwest::Method::POST,
            "/api/v1/repos/br/merge",
            Some(&admin),
            Some(json!({"source_branch": "feature", "target_branch": "main"})),
        )
        .await;
    assert_eq!(resp.status().as_u16(), 409);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert!(body["details"]["conflicts"].is_array());

    // Merge with --strategy theirs succeeds.
    let (st, v) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            "/api/v1/repos/br/merge",
            Some(&admin),
            Some(
                json!({"source_branch": "feature", "target_branch": "main", "strategy": "theirs"}),
            ),
        )
        .await;
    assert_eq!(st, 200, "{v}");
    let (st, f) = s.read_file(&admin, "br", "main", "shared.txt").await;
    assert_eq!(st, 200);
    assert_eq!(unb64(&f.content_base64), b"line1\nFEATURE\nline3\n");
}

#[tokio::test]
async fn pull_requests_and_issues() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_user(&admin, "rev", "revpassword123", "user", false)
        .await;
    let rev = s.login("rev", "revpassword123").await;
    s.create_repo(&admin, "collab", true, false).await;
    s.add_file(&admin, "collab", "main", "f.txt", b"one\n", "init")
        .await;
    s.grant(
        &admin,
        "collab",
        "rev",
        &[
            "read",
            "browse",
            "read_files",
            "create_pr",
            "issues",
            "merge_pr",
        ],
    )
    .await;

    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            "/api/v1/repos/collab/branches",
            Some(&admin),
            Some(json!({"name": "work"})),
        )
        .await;
    assert_eq!(st, 201);
    s.add_file(&admin, "collab", "work", "g.txt", b"two\n", "work")
        .await;

    // PR from work -> main.
    let (st, pr) = s
        .j::<PullRequest>(
            reqwest::Method::POST,
            "/api/v1/repos/collab/prs",
            Some(&admin),
            Some(json!({"title": "add g", "body": "desc", "head_branch": "work", "base_branch": "main"})),
        )
        .await;
    assert_eq!(st, 201);

    // Reviewer comments and approves.
    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            &format!("/api/v1/repos/collab/prs/{}/comments", pr.id),
            Some(&rev),
            Some(json!({"body": "looks good"})),
        )
        .await;
    assert_eq!(st, 201);
    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            &format!("/api/v1/repos/collab/prs/{}/reviews", pr.id),
            Some(&rev),
            Some(json!({"state": "approved", "body": "lgtm"})),
        )
        .await;
    assert_eq!(st, 201);

    // Merge PR.
    let (st, m) = s
        .j::<MergeResult>(
            reqwest::Method::POST,
            &format!("/api/v1/repos/collab/prs/{}/merge", pr.id),
            Some(&admin),
            Some(json!({})),
        )
        .await;
    assert_eq!(st, 200, "{m:?}");
    let (st, f) = s.read_file(&admin, "collab", "main", "g.txt").await;
    assert_eq!(st, 200);
    assert_eq!(unb64(&f.content_base64), b"two\n");

    // Issues.
    let (st, issue) = s
        .j::<Issue>(
            reqwest::Method::POST,
            "/api/v1/repos/collab/issues",
            Some(&rev),
            Some(json!({"title": "bug", "body": "it broke", "labels": ["bug"], "assignees": ["rev"]})),
        )
        .await;
    assert_eq!(st, 201);
    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            &format!("/api/v1/repos/collab/issues/{}/comments", issue.id),
            Some(&rev),
            Some(json!({"body": "reproduced"})),
        )
        .await;
    assert_eq!(st, 201);
    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::PATCH,
            &format!("/api/v1/repos/collab/issues/{}", issue.id),
            Some(&rev),
            Some(json!({"state": "closed"})),
        )
        .await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn revert_and_diff_deletion() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_repo(&admin, "hist", true, false).await;
    let c1 = s
        .add_file(&admin, "hist", "main", "a.txt", b"one\n", "first")
        .await;
    s.add_file(&admin, "hist", "main", "b.txt", b"two\n", "second")
        .await;

    // Revert the first commit -> removes a.txt.
    let (st, ch) = s
        .j::<ChangeInfo>(
            reqwest::Method::POST,
            &format!(
                "/api/v1/repos/hist/commits/{}/revert",
                c1.commit_id.unwrap()
            ),
            Some(&admin),
            Some(json!({"branch": "main"})),
        )
        .await;
    assert_eq!(st, 201, "{ch:?}");
    assert_eq!(ch.status, ChangeStatus::Approved);
    assert_ne!(s.file_status(&admin, "hist", "main", "a.txt").await, 200);

    // Diff deletion safeguards: requires ?confirm=true, and refuses commits
    // that are still part of a live branch's ancestry.
    let cid = c1.commit_id.unwrap();
    let resp = s
        .req(
            reqwest::Method::DELETE,
            &format!("/api/v1/repos/hist/commits/{cid}/diff"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(resp.status().as_u16(), 400, "missing confirm");
    let resp = s
        .req(
            reqwest::Method::DELETE,
            &format!("/api/v1/repos/hist/commits/{cid}/diff?confirm=true"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(
        resp.status().as_u16(),
        409,
        "in-ancestry commit must be protected"
    );

    // Orphaned commit: commit on a branch, delete the branch, then the diff
    // is no longer required by any live ancestry and can be deleted.
    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::POST,
            "/api/v1/repos/hist/branches",
            Some(&admin),
            Some(json!({"name": "tmp"})),
        )
        .await;
    assert_eq!(st, 201);
    let orphan = s
        .add_file(&admin, "hist", "tmp", "tmp.txt", b"tmp", "tmp commit")
        .await;
    let oid = orphan.commit_id.unwrap();
    let (st, _) = s
        .j::<serde_json::Value>(
            reqwest::Method::DELETE,
            "/api/v1/repos/hist/branches/tmp",
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(st, 200);
    let resp = s
        .req(
            reqwest::Method::DELETE,
            &format!("/api/v1/repos/hist/commits/{oid}/diff?confirm=true"),
            Some(&admin),
            None,
        )
        .await;
    assert_eq!(
        resp.status().as_u16(),
        200,
        "{}",
        resp.text().await.unwrap()
    );

    // The deleted commit's diff can no longer be reconstructed.
    let resp = s
        .req(
            reqwest::Method::GET,
            &format!("/api/v1/repos/hist/commits/{oid}"),
            Some(&admin),
            None,
        )
        .await;
    let st = resp.status().as_u16();
    assert!(
        st == 404 || st == 500 || st == 409,
        "get deleted commit -> {st}"
    );
}

#[tokio::test]
async fn crash_recovery_reopen() {
    let dir = tempfile::tempdir().unwrap();
    monorepo_server::init_data_dir(dir.path(), "admin", "adminpass123").unwrap();
    let state = monorepo_server::open_state(dir.path()).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    tokio::spawn(async move {
        axum::serve(listener, monorepo_server::app(state).into_make_service())
            .await
            .unwrap();
    });

    let client = Client::new();
    let login: LoginResponse = client
        .post(format!("{url}/api/v1/auth/login"))
        .json(&json!({"username": "admin", "password": "adminpass123"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    client
        .post(format!("{url}/api/v1/repos"))
        .bearer_auth(&login.token)
        .json(&json!({"name": "rc", "approval_policy": "auto"}))
        .send()
        .await
        .unwrap();
    client
        .post(format!("{url}/api/v1/repos/rc/changes"))
        .bearer_auth(&login.token)
        .json(&json!({
            "branch": "main",
            "message": "persisted",
            "ops": [{"op": "add", "path": "x.txt", "content_base64": b64(b"data")}]
        }))
        .send()
        .await
        .unwrap();

    // Simulate restart: open a fresh state on the same data dir.
    let state2 = monorepo_server::open_state(dir.path()).unwrap();
    let listener2 = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener2, monorepo_server::app(state2).into_make_service())
            .await
            .unwrap();
    });

    let url2 = format!("http://{addr2}");
    let login2: LoginResponse = client
        .post(format!("{url2}/api/v1/auth/login"))
        .json(&json!({"username": "admin", "password": "adminpass123"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let f: FileContent = client
        .get(format!(
            "{url2}/api/v1/repos/rc/file?branch=main&path=x.txt"
        ))
        .bearer_auth(&login2.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(unb64(&f.content_base64), b"data");

    let commits: Page<CommitInfo> = client
        .get(format!("{url2}/api/v1/repos/rc/commits?branch=main"))
        .bearer_auth(&login2.token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(commits.items.len(), 2, "root + persisted");
    assert!(commits.items.iter().any(|c| c.message == "persisted"));
}

#[tokio::test]
async fn concurrent_submissions_serialized() {
    let s = spawn().await;
    let admin = s.login("admin", "adminpass123").await;
    s.create_repo(&admin, "conc", true, false).await;
    s.add_file(&admin, "conc", "main", "counter.txt", b"0\n", "init")
        .await;

    // Two clients modify the same file concurrently via sessions.
    let (sid_a, _) = s.open_session(&admin, "conc", "main", "counter.txt").await;
    let (sid_b, _) = s.open_session(&admin, "conc", "main", "counter.txt").await;
    s.put_session(&admin, "conc", sid_a, b"A\n").await;
    s.put_session(&admin, "conc", sid_b, b"B\n").await;

    // Fire both submissions concurrently.
    let (ra, rb) = tokio::join!(
        s.req(
            reqwest::Method::POST,
            "/api/v1/repos/conc/changes",
            Some(&admin),
            Some(json!({"branch": "main", "message": "A", "session_ids": [sid_a]})),
        ),
        s.req(
            reqwest::Method::POST,
            "/api/v1/repos/conc/changes",
            Some(&admin),
            Some(json!({"branch": "main", "message": "B", "session_ids": [sid_b]})),
        ),
    );
    let statuses = [ra.status().as_u16(), rb.status().as_u16()];
    // Exactly one must win; the loser gets 409 (stale) — never silent overwrite.
    assert!(
        statuses.contains(&201) && statuses.contains(&409),
        "statuses: {statuses:?}"
    );
    let (st, f) = s.read_file(&admin, "conc", "main", "counter.txt").await;
    assert_eq!(st, 200);
    let content = unb64(&f.content_base64);
    assert!(content == b"A\n" || content == b"B\n");
}
