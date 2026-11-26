//! Remote file browsing and reading.

use super::{b64_encode, resolve_tree, HResult, Shared};
use crate::auth::{self, api_error, require_perm, AuthUser};
use crate::db::{RepoRow, UserRow};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use monorepo_core::api::*;
use monorepo_core::pathutil::validate_rel_path;
use monorepo_core::tree::Tree;
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
pub struct FileQuery {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub commit: Option<Uuid>,
    #[serde(default)]
    pub path: Option<String>,
}

async fn repo_and_tree(
    state: &crate::state::AppState,
    name: &str,
    q: &FileQuery,
    perm: &str,
    user: &UserRow,
) -> HResult<(RepoRow, Uuid, Tree)> {
    let row = auth::get_repo_or_404(state, name).await?;
    require_perm(state, name, user, perm).await?;
    let (commit_id, tree) = resolve_tree(state, &row, q.branch.as_deref(), q.commit).await?;
    Ok((row, commit_id, tree))
}

/// GET /repos/{name}/files — directory listing.
pub async fn list_or_read(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Query(q): Query<FileQuery>,
) -> HResult<Json<DirListing>> {
    let (row, commit_id, tree) =
        repo_and_tree(&state, &name, &q, perms::BROWSE, &user.user).await?;
    let path = q.path.clone().unwrap_or_default();
    if !path.is_empty() {
        validate_rel_path(&path).map_err(crate::auth::core_error)?;
    }
    if tree.contains(&path) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            format!("`{path}` is a file; use GET /file to read it"),
        ));
    }
    let entries = tree
        .list_dir(&path)
        .into_iter()
        .map(|(name, is_dir, size)| DirEntry { name, is_dir, size })
        .collect();
    let branch = q
        .branch
        .clone()
        .unwrap_or_else(|| row.default_branch.clone());
    Ok(Json(DirListing {
        path,
        branch,
        commit: commit_id,
        entries,
    }))
}

/// GET /repos/{name}/file?path=... — file contents (base64).
pub async fn read_file(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Query(q): Query<FileQuery>,
) -> HResult<Json<FileContent>> {
    let (row, commit_id, tree) =
        repo_and_tree(&state, &name, &q, perms::READ_FILES, &user.user).await?;
    let path = q.path.clone().unwrap_or_default();
    let path = validate_rel_path(&path).map_err(crate::auth::core_error)?;
    let entry = tree
        .get(&path)
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, format!("file `{path}` not found")))?;
    let branch = q
        .branch
        .clone()
        .unwrap_or_else(|| row.default_branch.clone());
    Ok(Json(FileContent {
        path,
        branch,
        commit: commit_id,
        sha256: entry.sha256_hex(),
        size: entry.content.len() as u64,
        content_base64: b64_encode(&entry.content),
    }))
}
