//! HTTP API handlers, split by resource area.
//!
//! Route map (all under `/api/v1` unless noted):
//!
//! ```text
//! GET  /healthz
//! GET  /api/v1/info
//! POST /api/v1/auth/login|logout        GET /api/v1/auth/me
//! repos:    GET/POST /repos              GET/PATCH /repos/{name}
//!           GET /repos/{name}/archive    GET /repos/{name}/audit
//! branches: GET/POST /repos/{name}/branches   DELETE /repos/{name}/branches/{b}
//!           GET /repos/{name}/branches/{b}    POST /repos/{name}/branches/compare
//! files:    GET /repos/{name}/files       GET /repos/{name}/file
//! sessions: POST/GET/DELETE /repos/{name}/sessions[/{id}]  PUT .../sessions/{id}
//! changes:  GET/POST /repos/{name}/changes   GET /repos/{name}/changes/{id}
//!           GET /repos/{name}/changes/{id}/diff
//!           POST /repos/{name}/changes/{id}/approve|reject
//! commits:  GET /repos/{name}/commits     GET /repos/{name}/commits/{id}
//!           DELETE /repos/{name}/commits/{id}/diff
//!           POST /repos/{name}/commits/{id}/revert
//!           POST /repos/{name}/merge
//! prs:      GET/POST /repos/{name}/prs     GET/PATCH /repos/{name}/prs/{id}
//!           POST /repos/{name}/prs/{id}/reviews|comments|merge|close|reopen
//!           GET  /repos/{name}/prs/{id}/reviews|comments
//! issues:   GET/POST /repos/{name}/issues   GET/PATCH /repos/{name}/issues/{id}
//!           POST /repos/{name}/issues/{id}/comments   GET .../comments
//! perms:    GET/POST /repos/{name}/permissions       POST .../permissions/revoke
//! admin:    GET/POST /admin/users
//! ```

pub mod admin;
pub mod auth_api;
pub mod branches;
pub mod changes;
pub mod collab;
pub mod files;
pub mod repos;
pub mod sessions;

use crate::auth::{anyhow_error, api_error, AuthUser};
use crate::db::{BranchRow, ChangeRow, RepoRow};
use crate::state::AppState;
use axum::routing::{delete, get, post};
use axum::Router;
use monorepo_core::api::*;
use monorepo_core::diff::Commit;
use monorepo_core::storage::Storage;
use monorepo_core::tree::Tree;
use std::sync::Arc;
use uuid::Uuid;

pub type Shared = Arc<AppState>;
pub type HResult<T> = Result<T, axum::response::Response>;

