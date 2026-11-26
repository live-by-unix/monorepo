//! Repository CRUD, permissions, audit log and archive export.

use super::{get_branch_row, repo_info, storage_for, HResult, Shared};
use crate::auth::{self, api_error, require_perm, AuthUser};
use crate::db::{now, BranchRow, RepoRow};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::{response::IntoResponse, response::Response, Json};
use monorepo_core::api::*;
use monorepo_core::diff::{Commit, CommitMeta};
use monorepo_core::pathutil::validate_name;
use serde::Deserialize;
use uuid::Uuid;

async fn repo_or_404(state: &crate::state::AppState, name: &str) -> HResult<RepoRow> {
    auth::get_repo_or_404(state, name).await
}

pub async fn list_repos(
    State(state): State<Shared>,
    user: AuthUser,
) -> HResult<Json<Page<RepoInfo>>> {
    let repos = state.db.list_repos().map_err(auth::anyhow_error)?;
    let mut out = Vec::new();
    for r in repos {
        // Only list repos the user can read.
        let perms = auth::effective_perms(&state, &r.name, &user.user)
            .await
            .map_err(auth::anyhow_error)?;
        if user.user.is_admin
            || perms.contains(perms::READ)
            || perms.contains(perms::BROWSE)
            || r.visibility == "public"
        {
            out.push(repo_info(&r));
        }
    }
    Ok(Json(Page { items: out }))
}

pub async fn create_repo(
    State(state): State<Shared>,
    user: AuthUser,
    Json(req): Json<CreateRepoRequest>,
) -> HResult<(StatusCode, Json<RepoInfo>)> {
    let name = validate_name(&req.name, "repository").map_err(crate::auth::core_error)?;
    if state
        .db
        .get_repo(&name)
        .map_err(auth::anyhow_error)?
        .is_some()
    {
        return Err(api_error(
            StatusCode::CONFLICT,
            format!("repository `{name}` already exists"),
        ));
    }
    let visibility = match req.visibility {
        Visibility::Public => "public",
        Visibility::Private => "private",
    };
    let policy = match req.approval_policy {
        ApprovalPolicy::Auto => "auto",
        ApprovalPolicy::Manual => "manual",
    };
    let data_dir = state.repo_storage_dir(&name);
    std::fs::create_dir_all(&data_dir).map_err(|e| auth::anyhow_error(e.into()))?;

    let row = RepoRow {
        name: name.clone(),
        description: req.description,
        visibility: visibility.to_string(),
        approval_policy: policy.to_string(),
        default_branch: "main".to_string(),
        created_at: now(),
        created_by: user.username.clone(),
        data_dir: data_dir.to_string_lossy().to_string(),
    };
    state.db.create_repo(&row).map_err(auth::anyhow_error)?;

    // Default branch.
    let branch = BranchRow {
        repo: name.clone(),
        name: "main".into(),
        head_commit: None,
        is_default: true,
        protected: false,
        created_at: now(),
        created_by: user.username.clone(),
    };
    state
        .db
        .create_branch(&branch)
        .map_err(auth::anyhow_error)?;

    // Root commit: empty diff, no parents.
    let root = Commit {
        meta: CommitMeta {
            id: Uuid::new_v4(),
            parents: vec![],
            branch: "main".into(),
            author: user.username.clone(),
            client: user.client.clone(),
            timestamp: now(),
            message: "Initial commit".into(),
        },
        changes: vec![],
    };
    let storage = storage_for(&state, &row)?;
    storage
        .save_commit(&root)
        .map_err(crate::auth::core_error)?;
    state
        .db
        .update_branch_head(&name, "main", root.meta.id)
        .map_err(auth::anyhow_error)?;

    // Creator receives every permission.
    for p in perms::ALL {
        state
            .db
            .grant_perm(&name, &user.username, p)
            .map_err(auth::anyhow_error)?;
    }
    state
        .db
        .audit(
            &name,
            &user.username,
            "repo.create",
            &format!("created repository {name}"),
        )
        .map_err(auth::anyhow_error)?;

    Ok((StatusCode::CREATED, Json(repo_info(&row))))
}

pub async fn get_repo(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
) -> HResult<Json<RepoInfo>> {
    let row = repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    Ok(Json(repo_info(&row)))
}

pub async fn update_repo(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<UpdateRepoRequest>,
) -> HResult<Json<RepoInfo>> {
    repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ADMIN).await?;
    // A new default branch must reference an existing branch.
    if let Some(b) = &req.default_branch {
        get_branch_row(&state, &name, b).await?;
    }
    let vis = req.visibility.map(|v| match v {
        Visibility::Public => "public",
        Visibility::Private => "private",
    });
    let pol = req.approval_policy.map(|p| match p {
        ApprovalPolicy::Auto => "auto",
        ApprovalPolicy::Manual => "manual",
    });
    state
        .db
        .update_repo(
            &name,
            req.description.as_deref(),
            vis,
            pol,
            req.default_branch.as_deref(),
        )
        .map_err(auth::anyhow_error)?;
    state
        .db
        .audit(&name, &user.username, "repo.update", "metadata updated")
        .map_err(auth::anyhow_error)?;
    let fresh = repo_or_404(&state, &name).await?;
    Ok(Json(repo_info(&fresh)))
}

