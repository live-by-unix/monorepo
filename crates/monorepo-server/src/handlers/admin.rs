//! Server-administration endpoints: user management.

use super::{HResult, Shared};
use crate::auth::{self, api_error, AuthUser};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use serde::Deserialize;

#[derive(Deserialize)]
pub struct CreateUserRequest {
    pub username: String,
    pub password: String,
    #[serde(default = "default_kind")]
    pub kind: String,
    #[serde(default)]
    pub is_admin: bool,
}

fn default_kind() -> String {
    "user".into()
}

fn user_json(u: &crate::db::UserRow) -> serde_json::Value {
    serde_json::json!({
        "username": u.username,
        "kind": u.kind,
        "is_admin": u.is_admin,
        "created_at": u.created_at,
    })
}

/// GET /admin/users — list users (server admin only).
pub async fn list_users(
    State(state): State<Shared>,
    user: AuthUser,
) -> HResult<Json<Vec<serde_json::Value>>> {
    if !user.user.is_admin {
        return Err(api_error(StatusCode::FORBIDDEN, "server admin required"));
    }
    let users = state.db.list_users().map_err(auth::anyhow_error)?;
    Ok(Json(users.iter().map(user_json).collect()))
}

/// POST /admin/users — create a user or agent account (server admin only).
pub async fn create_user(
    State(state): State<Shared>,
    user: AuthUser,
    Json(req): Json<CreateUserRequest>,
) -> HResult<(StatusCode, Json<serde_json::Value>)> {
    if !user.user.is_admin {
        return Err(api_error(StatusCode::FORBIDDEN, "server admin required"));
    }
    if req.username.is_empty()
        || req.username.len() > 64
        || !req
            .username
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
    {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "invalid username (ascii alnum, '_', '-', '.' only)",
        ));
    }
    if req.password.len() < 8 {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "password must be at least 8 characters",
        ));
    }
    if req.kind != "user" && req.kind != "agent" {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "kind must be 'user' or 'agent'",
        ));
    }
    if state
        .db
        .user_exists(&req.username)
        .map_err(auth::anyhow_error)?
    {
        return Err(api_error(
            StatusCode::CONFLICT,
            format!("user `{}` already exists", req.username),
        ));
    }
    let hash = auth::hash_password(&req.password);
    state
        .db
        .create_user(&req.username, &hash, &req.kind, req.is_admin)
        .map_err(auth::anyhow_error)?;
    state
        .db
        .audit("", &user.username, "admin.user_create", &req.username)
        .map_err(auth::anyhow_error)?;
    let u = state
        .db
        .get_user(&req.username)
        .map_err(auth::anyhow_error)?
        .unwrap();
    Ok((StatusCode::CREATED, Json(user_json(&u))))
}