/// Map a core error into an HTTP response for use with `?`-free sites.
pub fn cerr(e: monorepo_core::CoreError) -> axum::response::Response {
    crate::auth::core_error(e)
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/v1/info", get(auth_api::server_info))
        .route("/api/v1/auth/login", post(auth_api::login))
        .route("/api/v1/auth/logout", post(auth_api::logout))
        .route("/api/v1/auth/me", get(auth_api::me))
        // repos
        .route(
            "/api/v1/repos",
            get(repos::list_repos).post(repos::create_repo),
        )
        .route(
            "/api/v1/repos/{name}",
            get(repos::get_repo).patch(repos::update_repo),
        )
        .route("/api/v1/repos/{name}/archive", get(repos::archive))
        .route("/api/v1/repos/{name}/audit", get(repos::audit_log))
        .route(
            "/api/v1/repos/{name}/permissions",
            get(repos::list_permissions).post(repos::grant_permissions),
        )
        .route(
            "/api/v1/repos/{name}/permissions/revoke",
            post(repos::revoke_permissions),
        )
        // branches
        .route(
            "/api/v1/repos/{name}/branches",
            get(branches::list_branches).post(branches::create_branch),
        )
        .route(
            "/api/v1/repos/{name}/branches/compare",
            post(branches::compare),
        )
        .route(
            "/api/v1/repos/{name}/branches/{branch}",
            get(branches::get_branch).delete(branches::delete_branch),
        )
        // files
        .route("/api/v1/repos/{name}/files", get(files::list_or_read))
        .route("/api/v1/repos/{name}/file", get(files::read_file))
        // sessions
        .route(
            "/api/v1/repos/{name}/sessions",
            post(sessions::open_session),
        )
        .route(
            "/api/v1/repos/{name}/sessions/{id}",
            get(sessions::get_session)
                .put(sessions::update_session)
                .delete(sessions::close_session),
        )
        // changes
        .route(
            "/api/v1/repos/{name}/changes",
            get(changes::list_changes).post(changes::submit_change),
        )
        .route(
            "/api/v1/repos/{name}/changes/{id}",
            get(changes::get_change),
        )
        .route(
            "/api/v1/repos/{name}/changes/{id}/diff",
            get(changes::change_diff),
        )
        .route(
            "/api/v1/repos/{name}/changes/{id}/approve",
            post(changes::approve_change),
        )
        .route(
            "/api/v1/repos/{name}/changes/{id}/reject",
            post(changes::reject_change),
        )
        // commits
        .route("/api/v1/repos/{name}/commits", get(changes::list_commits))
        .route(
            "/api/v1/repos/{name}/commits/{id}",
            get(changes::get_commit),
        )
        .route(
            "/api/v1/repos/{name}/commits/{id}/diff",
            delete(changes::delete_commit_diff),
        )
        .route(
            "/api/v1/repos/{name}/commits/{id}/revert",
            post(changes::revert_commit),
        )
        .route("/api/v1/repos/{name}/merge", post(changes::merge_branches))
        // pull requests
        .route(
            "/api/v1/repos/{name}/prs",
            get(collab::list_prs).post(collab::create_pr),
        )
        .route(
            "/api/v1/repos/{name}/prs/{id}",
            get(collab::get_pr).patch(collab::update_pr),
        )
        .route(
            "/api/v1/repos/{name}/prs/{id}/reviews",
            get(collab::list_reviews).post(collab::create_review),
        )
        .route(
            "/api/v1/repos/{name}/prs/{id}/comments",
            get(collab::list_pr_comments).post(collab::create_pr_comment),
        )
        .route(
            "/api/v1/repos/{name}/prs/{id}/merge",
            post(collab::merge_pr),
        )
        .route(
            "/api/v1/repos/{name}/prs/{id}/close",
            post(collab::close_pr),
        )
        .route(
            "/api/v1/repos/{name}/prs/{id}/reopen",
            post(collab::reopen_pr),
        )
        // issues
        .route(
            "/api/v1/repos/{name}/issues",
            get(collab::list_issues).post(collab::create_issue),
        )
        .route(
            "/api/v1/repos/{name}/issues/{id}",
            get(collab::get_issue).patch(collab::update_issue),
        )
        .route(
            "/api/v1/repos/{name}/issues/{id}/comments",
            get(collab::list_issue_comments).post(collab::create_issue_comment),
        )
        // admin
        .route(
            "/api/v1/admin/users",
            get(admin::list_users).post(admin::create_user),
        )
}

// ---------- shared helpers ----------

pub fn storage_for(state: &AppState, repo: &RepoRow) -> HResult<Storage> {
    state.storage(&repo.name).map_err(anyhow_error)
}

pub fn repo_info(row: &RepoRow) -> RepoInfo {
    RepoInfo {
        name: row.name.clone(),
        description: row.description.clone(),
        visibility: match row.visibility.as_str() {
            "public" => Visibility::Public,
            _ => Visibility::Private,
        },
        approval_policy: match row.approval_policy.as_str() {
            "auto" => ApprovalPolicy::Auto,
            _ => ApprovalPolicy::Manual,
        },
        default_branch: row.default_branch.clone(),
        created_at: row.created_at,
        created_by: row.created_by.clone(),
    }
}

pub fn branch_info(row: &BranchRow, repo: &RepoRow) -> BranchInfo {
    BranchInfo {
        name: row.name.clone(),
        head_commit: row.head_commit,
        is_default: row.is_default || row.name == repo.default_branch,
        protected: row.protected,
        created_at: row.created_at,
        created_by: row.created_by.clone(),
    }
}

