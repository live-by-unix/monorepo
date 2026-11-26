//! Remote editing sessions.
//!
//! A session binds (repo, branch, path) to the file's content hash at open
//! time. Clients stage new content server-side via PUT; submission converts
//! staged sessions into change ops which then go through approval.

use super::{b64_decode, b64_encode, get_branch_row, resolve_head, HResult, Shared};
use crate::auth::{self, api_error, require_perm, AuthUser};
use crate::db::{now, SessionRow};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use monorepo_core::api::*;
use monorepo_core::hash::hex_sha256;
use monorepo_core::pathutil::validate_rel_path;
use serde::Deserialize;
use uuid::Uuid;

const SESSION_TTL_SECS: i64 = 24 * 3600;

#[derive(Deserialize)]
pub struct SessionPath {
    pub id: Uuid,
}

fn session_info(s: &SessionRow) -> SessionInfo {
    SessionInfo {
        id: s.id,
        repo: s.repo.clone(),
        branch: s.branch.clone(),
        path: s.path.clone(),
        base_sha256: s.base_sha256.clone(),
        staged_sha256: s.staged_sha256.clone(),
        has_staged_content: s.staged_content.is_some(),
        expires_at: s.expires_at,
    }
}

async fn owned_session(
    state: &crate::state::AppState,
    id: Uuid,
    user: &AuthUser,
) -> HResult<SessionRow> {
    let s = state
        .db
        .get_session(id)
        .map_err(auth::anyhow_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "session not found"))?;
    if s.expires_at < now() {
        return Err(api_error(StatusCode::GONE, "session expired"));
    }
    if s.created_by != user.username && !user.user.is_admin {
        return Err(api_error(StatusCode::FORBIDDEN, "not your session"));
    }
    Ok(s)
}

/// POST /repos/{name}/sessions {branch, path}
pub async fn open_session(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<OpenSessionRequest>,
) -> HResult<(StatusCode, Json<serde_json::Value>)> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::EDIT).await?;
    let path = validate_rel_path(&req.path).map_err(crate::auth::core_error)?;
    get_branch_row(&state, &name, &req.branch).await?;
    let (_, head) = resolve_head(&state, &repo, Some(&req.branch)).await?;
    let storage = super::storage_for(&state, &repo)?;
    let tree = storage.tree_of(head).map_err(crate::auth::core_error)?;
    let base_sha256 = tree.get(&path).map(|e| e.sha256_hex());

    state
        .db
        .purge_expired_sessions()
        .map_err(auth::anyhow_error)?;
    let s = SessionRow {
        id: Uuid::new_v4(),
        repo: name.clone(),
        branch: req.branch.clone(),
        path,
        base_sha256,
        staged_content: None,
        staged_sha256: None,
        created_by: user.username.clone(),
        created_at: now(),
        expires_at: now() + SESSION_TTL_SECS,
    };
    state.db.create_session(&s).map_err(auth::anyhow_error)?;
    state
        .db
        .audit(
            &name,
            &user.username,
            "session.open",
            &format!("{} on {}", s.path, s.branch),
        )
        .map_err(auth::anyhow_error)?;

    // Include current content for convenience.
    let content_b64 = tree
        .get(&s.path)
        .map(|e| b64_encode(&e.content))
        .unwrap_or_default();
    Ok((
        StatusCode::CREATED,
        Json(serde_json::json!({
            "session": session_info(&s),
            "content_base64": content_b64,
        })),
    ))
}

/// GET /repos/{name}/sessions/{id} — session info + effective content.
pub async fn get_session(
    State(state): State<Shared>,
    user: AuthUser,
    Path((repo_name, id)): Path<(String, Uuid)>,
) -> HResult<Json<serde_json::Value>> {
    let s = owned_session(&state, id, &user).await?;
    if s.repo != repo_name {
        return Err(api_error(StatusCode::NOT_FOUND, "session not found"));
    }
    let repo = auth::get_repo_or_404(&state, &repo_name).await?;
    require_perm(&state, &repo_name, &user.user, perms::READ_FILES).await?;
    // Effective content: staged if present, else current file content.
    let content = if let Some(c) = &s.staged_content {
        b64_encode(c)
    } else {
        let (_, head) = resolve_head(&state, &repo, Some(&s.branch)).await?;
        let storage = super::storage_for(&state, &repo)?;
        let tree = storage.tree_of(head).map_err(crate::auth::core_error)?;
        tree.get(&s.path)
            .map(|e| b64_encode(&e.content))
            .unwrap_or_default()
    };
    Ok(Json(serde_json::json!({
        "session": session_info(&s),
        "content_base64": content,
    })))
}

/// PUT /repos/{name}/sessions/{id} {content_base64} — stage new content.
pub async fn update_session(
    State(state): State<Shared>,
    user: AuthUser,
    Path((repo_name, id)): Path<(String, Uuid)>,
    Json(req): Json<UpdateSessionRequest>,
) -> HResult<Json<SessionInfo>> {
    let s = owned_session(&state, id, &user).await?;
    if s.repo != repo_name {
        return Err(api_error(StatusCode::NOT_FOUND, "session not found"));
    }
    require_perm(&state, &repo_name, &user.user, perms::EDIT).await?;
    let content = b64_decode(&req.content_base64)?;
    let sha = hex_sha256(&content);
    state
        .db
        .stage_session_content(id, &content, &sha)
        .map_err(auth::anyhow_error)?;
    let fresh = state
        .db
        .get_session(id)
        .map_err(auth::anyhow_error)?
        .unwrap();
    Ok(Json(session_info(&fresh)))
}

/// DELETE /repos/{name}/sessions/{id}
pub async fn close_session(
    State(state): State<Shared>,
    user: AuthUser,
    Path((repo_name, id)): Path<(String, Uuid)>,
) -> HResult<Json<serde_json::Value>> {
    let s = owned_session(&state, id, &user).await?;
    if s.repo != repo_name {
        return Err(api_error(StatusCode::NOT_FOUND, "session not found"));
    }
    state.db.delete_session(id).map_err(auth::anyhow_error)?;
    Ok(Json(serde_json::json!({"closed": id.to_string()})))
}
