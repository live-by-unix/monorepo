//! Change submission, approval, commits, revert, merge and diff deletion.
//!
//! This is the heart of the server: every mutation of repository content
//! flows through a *change* that is validated against the authoritative
//! server-side tree and then either committed immediately (auto policy) or
//! held for approval.

use super::{
    b64_decode, b64_encode, change_info, commit_info, get_branch_row, get_change_row, resolve_head,
    storage_for, HResult, Shared,
};
use crate::auth::{self, api_error, api_error_details, require_perm, AuthUser};
use crate::db::{now, ChangeRow, RepoRow};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use monorepo_core::api::*;
use monorepo_core::diff::{Commit, CommitMeta, FileChange, Op};
use monorepo_core::merge::{self, MergeStrategy};
use monorepo_core::pathutil::validate_rel_path;
use monorepo_core::storage::Storage;
use monorepo_core::tree::{diff_trees, reverse_changes, Tree};
use serde::Deserialize;
use std::collections::HashMap;
use uuid::Uuid;

// ---------- op plumbing ----------

/// A validated file operation with decoded content.
struct ResolvedOp {
    path: String,
    kind: OpKind,
    content: Option<Vec<u8>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OpKind {
    Add,
    Modify,
    Delete,
}

fn sha_of(tree: &Tree, path: &str) -> Option<String> {
    tree.get(path).map(|e| e.sha256_hex())
}

/// Parse the `op` string of a ChangeOp.
fn parse_op_kind(s: &str) -> HResult<OpKind> {
    match s {
        "add" => Ok(OpKind::Add),
        "modify" => Ok(OpKind::Modify),
        "delete" => Ok(OpKind::Delete),
        _ => Err(api_error(
            StatusCode::BAD_REQUEST,
            format!("unknown op `{s}` (expected add|modify|delete)"),
        )),
    }
}

type BaseHashes = HashMap<String, Option<String>>;

/// Resolve raw ChangeOps into validated ResolvedOps against `tree`,
/// enforcing existence rules and optional base-sha checks.
/// Returns (ops, base_hashes) where base_hashes maps each touched path to
/// the sha256 of the file at validation time (null = absent).
fn resolve_ops(tree: &Tree, ops: &[ChangeOp]) -> HResult<(Vec<ResolvedOp>, BaseHashes)> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::with_capacity(ops.len());
    let mut base_hashes = HashMap::new();
    for op in ops {
        let path = validate_rel_path(&op.path).map_err(crate::auth::core_error)?;
        if !seen.insert(path.clone()) {
            return Err(api_error(
                StatusCode::BAD_REQUEST,
                format!("duplicate op for path `{path}`"),
            ));
        }
        let kind = parse_op_kind(&op.op)?;
        let current = tree.get(&path);
        let current_sha = current.map(|e| e.sha256_hex());
        match kind {
            OpKind::Add => {
                if current.is_some() {
                    return Err(api_error_details(
                        StatusCode::CONFLICT,
                        format!("cannot add `{path}`: file already exists"),
                        serde_json::json!({"path": path, "current_sha256": current_sha}),
                    ));
                }
                let content = op
                    .content_base64
                    .as_deref()
                    .map(b64_decode)
                    .transpose()?
                    .ok_or_else(|| {
                        api_error(
                            StatusCode::BAD_REQUEST,
                            format!("add op for `{path}` missing content_base64"),
                        )
                    })?;
                base_hashes.insert(path.clone(), None);
                out.push(ResolvedOp {
                    path,
                    kind,
                    content: Some(content),
                });
            }
            OpKind::Modify => {
                let entry = current.ok_or_else(|| {
                    api_error(
                        StatusCode::CONFLICT,
                        format!("cannot modify `{path}`: file does not exist"),
                    )
                })?;
                if let Some(expected) = &op.base_sha256 {
                    if *expected != entry.sha256_hex() {
                        return Err(api_error_details(
                            StatusCode::CONFLICT,
                            format!("stale base for `{path}`: file changed since you read it"),
                            serde_json::json!({
                                "path": path,
                                "expected_sha256": expected,
                                "current_sha256": entry.sha256_hex(),
                            }),
                        ));
                    }
                }
                let content = op
                    .content_base64
                    .as_deref()
                    .map(b64_decode)
                    .transpose()?
                    .ok_or_else(|| {
                        api_error(
                            StatusCode::BAD_REQUEST,
                            format!("modify op for `{path}` missing content_base64"),
                        )
                    })?;
                base_hashes.insert(path.clone(), Some(entry.sha256_hex()));
                out.push(ResolvedOp {
                    path,
                    kind,
                    content: Some(content),
                });
            }
            OpKind::Delete => {
                let entry = current.ok_or_else(|| {
                    api_error(
                        StatusCode::CONFLICT,
                        format!("cannot delete `{path}`: file does not exist"),
                    )
                })?;
                if let Some(expected) = &op.base_sha256 {
                    if *expected != entry.sha256_hex() {
                        return Err(api_error_details(
                            StatusCode::CONFLICT,
                            format!("stale base for `{path}`: file changed since you read it"),
                            serde_json::json!({
                                "path": path,
                                "expected_sha256": expected,
                                "current_sha256": entry.sha256_hex(),
                            }),
                        ));
                    }
                }
                base_hashes.insert(path.clone(), Some(entry.sha256_hex()));
                out.push(ResolvedOp {
                    path,
                    kind,
                    content: None,
                });
            }
        }
    }
    Ok((out, base_hashes))
}