pub fn change_info(row: &ChangeRow) -> HResult<ChangeInfo> {
    let ops: Vec<ChangeOp> = serde_json::from_str(&row.ops_json)
        .map_err(|e| api_error(axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(ChangeInfo {
        id: row.id,
        repo: row.repo.clone(),
        branch: row.branch.clone(),
        message: row.message.clone(),
        author: row.author.clone(),
        status: match row.status.as_str() {
            "approved" => ChangeStatus::Approved,
            "rejected" => ChangeStatus::Rejected,
            _ => ChangeStatus::Pending,
        },
        commit_id: row.commit_id,
        created_at: row.created_at,
        decided_at: row.decided_at,
        decided_by: row.decided_by.clone(),
        reject_reason: row.reject_reason.clone(),
        ops,
        merge_source_head: row.merge_source_head,
        merge_source_branch: row.merge_source_branch.clone(),
        merge_strategy: row
            .merge_strategy
            .as_deref()
            .and_then(|s| serde_json::from_value(serde_json::Value::String(s.to_string())).ok()),
    })
}

pub fn commit_info(commit: &Commit) -> CommitInfo {
    let mut additions = 0usize;
    let mut deletions = 0usize;
    for c in &commit.changes {
        match c.op {
            monorepo_core::diff::Op::Add => {
                additions += c.new.as_ref().map(|b| b.len()).unwrap_or(0)
            }
            monorepo_core::diff::Op::Delete => {
                deletions += c.old.as_ref().map(|b| b.len()).unwrap_or(0)
            }
            _ => {
                additions += c.new.as_ref().map(|b| b.len()).unwrap_or(0);
                deletions += c.old.as_ref().map(|b| b.len()).unwrap_or(0);
            }
        }
    }
    CommitInfo {
        id: commit.meta.id,
        parents: commit.meta.parents.clone(),
        branch: commit.meta.branch.clone(),
        author: commit.meta.author.clone(),
        client: commit.meta.client.clone(),
        timestamp: commit.meta.timestamp,
        message: commit.meta.message.clone(),
        files_changed: commit.changes.len(),
        additions,
        deletions,
    }
}

/// Get a branch row or 404.
pub async fn get_branch_row(state: &AppState, repo: &str, name: &str) -> HResult<BranchRow> {
    state
        .db
        .get_branch(repo, name)
        .map_err(anyhow_error)?
        .ok_or_else(|| api_error(axum::http::StatusCode::NOT_FOUND, "branch not found"))
}

/// Resolve a `branch` query param (or repo default) to its head commit id.
pub async fn resolve_head(
    state: &AppState,
    repo: &RepoRow,
    branch: Option<&str>,
) -> HResult<(BranchRow, Uuid)> {
    let name = branch.unwrap_or(&repo.default_branch);
    let b = get_branch_row(state, &repo.name, name).await?;
    let head = b.head_commit.ok_or_else(|| {
        api_error(
            axum::http::StatusCode::CONFLICT,
            format!("branch `{name}` has no commits"),
        )
    })?;
    Ok((b, head))
}

/// Resolve either a branch name or a raw commit id to (commit_id, tree).
pub async fn resolve_tree(
    state: &AppState,
    repo: &RepoRow,
    branch: Option<&str>,
    commit: Option<Uuid>,
) -> HResult<(Uuid, Tree)> {
    let storage = storage_for(state, repo)?;
    let id = match commit {
        Some(c) => c,
        None => resolve_head(state, repo, branch).await?.1,
    };
    if !storage.commit_exists(id) {
        return Err(api_error(
            axum::http::StatusCode::NOT_FOUND,
            format!("commit {id} not found"),
        ));
    }
    let tree = storage.tree_of(id).map_err(crate::auth::core_error)?;
    Ok((id, tree))
}

/// Load a change row scoped to a repo (404 if wrong repo).
pub async fn get_change_row(state: &AppState, repo: &str, id: Uuid) -> HResult<ChangeRow> {
    let c = state
        .db
        .get_change(id)
        .map_err(anyhow_error)?
        .ok_or_else(|| api_error(axum::http::StatusCode::NOT_FOUND, "change not found"))?;
    if c.repo != repo {
        return Err(api_error(
            axum::http::StatusCode::NOT_FOUND,
            "change not found",
        ));
    }
    Ok(c)
}

pub fn b64_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(data)
}

pub fn b64_decode(s: &str) -> HResult<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(s)
        .map_err(|e| {
            api_error(
                axum::http::StatusCode::BAD_REQUEST,
                format!("bad base64: {e}"),
            )
        })
}

/// Extract the repo name path param.
pub fn repo_param(name: &str) -> String {
    name.to_string()
}

#[allow(dead_code)]
fn _unused(_: AuthUser) {}