#[derive(Deserialize)]
pub struct BranchQuery {
    #[serde(default)]
    pub branch: Option<String>,
}

/// GET /repos/{name}/archive — tar archive of a branch head tree.
pub async fn archive(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Query(q): Query<BranchQuery>,
) -> HResult<Response> {
    let row = repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ_FILES).await?;
    let (_, head) = super::resolve_head(&state, &row, q.branch.as_deref()).await?;
    let storage = storage_for(&state, &row)?;
    let tree = storage.tree_of(head).map_err(crate::auth::core_error)?;

    let mut tar_buf = Vec::new();
    {
        let mut builder = tar::Builder::new(&mut tar_buf);
        for (path, entry) in &tree.files {
            let mut header = tar::Header::new_gnu();
            header.set_size(entry.content.len() as u64);
            header.set_mode(0o644);
            header.set_cksum();
            builder
                .append_data(&mut header, path, entry.content.as_slice())
                .map_err(|e| auth::anyhow_error(e.into()))?;
        }
        builder.finish().map_err(|e| auth::anyhow_error(e.into()))?;
    }
    let branch = q.branch.unwrap_or_else(|| row.default_branch.clone());
    Ok((
        [
            ("content-type", "application/x-tar"),
            (
                "content-disposition",
                &format!("attachment; filename=\"{name}-{branch}.tar\""),
            ),
        ],
        tar_buf,
    )
        .into_response())
}

/// GET /repos/{name}/audit — audit log (admin only).
pub async fn audit_log(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> HResult<Json<Page<AuditEntry>>> {
    let _row = repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ADMIN).await?;
    let limit = q
        .get("limit")
        .and_then(|s| s.parse().ok())
        .unwrap_or(100i64)
        .clamp(1, 1000);
    let rows = state
        .db
        .list_audit(&name, limit)
        .map_err(auth::anyhow_error)?;
    Ok(Json(Page {
        items: rows
            .into_iter()
            .map(|r| AuditEntry {
                id: r.id,
                actor: r.actor,
                action: r.action,
                detail: r.detail,
                created_at: r.created_at,
            })
            .collect(),
    }))
}

// ---------- permissions ----------

pub async fn list_permissions(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
) -> HResult<Json<Vec<PermissionEntry>>> {
    repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ADMIN).await?;
    let grants = state
        .db
        .repo_permissions(&name)
        .map_err(auth::anyhow_error)?;
    Ok(Json(
        grants
            .into_iter()
            .map(|(username, permissions)| PermissionEntry {
                username,
                permissions,
            })
            .collect(),
    ))
}

fn validate_perms(perms_list: &[String]) -> HResult<()> {
    for p in perms_list {
        if !perms::ALL.contains(&p.as_str()) {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                format!("unknown permission `{p}`"),
            ));
        }
    }
    Ok(())
}

pub async fn grant_permissions(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<GrantRequest>,
) -> HResult<Json<Vec<PermissionEntry>>> {
    repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ADMIN).await?;
    validate_perms(&req.permissions)?;
    if !state
        .db
        .user_exists(&req.username)
        .map_err(auth::anyhow_error)?
    {
        return Err(api_error(
            StatusCode::NOT_FOUND,
            format!("user `{}` not found", req.username),
        ));
    }
    for p in &req.permissions {
        state
            .db
            .grant_perm(&name, &req.username, p)
            .map_err(auth::anyhow_error)?;
    }
    state
        .db
        .audit(
            &name,
            &user.username,
            "perm.grant",
            &format!("{} += {}", req.username, req.permissions.join(",")),
        )
        .map_err(auth::anyhow_error)?;
    list_permissions(State(state), user, Path(name)).await
}

#[derive(Deserialize)]
pub struct RevokeRequest {
    pub username: String,
    #[serde(default)]
    pub permissions: Vec<String>,
}

pub async fn revoke_permissions(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<RevokeRequest>,
) -> HResult<Json<Vec<PermissionEntry>>> {
    repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ADMIN).await?;
    if req.permissions.is_empty() {
        // Revoke everything for this user.
        for p in perms::ALL {
            state
                .db
                .revoke_perm(&name, &req.username, p)
                .map_err(auth::anyhow_error)?;
        }
    } else {
        for p in &req.permissions {
            state
                .db
                .revoke_perm(&name, &req.username, p)
                .map_err(auth::anyhow_error)?;
        }
    }
    state
        .db
        .audit(
            &name,
            &user.username,
            "perm.revoke",
            &format!("{} -= {}", req.username, req.permissions.join(",")),
        )
        .map_err(auth::anyhow_error)?;
    list_permissions(State(state), user, Path(name)).await
}