/// Apply resolved ops to a tree clone.
fn apply_ops(tree: &Tree, ops: &[ResolvedOp]) -> HResult<Tree> {
    let mut t = tree.clone();
    for op in ops {
        match op.kind {
            OpKind::Add | OpKind::Modify => {
                t.insert(&op.path, op.content.clone().unwrap())
                    .map_err(crate::auth::core_error)?;
            }
            OpKind::Delete => {
                t.remove(&op.path);
            }
        }
    }
    Ok(t)
}

/// Convert ResolvedOps back into wire ChangeOps (for storage in ops_json).
fn ops_to_wire(ops: &[ResolvedOp]) -> Vec<ChangeOp> {
    ops.iter()
        .map(|o| ChangeOp {
            op: match o.kind {
                OpKind::Add => "add".into(),
                OpKind::Modify => "modify".into(),
                OpKind::Delete => "delete".into(),
            },
            path: o.path.clone(),
            content_base64: o.content.as_ref().map(|c| b64_encode(c)),
            base_sha256: None,
        })
        .collect()
}

/// Decode wire ops (from ops_json) into ResolvedOps *without* existence
/// checks — used at approve time after base-hash verification.
fn decode_stored_ops(ops: &[ChangeOp]) -> HResult<Vec<ResolvedOp>> {
    let mut out = Vec::with_capacity(ops.len());
    for op in ops {
        let kind = parse_op_kind(&op.op)?;
        let path = validate_rel_path(&op.path).map_err(crate::auth::core_error)?;
        let content = match kind {
            OpKind::Delete => None,
            _ => Some(
                op.content_base64
                    .as_deref()
                    .map(b64_decode)
                    .transpose()?
                    .ok_or_else(|| {
                        api_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            format!("stored op for `{path}` missing content"),
                        )
                    })?,
            ),
        };
        out.push(ResolvedOp {
            path,
            kind,
            content,
        });
    }
    Ok(out)
}

// ---------- commit creation ----------

/// Create and persist a commit transforming `base_tree` into `new_tree`.
/// Returns the new commit id. Caller must hold `state.commit_lock`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn create_commit(
    state: &crate::state::AppState,
    storage: &Storage,
    repo_name: &str,
    branch_name: &str,
    parents: Vec<Uuid>,
    author: &str,
    client: &str,
    message: &str,
    base_tree: &Tree,
    new_tree: &Tree,
) -> HResult<Uuid> {
    let changes = diff_trees(base_tree, new_tree);
    if changes.is_empty() {
        return Err(api_error(
            StatusCode::CONFLICT,
            "change produces no differences",
        ));
    }
    let commit = Commit {
        meta: CommitMeta {
            id: Uuid::new_v4(),
            parents,
            branch: branch_name.to_string(),
            author: author.to_string(),
            client: client.to_string(),
            timestamp: now(),
            message: message.to_string(),
        },
        changes,
    };
    storage
        .save_commit(&commit)
        .map_err(crate::auth::core_error)?;
    state
        .db
        .audit(
            repo_name,
            author,
            "commit.create",
            &format!("{} on {}: {}", commit.meta.id, branch_name, message),
        )
        .map_err(auth::anyhow_error)?;
    Ok(commit.meta.id)
}

