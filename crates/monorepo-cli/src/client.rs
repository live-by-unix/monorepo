//! Thin async HTTP client for the Monorepo protocol.

use anyhow::{bail, Context, Result};
use monorepo_core::api::*;
use monorepo_core::diff::FileChange;
use monorepo_core::merge::MergeStrategy;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE};
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::Serialize;
use uuid::Uuid;

#[derive(Clone)]
pub struct MonorepoClient {
    http: Client,
    pub base_url: String,
    token: Option<String>,
}

#[derive(Debug)]
pub struct ApiError {
    pub status: u16,
    pub message: String,
    pub details: Option<serde_json::Value>,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} (HTTP {})", self.message, self.status)?;
        if let Some(d) = &self.details {
            write!(f, " — {d}")?;
        }
        Ok(())
    }
}
impl std::error::Error for ApiError {}

// The client exposes the full protocol surface; not every method is used by
// every CLI command.
#[allow(dead_code)]
impl MonorepoClient {
    pub fn new(base_url: &str, token: Option<String>) -> Result<Self> {
        let http = Client::builder()
            .user_agent(concat!("monorepo-cli/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
        })
    }

    pub fn with_token(mut self, token: String) -> Self {
        self.token = Some(token);
        self
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn send<T: DeserializeOwned>(&self, req: reqwest::RequestBuilder) -> Result<T> {
        let resp = req.send().await.context("network error")?;
        let status = resp.status();
        let bytes = resp.bytes().await?;
        if status.is_success() {
            if bytes.is_empty() {
                // Try to deserialize unit-ish; callers of empty bodies use
                // serde_json::Value which can't be empty — handle via T=Value.
                return serde_json::from_slice(b"null").context("empty response");
            }
            return serde_json::from_slice(&bytes).context("invalid JSON response");
        }
        let parsed: Option<ErrorBody> = serde_json::from_slice(&bytes).ok();
        Err(ApiError {
            status: status.as_u16(),
            message: parsed
                .as_ref()
                .map(|e| e.error.clone())
                .unwrap_or_else(|| format!("HTTP {}", status)),
            details: parsed.and_then(|e| e.details),
        }
        .into())
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let mut req = self.http.get(self.url(path));
        if let Some(t) = &self.token {
            req = req.header(AUTHORIZATION, format!("Bearer {t}"));
        }
        self.send(req).await
    }

    async fn post<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        let mut req = self
            .http
            .post(self.url(path))
            .header(CONTENT_TYPE, "application/json")
            .json(body);
        if let Some(t) = &self.token {
            req = req.header(AUTHORIZATION, format!("Bearer {t}"));
        }
        self.send(req).await
    }

