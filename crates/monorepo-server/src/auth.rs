//! Authentication, authorization and the `AuthUser` extractor.

use crate::db::UserRow;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::SaltString;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use monorepo_core::api::{ErrorBody, UserInfo};
use rand::RngCore;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::Arc;

pub const TOKEN_TTL_SECS: i64 = 30 * 24 * 3600; // 30 days

pub fn hash_password(password: &str) -> String {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .expect("argon2 hashing failed")
        .to_string()
}

pub fn verify_password(hash_str: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(hash_str) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Generate a raw bearer token (returned to the client exactly once).
pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Tokens are stored hashed — the DB never contains a usable credential.
pub fn token_hash(raw: &str) -> String {
    let mut h = Sha256::new();
    h.update(raw.as_bytes());
    hex::encode(h.finalize())
}

/// An authenticated caller, extracted from `Authorization: Bearer <token>`.
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub username: String,
    pub user: UserRow,
    pub client: String,
    /// SHA-256 of the raw bearer token (for revocation on logout).
    pub token_hash: String,
}

impl AuthUser {
    pub fn user_info(&self) -> UserInfo {
        UserInfo {
            username: self.username.clone(),
            kind: self.user.kind.clone(),
            is_admin: self.user.is_admin,
        }
    }
}

/// Permissions a user effectively holds on a repo.
pub async fn effective_perms(
    state: &crate::state::AppState,
    repo: &str,
    user: &UserRow,
) -> anyhow::Result<HashSet<String>> {
    if user.is_admin {
        return Ok(monorepo_core::api::perms::ALL
            .iter()
            .map(|s| s.to_string())
            .collect());
    }
    let mut perms = state.db.user_perms(repo, &user.username)?;
    // Server admins and the repo creator implicitly hold admin on the repo.
    if perms.contains(monorepo_core::api::perms::ADMIN) {
        return Ok(monorepo_core::api::perms::ALL
            .iter()
            .map(|s| s.to_string())
            .collect());
    }
    // Public repos grant read-level access to any authenticated user.
    if let Some(r) = state.db.get_repo(repo)? {
        if r.visibility == "public" {
            for p in [
                monorepo_core::api::perms::READ,
                monorepo_core::api::perms::BROWSE,
                monorepo_core::api::perms::READ_FILES,
                monorepo_core::api::perms::ISSUES,
            ] {
                perms.insert(p.to_string());
            }
        }
    }
    Ok(perms)
}

/// Require `perm` on `repo` for `user`; returns Err response on failure.
pub async fn require_perm(
    state: &crate::state::AppState,
    repo: &str,
    user: &UserRow,
    perm: &str,
) -> Result<(), Response> {
    let perms = effective_perms(state, repo, user)
        .await
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let ok =
        user.is_admin || perms.contains(monorepo_core::api::perms::ADMIN) || perms.contains(perm);
    if ok {
        Ok(())
    } else {
        Err(api_error(
            StatusCode::FORBIDDEN,
            format!("missing permission `{perm}` on repository `{repo}`"),
        ))
    }
}

/// Convenience: fetch repo row or 404.
pub async fn get_repo_or_404(
    state: &crate::state::AppState,
    name: &str,
) -> Result<crate::db::RepoRow, Response> {
    state
        .db
        .get_repo(name)
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .ok_or_else(|| {
            api_error(
                StatusCode::NOT_FOUND,
                format!("repository `{name}` not found"),
            )
        })
}

pub fn api_error(status: StatusCode, msg: impl Into<String>) -> Response {
    (
        status,
        Json(ErrorBody {
            error: msg.into(),
            details: None,
        }),
    )
        .into_response()
}

pub fn api_error_details(
    status: StatusCode,
    msg: impl Into<String>,
    details: serde_json::Value,
) -> Response {
    (
        status,
        Json(ErrorBody {
            error: msg.into(),
            details: Some(details),
        }),
    )
        .into_response()
}

/// Map a core error to an HTTP response.
pub fn core_error(e: monorepo_core::CoreError) -> Response {
    use monorepo_core::CoreError as C;
    let status = match &e {
        C::NotFound(_) => StatusCode::NOT_FOUND,
        C::PermissionDenied(_) => StatusCode::FORBIDDEN,
        C::Conflict(_) | C::MergeConflicts(_) => StatusCode::CONFLICT,
        C::InvalidPath(_, _) | C::InvalidState(_) | C::DiffFormat(_) => StatusCode::BAD_REQUEST,
        C::HashMismatch(_, _, _) => StatusCode::CONFLICT,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    api_error(status, e.to_string())
}

/// Map an anyhow error to a 500 response.
pub fn anyhow_error(e: anyhow::Error) -> Response {
    tracing::error!("internal error: {e:#}");
    api_error(StatusCode::INTERNAL_SERVER_ERROR, "internal server error")
}

impl FromRequestParts<Arc<crate::state::AppState>> for AuthUser {
    type Rejection = Response;

    fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<crate::state::AppState>,
    ) -> impl std::future::Future<Output = std::result::Result<Self, Self::Rejection>> + Send {
        let state = state.clone();
        async move {
            let header = parts
                .headers
                .get(axum::http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "missing bearer token"))?;
            let token = header
                .strip_prefix("Bearer ")
                .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "expected Bearer token"))?;
            let th = token_hash(token);
            let username = state
                .db
                .lookup_token(&th)
                .map_err(anyhow_error)?
                .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "invalid or expired token"))?;
            let user = state
                .db
                .get_user(&username)
                .map_err(anyhow_error)?
                .ok_or_else(|| api_error(StatusCode::UNAUTHORIZED, "unknown user"))?;
            let client = parts
                .headers
                .get("x-monorepo-client")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("unknown")
                .to_string();
            Ok(AuthUser {
                username,
                user,
                client,
                token_hash: th,
            })
        }
    }
}