// ---------- shared submit pipeline ----------

/// Everything needed to insert a change row.
pub(crate) struct NewChange<'a> {
    branch: &'a str,
    message: &'a str,
    author: &'a str,
    client: &'a str,
    ops: Vec<ChangeOp>,
    merge_source_head: Option<Uuid>,
    merge_source_branch: Option<String>,
    merge_strategy: Option<MergeStrategy>,
}

/// Validate ops against the branch head and insert a pending change, then
/// auto-approve if the repo policy says so. Returns the ChangeInfo.
pub(crate) async fn submit_ops(
    state: &Shared,
    repo: &RepoRow,
    nc: NewChange<'_>,
) -> HResult<ChangeInfo> {
    let storage = storage_for(state, repo)?;
    let (branch_row, head) = resolve_head(state, repo, Some(nc.branch)).await?;
    let head_tree = storage.tree_of(head).map_err(crate::auth::core_error)?;

    // For merge changes there are no file ops; skip tree validation.
    let (base_hashes, wire_ops) = if nc.merge_source_head.is_some() {
        (HashMap::new(), Vec::new())
    } else {
        let (r, bh) = resolve_ops(&head_tree, &nc.ops)?;
        if r.is_empty() {
            return Err(api_error(StatusCode::BAD_REQUEST, "no operations supplied"));
        }
        let new_tree = apply_ops(&head_tree, &r)?;
        if diff_trees(&head_tree, &new_tree).is_empty() {
            return Err(api_error(
                StatusCode::CONFLICT,
                "change produces no differences",
            ));
        }
        let wire = ops_to_wire(&r);
        (bh, wire)
    };
    let _ = branch_row;

    let row = ChangeRow {
        id: Uuid::new_v4(),
        repo: repo.name.clone(),
        branch: nc.branch.to_string(),
        message: nc.message.to_string(),
        author: nc.author.to_string(),
        client: nc.client.to_string(),
        status: "pending".into(),
        commit_id: None,
        created_at: now(),
        decided_at: None,
        decided_by: None,
        reject_reason: None,
        ops_json: serde_json::to_string(&wire_ops)
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
        base_hashes_json: serde_json::to_string(&base_hashes)
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?,
        merge_source_head: nc.merge_source_head,
        merge_source_branch: nc.merge_source_branch,
        merge_strategy: nc.merge_strategy.map(|s| format!("{s:?}").to_lowercase()),
        base_commit: Some(head),
    };
    state.db.insert_change(&row).map_err(auth::anyhow_error)?;
    state
        .db
        .audit(
            &repo.name,
            nc.author,
            "change.submit",
            &format!("change {} on {}", row.id, nc.branch),
        )
        .map_err(auth::anyhow_error)?;

    // Auto-approval policy commits immediately. approve_change_inner takes
    // the commit lock itself; acquiring it here too would deadlock.
    if repo.approval_policy == "auto" {
        approve_change_inner(state, &repo.name, row.id, nc.author).await?;
    }

    let fresh = state
        .db
        .get_change(row.id)
        .map_err(auth::anyhow_error)?
        .ok_or_else(|| api_error(StatusCode::INTERNAL_SERVER_ERROR, "change lost"))?;
    change_info(&fresh)
}

/// Approve a pending change and create its commit. Holds commit_lock.
pub(crate) async fn approve_change_inner(
    state: &Shared,
    repo_name: &str,
    change_id: Uuid,
    approver: &str,
) -> HResult<Uuid> {
    let _guard = state.commit_lock.lock().await;
    let change = state
        .db
        .get_change(change_id)
        .map_err(auth::anyhow_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "change not found"))?;
    if change.status != "pending" {
        return Err(api_error(
            StatusCode::CONFLICT,
            format!("change is already {}", change.status),
        ));
    }
    let repo = auth::get_repo_or_404(state, repo_name).await?;
    let storage = storage_for(state, &repo)?;
    let branch = get_branch_row(state, repo_name, &change.branch).await?;
    let target_head = branch
        .head_commit
        .ok_or_else(|| api_error(StatusCode::CONFLICT, "target branch has no commits"))?;

    let commit_id = if let Some(source_head) = change.merge_source_head {
        approve_merge_change(
            state,
            &repo,
            &storage,
            &change,
            target_head,
            source_head,
            approver,
        )
        .await?
    } else {
        approve_file_change(state, &repo, &storage, &change, target_head, approver).await?
    };

    state
        .db
        .update_branch_head(repo_name, &change.branch, commit_id)
        .map_err(auth::anyhow_error)?;
    state
        .db
        .decide_change(change_id, "approved", Some(commit_id), approver, None)
        .map_err(auth::anyhow_error)?;
    Ok(commit_id)
}