    async fn patch<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        let mut req = self
            .http
            .patch(self.url(path))
            .header(CONTENT_TYPE, "application/json")
            .json(body);
        if let Some(t) = &self.token {
            req = req.header(AUTHORIZATION, format!("Bearer {t}"));
        }
        self.send(req).await
    }

    async fn put<B: Serialize, T: DeserializeOwned>(&self, path: &str, body: &B) -> Result<T> {
        let mut req = self
            .http
            .put(self.url(path))
            .header(CONTENT_TYPE, "application/json")
            .json(body);
        if let Some(t) = &self.token {
            req = req.header(AUTHORIZATION, format!("Bearer {t}"));
        }
        self.send(req).await
    }

    async fn delete<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        let mut req = self.http.delete(self.url(path));
        if let Some(t) = &self.token {
            req = req.header(AUTHORIZATION, format!("Bearer {t}"));
        }
        self.send(req).await
    }

    // ----- auth / info -----

    pub async fn login(&self, username: &str, password: &str) -> Result<LoginResponse> {
        self.post(
            "/api/v1/auth/login",
            &LoginRequest {
                username: username.into(),
                password: password.into(),
            },
        )
        .await
    }

    pub async fn logout(&self) -> Result<serde_json::Value> {
        self.post("/api/v1/auth/logout", &serde_json::json!({}))
            .await
    }

    pub async fn me(&self) -> Result<UserInfo> {
        self.get("/api/v1/auth/me").await
    }

    pub async fn server_info(&self) -> Result<ServerInfo> {
        self.get("/api/v1/info").await
    }

    // ----- repos -----

    pub async fn list_repos(&self) -> Result<Page<RepoInfo>> {
        self.get("/api/v1/repos").await
    }

    pub async fn create_repo(&self, req: &CreateRepoRequest) -> Result<RepoInfo> {
        self.post("/api/v1/repos", req).await
    }

    pub async fn get_repo(&self, name: &str) -> Result<RepoInfo> {
        self.get(&format!("/api/v1/repos/{name}")).await
    }

    // ----- branches -----

    pub async fn list_branches(&self, repo: &str) -> Result<Page<BranchInfo>> {
        self.get(&format!("/api/v1/repos/{repo}/branches")).await
    }

    pub async fn create_branch(&self, repo: &str, req: &CreateBranchRequest) -> Result<BranchInfo> {
        self.post(&format!("/api/v1/repos/{repo}/branches"), req)
            .await
    }

    pub async fn delete_branch(&self, repo: &str, branch: &str) -> Result<serde_json::Value> {
        self.delete(&format!("/api/v1/repos/{repo}/branches/{branch}"))
            .await
    }

    pub async fn compare(&self, repo: &str, a: &str, b: &str) -> Result<CompareResult> {
        self.post(
            &format!("/api/v1/repos/{repo}/branches/compare"),
            &CompareRequest {
                a: a.into(),
                b: b.into(),
            },
        )
        .await
    }

    // ----- files -----

    pub async fn ls(&self, repo: &str, branch: Option<&str>, path: &str) -> Result<DirListing> {
        let mut q = vec![format!("path={}", urlencode(path))];
        if let Some(b) = branch {
            q.push(format!("branch={}", urlencode(b)));
        }
        self.get(&format!("/api/v1/repos/{repo}/files?{}", q.join("&")))
            .await
    }

    pub async fn read_file(
        &self,
        repo: &str,
        branch: Option<&str>,
        path: &str,
    ) -> Result<FileContent> {
        let mut q = vec![format!("path={}", urlencode(path))];
        if let Some(b) = branch {
            q.push(format!("branch={}", urlencode(b)));
        }
        self.get(&format!("/api/v1/repos/{repo}/file?{}", q.join("&")))
            .await
    }

    pub async fn archive_bytes(&self, repo: &str, branch: Option<&str>) -> Result<Vec<u8>> {
        let mut url = format!("/api/v1/repos/{repo}/archive");
        if let Some(b) = branch {
            url = format!("{url}?branch={}", urlencode(b));
        }
        let mut req = self.http.get(self.url(&url));
        if let Some(t) = &self.token {
            req = req.header(AUTHORIZATION, format!("Bearer {t}"));
        }
        let resp = req.send().await.context("network error")?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            bail!("archive failed: HTTP {status} {body}");
        }
        Ok(resp.bytes().await?.to_vec())
    }

    // ----- sessions -----

    pub async fn open_session(
        &self,
        repo: &str,
        branch: &str,
        path: &str,
    ) -> Result<serde_json::Value> {
        self.post(
            &format!("/api/v1/repos/{repo}/sessions"),
            &OpenSessionRequest {
                branch: branch.into(),
                path: path.into(),
            },
        )
        .await
    }

    pub async fn get_session(&self, repo: &str, id: Uuid) -> Result<serde_json::Value> {
        self.get(&format!("/api/v1/repos/{repo}/sessions/{id}"))
            .await
    }

    pub async fn put_session(&self, repo: &str, id: Uuid, content: &[u8]) -> Result<SessionInfo> {
        use base64::Engine;
        self.put(
            &format!("/api/v1/repos/{repo}/sessions/{id}"),
            &UpdateSessionRequest {
                content_base64: base64::engine::general_purpose::STANDARD.encode(content),
            },
        )
        .await
    }

    pub async fn close_session(&self, repo: &str, id: Uuid) -> Result<serde_json::Value> {
        self.delete(&format!("/api/v1/repos/{repo}/sessions/{id}"))
            .await
    }

    // ----- changes -----

    pub async fn submit_change(&self, repo: &str, req: &SubmitChangeRequest) -> Result<ChangeInfo> {
        self.post(&format!("/api/v1/repos/{repo}/changes"), req)
            .await
    }

    pub async fn list_changes(&self, repo: &str, status: Option<&str>) -> Result<Page<ChangeInfo>> {
        let q = status
            .map(|s| format!("?status={}", urlencode(s)))
            .unwrap_or_default();
        self.get(&format!("/api/v1/repos/{repo}/changes{q}")).await
    }

    pub async fn get_change(&self, repo: &str, id: Uuid) -> Result<ChangeInfo> {
        self.get(&format!("/api/v1/repos/{repo}/changes/{id}"))
            .await
    }

    pub async fn change_diff(&self, repo: &str, id: Uuid) -> Result<Vec<FileChange>> {
        self.get(&format!("/api/v1/repos/{repo}/changes/{id}/diff"))
            .await
    }

    pub async fn approve_change(&self, repo: &str, id: Uuid) -> Result<serde_json::Value> {
        self.post(
            &format!("/api/v1/repos/{repo}/changes/{id}/approve"),
            &serde_json::json!({}),
        )
        .await
    }

    pub async fn reject_change(
        &self,
        repo: &str,
        id: Uuid,
        reason: &str,
    ) -> Result<serde_json::Value> {
        self.post(
            &format!("/api/v1/repos/{repo}/changes/{id}/reject"),
            &RejectRequest {
                reason: reason.into(),
            },
        )
        .await
    }

    // ----- commits -----

    pub async fn list_commits(
        &self,
        repo: &str,
        branch: Option<&str>,
        limit: usize,
    ) -> Result<Page<CommitInfo>> {
        let mut q = format!("?limit={limit}");
        if let Some(b) = branch {
            q.push_str(&format!("&branch={}", urlencode(b)));
        }
        self.get(&format!("/api/v1/repos/{repo}/commits{q}")).await
    }

    pub async fn get_commit(&self, repo: &str, id: Uuid) -> Result<CommitDetail> {
        self.get(&format!("/api/v1/repos/{repo}/commits/{id}"))
            .await
    }

    pub async fn delete_commit_diff(&self, repo: &str, id: Uuid) -> Result<serde_json::Value> {
        self.delete(&format!(
            "/api/v1/repos/{repo}/commits/{id}/diff?confirm=true"
        ))
        .await
    }

    pub async fn revert_commit(
        &self,
        repo: &str,
        id: Uuid,
        branch: &str,
        message: Option<String>,
    ) -> Result<ChangeInfo> {
        #[derive(serde::Serialize)]
        struct R<'a> {
            branch: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            message: Option<String>,
        }
        self.post(
            &format!("/api/v1/repos/{repo}/commits/{id}/revert"),
            &R { branch, message },
        )
        .await
    }

    pub async fn merge(&self, repo: &str, req: &MergeRequestBody) -> Result<serde_json::Value> {
        self.post(&format!("/api/v1/repos/{repo}/merge"), req).await
    }

    // ----- PRs -----

    pub async fn list_prs(&self, repo: &str, state: Option<&str>) -> Result<Page<PullRequest>> {
        let q = state
            .map(|s| format!("?state={}", urlencode(s)))
            .unwrap_or_default();
        self.get(&format!("/api/v1/repos/{repo}/prs{q}")).await
    }

    pub async fn create_pr(&self, repo: &str, req: &CreatePrRequest) -> Result<PullRequest> {
        self.post(&format!("/api/v1/repos/{repo}/prs"), req).await
    }

    pub async fn get_pr(&self, repo: &str, id: i64) -> Result<PullRequest> {
        self.get(&format!("/api/v1/repos/{repo}/prs/{id}")).await
    }

    pub async fn update_pr(
        &self,
        repo: &str,
        id: i64,
        req: &UpdatePrRequest,
    ) -> Result<PullRequest> {
        self.patch(&format!("/api/v1/repos/{repo}/prs/{id}"), req)
            .await
    }

    pub async fn create_review(
        &self,
        repo: &str,
        id: i64,
        req: &CreateReviewRequest,
    ) -> Result<Review> {
        self.post(&format!("/api/v1/repos/{repo}/prs/{id}/reviews"), req)
            .await
    }

    pub async fn list_reviews(&self, repo: &str, id: i64) -> Result<Vec<Review>> {
        self.get(&format!("/api/v1/repos/{repo}/prs/{id}/reviews"))
            .await
    }

    pub async fn create_pr_comment(&self, repo: &str, id: i64, body: &str) -> Result<Comment> {
        self.post(
            &format!("/api/v1/repos/{repo}/prs/{id}/comments"),
            &CreateCommentRequest { body: body.into() },
        )
        .await
    }

    pub async fn list_pr_comments(&self, repo: &str, id: i64) -> Result<Vec<Comment>> {
        self.get(&format!("/api/v1/repos/{repo}/prs/{id}/comments"))
            .await
    }

    pub async fn merge_pr(&self, repo: &str, id: i64, req: &MergePrRequest) -> Result<MergeResult> {
        self.post(&format!("/api/v1/repos/{repo}/prs/{id}/merge"), req)
            .await
    }

    pub async fn close_pr(&self, repo: &str, id: i64) -> Result<PullRequest> {
        self.post(
            &format!("/api/v1/repos/{repo}/prs/{id}/close"),
            &serde_json::json!({}),
        )
        .await
    }

    pub async fn reopen_pr(&self, repo: &str, id: i64) -> Result<PullRequest> {
        self.post(
            &format!("/api/v1/repos/{repo}/prs/{id}/reopen"),
            &serde_json::json!({}),
        )
        .await
    }

    // ----- issues -----

    pub async fn list_issues(&self, repo: &str, state: Option<&str>) -> Result<Page<Issue>> {
        let q = state
            .map(|s| format!("?state={}", urlencode(s)))
            .unwrap_or_default();
        self.get(&format!("/api/v1/repos/{repo}/issues{q}")).await
    }

    pub async fn create_issue(&self, repo: &str, req: &CreateIssueRequest) -> Result<Issue> {
        self.post(&format!("/api/v1/repos/{repo}/issues"), req)
            .await
    }

    pub async fn get_issue(&self, repo: &str, id: i64) -> Result<Issue> {
        self.get(&format!("/api/v1/repos/{repo}/issues/{id}")).await
    }

    pub async fn update_issue(
        &self,
        repo: &str,
        id: i64,
        req: &UpdateIssueRequest,
    ) -> Result<Issue> {
        self.patch(&format!("/api/v1/repos/{repo}/issues/{id}"), req)
            .await
    }

    pub async fn create_issue_comment(&self, repo: &str, id: i64, body: &str) -> Result<Comment> {
        self.post(
            &format!("/api/v1/repos/{repo}/issues/{id}/comments"),
            &CreateCommentRequest { body: body.into() },
        )
        .await
    }

    pub async fn list_issue_comments(&self, repo: &str, id: i64) -> Result<Vec<Comment>> {
        self.get(&format!("/api/v1/repos/{repo}/issues/{id}/comments"))
            .await
    }

    // ----- permissions -----

    pub async fn list_permissions(&self, repo: &str) -> Result<Vec<PermissionEntry>> {
        self.get(&format!("/api/v1/repos/{repo}/permissions")).await
    }

    pub async fn grant_permissions(
        &self,
        repo: &str,
        req: &GrantRequest,
    ) -> Result<Vec<PermissionEntry>> {
        self.post(&format!("/api/v1/repos/{repo}/permissions"), req)
            .await
    }

    pub async fn revoke_permissions(
        &self,
        repo: &str,
        username: &str,
        permissions: Vec<String>,
    ) -> Result<Vec<PermissionEntry>> {
        #[derive(serde::Serialize)]
        struct R<'a> {
            username: &'a str,
            permissions: Vec<String>,
        }
        self.post(
            &format!("/api/v1/repos/{repo}/permissions/revoke"),
            &R {
                username,
                permissions,
            },
        )
        .await
    }

    // ----- admin -----

    pub async fn create_user(
        &self,
        username: &str,
        password: &str,
        kind: &str,
        is_admin: bool,
    ) -> Result<serde_json::Value> {
        #[derive(serde::Serialize)]
        struct R<'a> {
            username: &'a str,
            password: &'a str,
            kind: &'a str,
            is_admin: bool,
        }
        self.post(
            "/api/v1/admin/users",
            &R {
                username,
                password,
                kind,
                is_admin,
            },
        )
        .await
    }

    pub async fn audit(&self, repo: &str, limit: i64) -> Result<Page<AuditEntry>> {
        self.get(&format!("/api/v1/repos/{repo}/audit?limit={limit}"))
            .await
    }
}

/// Request body for POST /merge (CLI-side; server expects MergeRequest).
#[derive(Debug, Clone, serde::Serialize)]
pub struct MergeRequestBody {
    pub source_branch: String,
    pub target_branch: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strategy: Option<MergeStrategy>,
    #[serde(default)]
    pub as_change: bool,
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
