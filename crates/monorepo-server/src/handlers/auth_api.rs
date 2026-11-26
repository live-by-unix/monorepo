//! Auth and server-info endpoints.

use super::{HResult, Shared};
use crate::auth::{self, api_error, AuthUser};
use axum::extract::State;
use axum::http::StatusCode;
use axum::Json;
use monorepo_core::api::*;

pub async fn server_info(State(_state): State<Shared>) -> Json<ServerInfo> {
    Json(ServerInfo {
        name: "monorepo".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        protocol: 1,
    })
}

pub async fn login(
    State(state): State<Shared>,
    Json(req): Json<LoginRequest>,
) -> HResult<Json<LoginResponse>> {
    let user = state
        .db
        .get_user(&req.username)
        .map_err(auth::anyhow_error)?
        .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "invalid credentials"))?;
    if !auth::verify_password(&user.pass_hash, &req.password) {
        return Err(api_error(StatusCode::UNAUTHORIZED, "invalid credentials"));
    }
    let raw = auth::generate_token();
    state
        .db
        .create_token(
            &auth::token_hash(&raw),
            &user.username,
            auth::TOKEN_TTL_SECS,
        )
        .map_err(auth::anyhow_error)?;
    state
        .db
        .audit("", &user.username, "auth.login", "")
        .map_err(auth::anyhow_error)?;
    Ok(Json(LoginResponse {
        token: raw,
        user: UserInfo {
            username: user.username,
            kind: user.kind,
            is_admin: user.is_admin,
        },
    }))
}

pub async fn logout(
    State(state): State<Shared>,
    user: AuthUser,
) -> HResult<Json<serde_json::Value>> {
    state
        .db
        .revoke_token(&user.token_hash)
        .map_err(auth::anyhow_error)?;
    state
        .db
        .audit("", &user.username, "auth.logout", "")
        .map_err(auth::anyhow_error)?;
    Ok(Json(serde_json::json!({"ok": true})))
}

pub async fn me(user: AuthUser) -> Json<UserInfo> {
    Json(user.user_info())
}