/// Verify stored base hashes still hold against the current head tree.
fn verify_base_hashes(
    head_tree: &Tree,
    base_hashes: &HashMap<String, Option<String>>,
) -> HResult<()> {
    for (path, expected) in base_hashes {
        let current = sha_of(head_tree, path);
        if current != *expected {
            return Err(api_error_details(
                StatusCode::CONFLICT,
                format!("base changed for `{path}` since submission; resubmit the change"),
                serde_json::json!({
                    "path": path,
                    "submitted_sha256": expected,
                    "current_sha256": current,
                }),
            ));
        }
    }
    Ok(())
}

async fn approve_file_change(
    state: &Shared,
    repo: &RepoRow,
    storage: &Storage,
    change: &ChangeRow,
    head: Uuid,
    approver: &str,
) -> HResult<Uuid> {
    let _ = approver;
    let head_tree = storage.tree_of(head).map_err(crate::auth::core_error)?;
    let base_hashes: HashMap<String, Option<String>> =
        serde_json::from_str(&change.base_hashes_json)
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    verify_base_hashes(&head_tree, &base_hashes)?;

    let wire_ops: Vec<ChangeOp> = serde_json::from_str(&change.ops_json)
        .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    let ops = decode_stored_ops(&wire_ops)?;
    let new_tree = apply_ops(&head_tree, &ops)?;
    create_commit(
        state,
        storage,
        &repo.name,
        &change.branch,
        vec![head],
        &change.author,
        &change.client,
        &change.message,
        &head_tree,
        &new_tree,
    )
}

async fn approve_merge_change(
    state: &Shared,
    repo: &RepoRow,
    storage: &Storage,
    change: &ChangeRow,
    target_head: Uuid,
    source_head: Uuid,
    _approver: &str,
) -> HResult<Uuid> {
    // The source branch must not have moved since submission.
    if let Some(src_branch) = &change.merge_source_branch {
        let src = get_branch_row(state, &repo.name, src_branch).await?;
        if src.head_commit != Some(source_head) {
            return Err(api_error_details(
                StatusCode::CONFLICT,
                "source branch advanced since the merge was submitted",
                serde_json::json!({
                    "expected": source_head,
                    "current": src.head_commit,
                }),
            ));
        }
    }
    let strategy = change
        .merge_strategy
        .as_deref()
        .and_then(|s| {
            serde_json::from_value::<MergeStrategy>(serde_json::Value::String(s.to_string())).ok()
        })
        .unwrap_or(MergeStrategy::Merge);
    let (base_id, base_tree, ours, theirs) = merge_inputs(storage, target_head, source_head)?;
    let _ = base_id;
    let merged = merge::merge_trees(&base_tree, &ours, &theirs, strategy).map_err(|conflicts| {
        api_error_details(
            StatusCode::CONFLICT,
            "merge has conflicts",
            serde_json::json!({"conflicts": conflicts}),
        )
    })?;
    create_commit(
        state,
        storage,
        &repo.name,
        &change.branch,
        vec![target_head, source_head],
        &change.author,
        &change.client,
        &change.message,
        &ours,
        &merged,
    )
}

/// Compute (merge_base_id, base_tree, ours_tree, theirs_tree) for a merge.
pub(crate) fn merge_inputs(
    storage: &Storage,
    target_head: Uuid,
    source_head: Uuid,
) -> HResult<(Option<Uuid>, Tree, Tree, Tree)> {
    let base_id = storage
        .merge_base(target_head, source_head)
        .map_err(crate::auth::core_error)?;
    let base_tree = match base_id {
        Some(id) => storage.tree_of(id).map_err(crate::auth::core_error)?,
        None => Tree::new(),
    };
    let ours = storage
        .tree_of(target_head)
        .map_err(crate::auth::core_error)?;
    let theirs = storage
        .tree_of(source_head)
        .map_err(crate::auth::core_error)?;
    Ok((base_id, base_tree, ours, theirs))
}

