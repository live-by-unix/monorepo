//! Branch CRUD and comparison.

use super::{branch_info, resolve_head, HResult, Shared};
use crate::auth::{self, api_error, require_perm, AuthUser};
use crate::db::{now, BranchRow};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use monorepo_core::api::*;
use monorepo_core::pathutil::validate_name;
use monorepo_core::tree::diff_trees;
use uuid::Uuid;

pub async fn list_branches(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
) -> HResult<Json<Page<BranchInfo>>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::BROWSE).await?;
    let rows = state.db.list_branches(&name).map_err(auth::anyhow_error)?;
    Ok(Json(Page {
        items: rows.iter().map(|b| branch_info(b, &repo)).collect(),
    }))
}

pub async fn get_branch(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, branch)): Path<(String, String)>,
) -> HResult<Json<BranchInfo>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::BROWSE).await?;
    let row = state
        .db
        .get_branch(&name, &branch)
        .map_err(auth::anyhow_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "branch not found"))?;
    Ok(Json(branch_info(&row, &repo)))
}

pub async fn create_branch(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<CreateBranchRequest>,
) -> HResult<(StatusCode, Json<BranchInfo>)> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::CREATE_BRANCH).await?;
    let bname = validate_name(&req.name, "branch").map_err(crate::auth::core_error)?;
    if state
        .db
        .get_branch(&name, &bname)
        .map_err(auth::anyhow_error)?
        .is_some()
    {
        return Err(api_error(
            StatusCode::CONFLICT,
            format!("branch `{bname}` already exists"),
        ));
    }
    // Resolve the starting commit: explicit commit id, or head of source branch.
    let start = match req.from_commit {
        Some(c) => c,
        None => {
            let src = req.from_branch.as_deref().unwrap_or(&repo.default_branch);
            let (_, head) = resolve_head(&state, &repo, Some(src)).await?;
            head
        }
    };
    let storage = super::storage_for(&state, &repo)?;
    if !storage.commit_exists(start) {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            format!("starting commit {start} not found"),
        ));
    }
    let row = BranchRow {
        repo: name.clone(),
        name: bname.clone(),
        head_commit: Some(start),
        is_default: false,
        protected: false,
        created_at: now(),
        created_by: user.username.clone(),
    };
    state.db.create_branch(&row).map_err(auth::anyhow_error)?;
    state
        .db
        .audit(
            &name,
            &user.username,
            "branch.create",
            &format!("branch {bname} at {start}"),
        )
        .map_err(auth::anyhow_error)?;
    Ok((StatusCode::CREATED, Json(branch_info(&row, &repo))))
}

pub async fn delete_branch(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, branch)): Path<(String, String)>,
) -> HResult<Json<serde_json::Value>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    let row = state
        .db
        .get_branch(&name, &branch)
        .map_err(auth::anyhow_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "branch not found"))?;
    require_perm(&state, &name, &user.user, perms::DELETE_BRANCH).await?;
    if row.is_default || branch == repo.default_branch {
        return Err(api_error(
            StatusCode::CONFLICT,
            "cannot delete the default branch",
        ));
    }
    if row.protected {
        // Protected branches require repo admin to delete.
        require_perm(&state, &name, &user.user, perms::ADMIN).await?;
    }
    // Refuse if open PRs reference this branch.
    let prs = state
        .db
        .open_prs_for_branch(&name, &branch)
        .map_err(auth::anyhow_error)?;
    if !prs.is_empty() {
        return Err(api_error(
            StatusCode::CONFLICT,
            format!(
                "branch `{branch}` is referenced by {} open pull request(s)",
                prs.len()
            ),
        ));
    }
    state
        .db
        .delete_branch(&name, &branch)
        .map_err(auth::anyhow_error)?;
    state
        .db
        .audit(
            &name,
            &user.username,
            "branch.delete",
            &format!("branch {branch}"),
        )
        .map_err(auth::anyhow_error)?;
    Ok(Json(serde_json::json!({"deleted": branch})))
}

/// POST /repos/{name}/branches/compare {a, b}
/// Compares two refs (branch names or commit ids).
pub async fn compare(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<CompareRequest>,
) -> HResult<Json<CompareResult>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::BROWSE).await?;
    let storage = super::storage_for(&state, &repo)?;

    // Each ref is either a branch name or a commit id.
    async fn resolve_ref(
        state: &crate::state::AppState,
        repo: &crate::db::RepoRow,
        storage: &monorepo_core::storage::Storage,
        r: &str,
    ) -> HResult<Uuid> {
        if Uuid::parse_str(r).is_err() {
            if let Some(b) = state
                .db
                .get_branch(&repo.name, r)
                .map_err(auth::anyhow_error)?
            {
                if let Some(h) = b.head_commit {
                    return Ok(h);
                }
                return Err(api_error(
                    StatusCode::CONFLICT,
                    format!("branch `{r}` has no commits"),
                ));
            }
        }
        if let Ok(u) = Uuid::parse_str(r) {
            if storage.commit_exists(u) {
                return Ok(u);
            }
            return Err(api_error(
                StatusCode::NOT_FOUND,
                format!("commit `{r}` not found"),
            ));
        }
        Err(api_error(
            StatusCode::NOT_FOUND,
            format!("ref `{r}` not found"),
        ))
    }

    let ra = resolve_ref(&state, &repo, &storage, &req.a).await?;
    let rb = resolve_ref(&state, &repo, &storage, &req.b).await?;

    let anc_a: std::collections::HashSet<Uuid> = storage
        .history_from(ra)
        .map_err(crate::auth::core_error)?
        .into_iter()
        .map(|m| m.id)
        .collect();
    let hist_b = storage.history_from(rb).map_err(crate::auth::core_error)?;
    let anc_b: std::collections::HashSet<Uuid> = hist_b.iter().map(|m| m.id).collect();
    let ahead = anc_a.difference(&anc_b).count();
    let behind = anc_b.difference(&anc_a).count();
    let merge_base = storage
        .merge_base(ra, rb)
        .map_err(crate::auth::core_error)?;

    let tree_a = storage.tree_of(ra).map_err(crate::auth::core_error)?;
    let tree_b = storage.tree_of(rb).map_err(crate::auth::core_error)?;
    let diff = diff_trees(&tree_a, &tree_b);
    let files_changed = diff.len();

    Ok(Json(CompareResult {
        merge_base,
        ahead,
        behind,
        files_changed,
        diff,
    }))
}