// ---------- HTTP handlers ----------

/// POST /repos/{name}/changes — submit a change.
pub async fn submit_change(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<SubmitChangeRequest>,
) -> HResult<(StatusCode, Json<ChangeInfo>)> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::SUBMIT).await?;

    // Collect inline ops plus ops derived from editing sessions.
    let mut ops = req.ops.clone();
    for sid in &req.session_ids {
        let s = state
            .db
            .get_session(*sid)
            .map_err(auth::anyhow_error)?
            .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "session not found"))?;
        if s.repo != name {
            return Err(api_error(StatusCode::NOT_FOUND, "session not found"));
        }
        if s.expires_at < now() {
            return Err(api_error(StatusCode::GONE, "session expired"));
        }
        if s.created_by != user.username && !user.user.is_admin {
            return Err(api_error(StatusCode::FORBIDDEN, "not your session"));
        }
        let content = s.staged_content.clone().ok_or_else(|| {
            api_error(
                StatusCode::BAD_REQUEST,
                format!("session {sid} has no staged content"),
            )
        })?;
        // Verify the file hasn't moved since the session opened.
        let (_, head) = resolve_head(&state, &repo, Some(&req.branch)).await?;
        let storage = storage_for(&state, &repo)?;
        let head_tree = storage.tree_of(head).map_err(crate::auth::core_error)?;
        let current_sha = sha_of(&head_tree, &s.path);
        if current_sha != s.base_sha256 {
            return Err(api_error_details(
                StatusCode::CONFLICT,
                format!("file `{}` changed since session opened", s.path),
                serde_json::json!({
                    "path": s.path,
                    "session_base_sha256": s.base_sha256,
                    "current_sha256": current_sha,
                }),
            ));
        }
        ops.push(ChangeOp {
            op: if s.base_sha256.is_none() {
                "add"
            } else {
                "modify"
            }
            .into(),
            path: s.path.clone(),
            content_base64: Some(b64_encode(&content)),
            base_sha256: s.base_sha256.clone(),
        });
        state.db.delete_session(*sid).map_err(auth::anyhow_error)?;
    }

    let info = submit_ops(
        &state,
        &repo,
        NewChange {
            branch: &req.branch,
            message: &req.message,
            author: &user.username,
            client: &user.client,
            ops,
            merge_source_head: None,
            merge_source_branch: None,
            merge_strategy: None,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(info)))
}

pub async fn list_changes(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> HResult<Json<Page<ChangeInfo>>> {
    let _repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    let status = q.get("status").map(|s| s.as_str());
    let rows = state
        .db
        .list_changes(&name, status)
        .map_err(auth::anyhow_error)?;
    let mut items = Vec::new();
    for r in rows {
        items.push(change_info(&r)?);
    }
    Ok(Json(Page { items }))
}

pub async fn get_change(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, Uuid)>,
) -> HResult<Json<ChangeInfo>> {
    let _repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    let row = get_change_row(&state, &name, id).await?;
    Ok(Json(change_info(&row)?))
}

/// GET /repos/{name}/changes/{id}/diff — prospective diff of the change.
pub async fn change_diff(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, Uuid)>,
) -> HResult<Json<Vec<FileChange>>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    let row = get_change_row(&state, &name, id).await?;
    let storage = storage_for(&state, &repo)?;
    let base_commit = row
        .base_commit
        .ok_or_else(|| api_error(StatusCode::CONFLICT, "change has no recorded base"))?;
    let base_tree = storage
        .tree_of(base_commit)
        .map_err(crate::auth::core_error)?;

    let changes = if let Some(source_head) = row.merge_source_head {
        // Recompute the prospective merge.
        let branch = get_branch_row(&state, &name, &row.branch).await?;
        let target_head = branch.head_commit.unwrap_or(base_commit);
        let (_, base_t, ours, theirs) = merge_inputs(&storage, target_head, source_head)?;
        let strategy = row
            .merge_strategy
            .as_deref()
            .and_then(|s| {
                serde_json::from_value::<MergeStrategy>(serde_json::Value::String(s.to_string()))
                    .ok()
            })
            .unwrap_or(MergeStrategy::Merge);
        match merge::merge_trees(&base_t, &ours, &theirs, strategy) {
            Ok(merged) => diff_trees(&ours, &merged),
            Err(_) => diff_trees(&ours, &theirs), // show raw divergence on conflict
        }
    } else {
        let wire_ops: Vec<ChangeOp> = serde_json::from_str(&row.ops_json)
            .map_err(|e| api_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        let ops = decode_stored_ops(&wire_ops)?;
        let new_tree = apply_ops(&base_tree, &ops)?;
        diff_trees(&base_tree, &new_tree)
    };
    Ok(Json(changes))
}

pub async fn approve_change(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, Uuid)>,
) -> HResult<Json<serde_json::Value>> {
    let _repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::APPROVE).await?;
    get_change_row(&state, &name, id).await?;
    let commit_id = approve_change_inner(&state, &name, id, &user.username).await?;
    Ok(Json(
        serde_json::json!({"approved": id.to_string(), "commit_id": commit_id}),
    ))
}

#[derive(Deserialize)]
pub struct RejectBody {
    #[serde(default)]
    pub reason: String,
}

pub async fn reject_change(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, Uuid)>,
    Json(req): Json<RejectBody>,
) -> HResult<Json<serde_json::Value>> {
    let _repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::APPROVE).await?;
    let row = get_change_row(&state, &name, id).await?;
    if row.status != "pending" {
        return Err(api_error(
            StatusCode::CONFLICT,
            format!("change is already {}", row.status),
        ));
    }
    state
        .db
        .decide_change(id, "rejected", None, &user.username, Some(&req.reason))
        .map_err(auth::anyhow_error)?;
    state
        .db
        .audit(
            &name,
            &user.username,
            "change.reject",
            &format!("change {id}: {}", req.reason),
        )
        .map_err(auth::anyhow_error)?;
    Ok(Json(serde_json::json!({"rejected": id.to_string()})))
}

// ---------- commits ----------

#[derive(Deserialize)]
pub struct CommitQuery {
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
}

pub async fn list_commits(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Query(q): Query<CommitQuery>,
) -> HResult<Json<Page<CommitInfo>>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    let (_, head) = resolve_head(&state, &repo, q.branch.as_deref()).await?;
    let storage = storage_for(&state, &repo)?;
    let metas = storage
        .history_from(head)
        .map_err(crate::auth::core_error)?;
    let limit = q.limit.unwrap_or(50).min(500);
    let mut items = Vec::new();
    for m in metas.into_iter().take(limit) {
        if let Ok(c) = storage.load_commit(m.id) {
            items.push(commit_info(&c));
        }
    }
    Ok(Json(Page { items }))
}

pub async fn get_commit(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, Uuid)>,
) -> HResult<Json<CommitDetail>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    let storage = storage_for(&state, &repo)?;
    let commit = storage.load_commit(id).map_err(crate::auth::core_error)?;
    Ok(Json(CommitDetail {
        info: commit_info(&commit),
        changes: commit.changes,
    }))
}

/// DELETE /repos/{name}/commits/{id}/diff?confirm=true
pub async fn delete_commit_diff(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, Uuid)>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> HResult<Json<serde_json::Value>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::DELETE_DIFFS).await?;
    if q.get("confirm").map(|s| s.as_str()) != Some("true") {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "diff deletion is irreversible; pass ?confirm=true to proceed",
        ));
    }
    let storage = storage_for(&state, &repo)?;
    if !storage.commit_exists(id) {
        return Err(api_error(StatusCode::NOT_FOUND, "commit not found"));
    }
    // Refuse if the commit is part of any live branch ancestry.
    let branches = state.db.list_branches(&name).map_err(auth::anyhow_error)?;
    for b in &branches {
        if let Some(h) = b.head_commit {
            if storage
                .is_ancestor(id, h)
                .map_err(crate::auth::core_error)?
            {
                return Err(api_error(
                    StatusCode::CONFLICT,
                    format!(
                        "commit {id} is required by branch `{}` history and cannot be deleted",
                        b.name
                    ),
                ));
            }
        }
    }
    // Refuse if pending merge changes reference it.
    let pending = state
        .db
        .pending_merges_from(id)
        .map_err(auth::anyhow_error)?;
    if !pending.is_empty() {
        return Err(api_error(
            StatusCode::CONFLICT,
            format!(
                "commit {id} is the merge source of {} pending change(s)",
                pending.len()
            ),
        ));
    }
    // Refuse if pending changes were submitted against it as base.
    for c in state
        .db
        .list_changes(&name, Some("pending"))
        .map_err(auth::anyhow_error)?
    {
        if c.base_commit == Some(id) {
            return Err(api_error(
                StatusCode::CONFLICT,
                format!("commit {id} is the base of pending change {}", c.id),
            ));
        }
    }
    storage.delete_commit(id).map_err(crate::auth::core_error)?;
    state
        .db
        .audit(
            &name,
            &user.username,
            "diff.delete",
            &format!("permanently deleted diff for commit {id}"),
        )
        .map_err(auth::anyhow_error)?;
    Ok(Json(serde_json::json!({"deleted": id.to_string()})))
}

#[derive(Deserialize)]
pub struct RevertRequest {
    pub branch: String,
    #[serde(default)]
    pub message: Option<String>,
}

/// POST /repos/{name}/commits/{id}/revert — create a change reversing a commit.
pub async fn revert_commit(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, Uuid)>,
    Json(req): Json<RevertRequest>,
) -> HResult<(StatusCode, Json<ChangeInfo>)> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::SUBMIT).await?;
    let storage = storage_for(&state, &repo)?;
    let commit = storage.load_commit(id).map_err(crate::auth::core_error)?;
    let (_, head) = resolve_head(&state, &repo, Some(&req.branch)).await?;
    let head_tree = storage.tree_of(head).map_err(crate::auth::core_error)?;

    // Verify the commit's post-state still holds for every touched path;
    // anything that moved on is a conflict.
    let mut conflicts = Vec::new();
    let mut ops: Vec<ChangeOp> = Vec::new();
    for fc in &commit.changes {
        // Paths this change touched (new path + old path for renames).
        let mut check_paths = vec![fc.path.clone()];
        if let Some(op) = &fc.old_path {
            check_paths.push(op.clone());
        }
        for p in &check_paths {
            let cur = head_tree.get(p);
            // The post-image must still be present (or absent for deletes).
            let post_ok = match fc.op {
                Op::Delete => {
                    cur.is_none()
                        || sha_of(&head_tree, p)
                            == fc.old.as_ref().map(|b| monorepo_core::hash::hex_sha256(b))
                }
                _ => {
                    // current content must equal the change's `new` image
                    // for the destination path.
                    if *p == fc.path {
                        match (&fc.new, cur) {
                            (Some(n), Some(e)) => e.content == *n,
                            (None, None) => true,
                            _ => false,
                        }
                    } else {
                        // old_path of a rename: must currently be absent
                        cur.is_none()
                    }
                }
            };
            // Also allow "already reverted" state: current == pre-image.
            let pre_ok = match (&fc.old, cur) {
                (Some(o), Some(e)) => e.content == *o,
                (None, None) => true,
                _ => false,
            };
            if !post_ok && !pre_ok {
                conflicts.push(p.clone());
            }
        }
        if conflicts.iter().any(|c| check_paths.contains(c)) {
            continue;
        }
        // Skip files already in pre-state (already reverted).
        let already = match (&fc.old, head_tree.get(&fc.path)) {
            (Some(o), Some(e)) => e.content == *o,
            (None, None) => fc.new.is_none(),
            _ => false,
        };
        if already {
            continue;
        }
        for rc in reverse_changes(std::slice::from_ref(fc)) {
            match rc.op {
                Op::Delete => {
                    let sha = sha_of(&head_tree, &rc.path);
                    ops.push(ChangeOp {
                        op: "delete".into(),
                        path: rc.path,
                        content_base64: None,
                        base_sha256: sha,
                    });
                }
                Op::Add | Op::Modify => {
                    let sha = sha_of(&head_tree, &rc.path);
                    ops.push(ChangeOp {
                        op: if rc.op == Op::Add { "add" } else { "modify" }.into(),
                        path: rc.path.clone(),
                        content_base64: rc.new.as_ref().map(|c| b64_encode(c)),
                        base_sha256: sha,
                    });
                }
                Op::Rename => {
                    // reversed rename b->a becomes delete b + add a
                    if let Some(dst) = &rc.old_path {
                        let sha = sha_of(&head_tree, dst);
                        ops.push(ChangeOp {
                            op: "delete".into(),
                            path: dst.clone(),
                            content_base64: None,
                            base_sha256: sha,
                        });
                    }
                    ops.push(ChangeOp {
                        op: "add".into(),
                        path: rc.path,
                        content_base64: rc.new.as_ref().map(|c| b64_encode(c)),
                        base_sha256: None,
                    });
                }
            }
        }
    }
    if !conflicts.is_empty() {
        conflicts.sort();
        conflicts.dedup();
        return Err(api_error_details(
            StatusCode::CONFLICT,
            format!("cannot revert {id}: later changes touched these files"),
            serde_json::json!({"conflicted_paths": conflicts, "commit_id": id}),
        ));
    }
    if ops.is_empty() {
        return Err(api_error(
            StatusCode::CONFLICT,
            "commit is already fully reverted",
        ));
    }
    let message = req.message.unwrap_or_else(|| format!("Revert {}", id));
    let info = submit_ops(
        &state,
        &repo,
        NewChange {
            branch: &req.branch,
            message: &message,
            author: &user.username,
            client: &user.client,
            ops,
            merge_source_head: None,
            merge_source_branch: None,
            merge_strategy: None,
        },
    )
    .await?;
    Ok((StatusCode::CREATED, Json(info)))
}

// ---------- direct merge ----------

#[derive(Deserialize)]
pub struct MergeBody {
    pub source_branch: String,
    pub target_branch: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub strategy: Option<MergeStrategy>,
    #[serde(default)]
    pub as_change: bool,
}

/// POST /repos/{name}/merge — merge source_branch into target_branch.
pub async fn merge_branches(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<MergeBody>,
) -> HResult<Json<serde_json::Value>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    let perm = if req.as_change {
        perms::SUBMIT
    } else {
        perms::MERGE_PR
    };
    require_perm(&state, &name, &user.user, perm).await?;

    let src_branch = get_branch_row(&state, &name, &req.source_branch).await?;
    let source_head = src_branch
        .head_commit
        .ok_or_else(|| api_error(StatusCode::CONFLICT, "source branch has no commits"))?;
    get_branch_row(&state, &name, &req.target_branch).await?;

    if req.as_change {
        let message = req
            .message
            .unwrap_or_else(|| format!("Merge {} into {}", req.source_branch, req.target_branch));
        let info = submit_ops(
            &state,
            &repo,
            NewChange {
                branch: &req.target_branch,
                message: &message,
                author: &user.username,
                client: &user.client,
                ops: vec![],
                merge_source_head: Some(source_head),
                merge_source_branch: Some(req.source_branch.clone()),
                merge_strategy: req.strategy,
            },
        )
        .await?;
        return Ok(Json(serde_json::json!({"change": info})));
    }

    // Direct merge: perform now, commit directly.
    let _guard = state.commit_lock.lock().await;
    let storage = storage_for(&state, &repo)?;
    let target_branch = get_branch_row(&state, &name, &req.target_branch).await?;
    let target_head = target_branch
        .head_commit
        .ok_or_else(|| api_error(StatusCode::CONFLICT, "target branch has no commits"))?;
    if target_head == source_head {
        return Err(api_error(
            StatusCode::CONFLICT,
            "branches are already at the same commit",
        ));
    }
    let (_, base_tree, ours, theirs) = merge_inputs(&storage, target_head, source_head)?;
    let strategy = req.strategy.unwrap_or(MergeStrategy::Merge);
    let merged = merge::merge_trees(&base_tree, &ours, &theirs, strategy).map_err(|conflicts| {
        api_error_details(
            StatusCode::CONFLICT,
            "merge has conflicts",
            serde_json::json!({"conflicts": conflicts}),
        )
    })?;
    let message = req
        .message
        .unwrap_or_else(|| format!("Merge {} into {}", req.source_branch, req.target_branch));
    let commit_id = create_commit(
        &state,
        &storage,
        &name,
        &req.target_branch,
        vec![target_head, source_head],
        &user.username,
        &user.client,
        &message,
        &ours,
        &merged,
    )?;
    state
        .db
        .update_branch_head(&name, &req.target_branch, commit_id)
        .map_err(auth::anyhow_error)?;
    state
        .db
        .audit(
            &name,
            &user.username,
            "merge.commit",
            &format!(
                "{} into {}: {}",
                req.source_branch, req.target_branch, commit_id
            ),
        )
        .map_err(auth::anyhow_error)?;
    Ok(Json(serde_json::json!({"commit_id": commit_id})))
}
