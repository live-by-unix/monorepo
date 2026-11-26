//! Pull requests, reviews, PR comments and issues.

use super::{HResult, Shared};
use crate::auth::{self, api_error, api_error_details, require_perm, AuthUser};
use crate::db::{now, IssueRow, PrRow};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::Json;
use monorepo_core::api::*;
use monorepo_core::merge::MergeStrategy;
use serde::Deserialize;

fn pr_api(r: &PrRow) -> PullRequest {
    PullRequest {
        id: r.id,
        repo: r.repo.clone(),
        title: r.title.clone(),
        body: r.body.clone(),
        head_branch: r.head_branch.clone(),
        base_branch: r.base_branch.clone(),
        author: r.author.clone(),
        state: match r.state.as_str() {
            "merged" => PrState::Merged,
            "closed" => PrState::Closed,
            _ => PrState::Open,
        },
        created_at: r.created_at,
        updated_at: r.updated_at,
        merge_commit: r.merge_commit,
    }
}

fn issue_api(r: &IssueRow) -> Issue {
    Issue {
        id: r.id,
        repo: r.repo.clone(),
        title: r.title.clone(),
        body: r.body.clone(),
        labels: serde_json::from_str(&r.labels_json).unwrap_or_default(),
        assignees: serde_json::from_str(&r.assignees_json).unwrap_or_default(),
        state: match r.state.as_str() {
            "closed" => IssueState::Closed,
            _ => IssueState::Open,
        },
        author: r.author.clone(),
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

fn comment_api(r: &crate::db::CommentRow) -> Comment {
    Comment {
        id: r.id,
        author: r.author.clone(),
        body: r.body.clone(),
        created_at: r.created_at,
    }
}

fn review_api(r: &crate::db::ReviewRow) -> Review {
    Review {
        id: r.id,
        pr_id: r.pr_id,
        reviewer: r.reviewer.clone(),
        state: match r.state.as_str() {
            "approved" => ReviewState::Approved,
            "changes_requested" => ReviewState::ChangesRequested,
            _ => ReviewState::Commented,
        },
        body: r.body.clone(),
        created_at: r.created_at,
    }
}

async fn pr_or_404(state: &crate::state::AppState, repo: &str, id: i64) -> HResult<PrRow> {
    let pr = state
        .db
        .get_pr(id)
        .map_err(auth::anyhow_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "pull request not found"))?;
    if pr.repo != repo {
        return Err(api_error(StatusCode::NOT_FOUND, "pull request not found"));
    }
    Ok(pr)
}

async fn issue_or_404(state: &crate::state::AppState, repo: &str, id: i64) -> HResult<IssueRow> {
    let i = state
        .db
        .get_issue(id)
        .map_err(auth::anyhow_error)?
        .ok_or_else(|| api_error(StatusCode::NOT_FOUND, "issue not found"))?;
    if i.repo != repo {
        return Err(api_error(StatusCode::NOT_FOUND, "issue not found"));
    }
    Ok(i)
}

// ---------- pull requests ----------

pub async fn list_prs(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> HResult<Json<Page<PullRequest>>> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    let state_filter = q.get("state").map(|s| s.as_str());
    let rows = state
        .db
        .list_prs(&name, state_filter)
        .map_err(auth::anyhow_error)?;
    Ok(Json(Page {
        items: rows.iter().map(pr_api).collect(),
    }))
}

pub async fn create_pr(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<CreatePrRequest>,
) -> HResult<(StatusCode, Json<PullRequest>)> {
    let _repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::CREATE_PR).await?;
    if req.head_branch == req.base_branch {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "head and base branches must differ",
        ));
    }
    super::get_branch_row(&state, &name, &req.head_branch).await?;
    super::get_branch_row(&state, &name, &req.base_branch).await?;
    let row = PrRow {
        id: 0,
        repo: name.clone(),
        title: req.title,
        body: req.body,
        head_branch: req.head_branch,
        base_branch: req.base_branch,
        author: user.username.clone(),
        state: "open".into(),
        created_at: now(),
        updated_at: now(),
        merge_commit: None,
    };
    let id = state.db.create_pr(&row).map_err(auth::anyhow_error)?;
    state
        .db
        .audit(&name, &user.username, "pr.create", &format!("PR #{id}"))
        .map_err(auth::anyhow_error)?;
    let fresh = pr_or_404(&state, &name, id).await?;
    Ok((StatusCode::CREATED, Json(pr_api(&fresh))))
}

pub async fn get_pr(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
) -> HResult<Json<PullRequest>> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    Ok(Json(pr_api(&pr_or_404(&state, &name, id).await?)))
}

pub async fn update_pr(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
    Json(req): Json<UpdatePrRequest>,
) -> HResult<Json<PullRequest>> {
    auth::get_repo_or_404(&state, &name).await?;
    let pr = pr_or_404(&state, &name, id).await?;
    // Author or users with merge/approve perms may edit; state changes to
    // merged are not allowed through this endpoint.
    let is_author = pr.author == user.username;
    if !is_author {
        require_perm(&state, &name, &user.user, perms::MERGE_PR).await?;
    }
    if req.state == Some(PrState::Merged) {
        return Err(api_error(
            StatusCode::BAD_REQUEST,
            "use the merge endpoint to mark a PR merged",
        ));
    }
    let state_str = req.state.map(|s| match s {
        PrState::Open => "open",
        PrState::Closed => "closed",
        PrState::Merged => "merged",
    });
    state
        .db
        .update_pr(
            id,
            req.title.as_deref(),
            req.body.as_deref(),
            state_str,
            None,
        )
        .map_err(auth::anyhow_error)?;
    Ok(Json(pr_api(&pr_or_404(&state, &name, id).await?)))
}

pub async fn list_reviews(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
) -> HResult<Json<Vec<Review>>> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    pr_or_404(&state, &name, id).await?;
    let rows = state.db.list_reviews(id).map_err(auth::anyhow_error)?;
    Ok(Json(rows.iter().map(review_api).collect()))
}

pub async fn create_review(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
    Json(req): Json<CreateReviewRequest>,
) -> HResult<(StatusCode, Json<Review>)> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    let pr = pr_or_404(&state, &name, id).await?;
    if pr.state != "open" {
        return Err(api_error(StatusCode::CONFLICT, "PR is not open"));
    }
    if pr.author == user.username {
        return Err(api_error(
            StatusCode::FORBIDDEN,
            "cannot review your own pull request",
        ));
    }
    let state_str = match req.state {
        ReviewState::Approved => "approved",
        ReviewState::ChangesRequested => "changes_requested",
        ReviewState::Commented => "commented",
    };
    let rid = state
        .db
        .create_review(id, &user.username, state_str, &req.body)
        .map_err(auth::anyhow_error)?;
    state
        .db
        .audit(
            &name,
            &user.username,
            "pr.review",
            &format!("PR #{id} {}", state_str),
        )
        .map_err(auth::anyhow_error)?;
    let rows = state.db.list_reviews(id).map_err(auth::anyhow_error)?;
    let row = rows.iter().find(|r| r.id == rid).unwrap();
    Ok((StatusCode::CREATED, Json(review_api(row))))
}

pub async fn list_pr_comments(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
) -> HResult<Json<Vec<Comment>>> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    pr_or_404(&state, &name, id).await?;
    let rows = state
        .db
        .list_comments(Some(id), None)
        .map_err(auth::anyhow_error)?;
    Ok(Json(rows.iter().map(comment_api).collect()))
}

pub async fn create_pr_comment(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
    Json(req): Json<CreateCommentRequest>,
) -> HResult<(StatusCode, Json<Comment>)> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::READ).await?;
    pr_or_404(&state, &name, id).await?;
    let cid = state
        .db
        .create_comment(Some(id), None, &user.username, &req.body)
        .map_err(auth::anyhow_error)?;
    let rows = state
        .db
        .list_comments(Some(id), None)
        .map_err(auth::anyhow_error)?;
    let row = rows.iter().find(|r| r.id == cid).unwrap();
    Ok((StatusCode::CREATED, Json(comment_api(row))))
}

#[derive(Deserialize)]
pub struct MergePrBody {
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub strategy: Option<MergeStrategy>,
}

/// POST /prs/{id}/merge — perform a three-way merge and commit it.
pub async fn merge_pr(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
    Json(req): Json<MergePrBody>,
) -> HResult<Json<MergeResult>> {
    let repo = auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::MERGE_PR).await?;
    let pr = pr_or_404(&state, &name, id).await?;
    if pr.state != "open" {
        return Err(api_error(StatusCode::CONFLICT, "PR is not open"));
    }

    let _guard = state.commit_lock.lock().await;
    let storage = super::storage_for(&state, &repo)?;
    let base_branch = super::get_branch_row(&state, &name, &pr.base_branch).await?;
    let head_branch = super::get_branch_row(&state, &name, &pr.head_branch).await?;
    let target_head = base_branch
        .head_commit
        .ok_or_else(|| api_error(StatusCode::CONFLICT, "base branch has no commits"))?;
    let source_head = head_branch
        .head_commit
        .ok_or_else(|| api_error(StatusCode::CONFLICT, "head branch has no commits"))?;
    if target_head == source_head {
        state
            .db
            .update_pr(id, None, None, Some("merged"), None)
            .map_err(auth::anyhow_error)?;
        return Ok(Json(MergeResult {
            commit_id: target_head,
            pr_id: id,
        }));
    }

    let (_, base_tree, ours, theirs) =
        super::changes::merge_inputs(&storage, target_head, source_head)?;
    let strategy = req.strategy.unwrap_or(MergeStrategy::Merge);
    let merged = monorepo_core::merge::merge_trees(&base_tree, &ours, &theirs, strategy).map_err(
        |conflicts| {
            api_error_details(
                StatusCode::CONFLICT,
                "merge has conflicts",
                serde_json::json!({"conflicts": conflicts}),
            )
        },
    )?;
    let message = req
        .message
        .unwrap_or_else(|| format!("Merge pull request #{}: {}", id, pr.title));
    let commit_id = super::changes::create_commit(
        &state,
        &storage,
        &name,
        &pr.base_branch,
        vec![target_head, source_head],
        &user.username,
        &user.client,
        &message,
        &ours,
        &merged,
    )?;
    state
        .db
        .update_branch_head(&name, &pr.base_branch, commit_id)
        .map_err(auth::anyhow_error)?;
    state
        .db
        .update_pr(id, None, None, Some("merged"), Some(commit_id))
        .map_err(auth::anyhow_error)?;
    state
        .db
        .audit(
            &name,
            &user.username,
            "pr.merge",
            &format!("PR #{id} -> {commit_id}"),
        )
        .map_err(auth::anyhow_error)?;
    Ok(Json(MergeResult {
        commit_id,
        pr_id: id,
    }))
}

pub async fn close_pr(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
) -> HResult<Json<PullRequest>> {
    set_pr_state(&state, &user, &name, id, "closed", true).await
}

pub async fn reopen_pr(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
) -> HResult<Json<PullRequest>> {
    set_pr_state(&state, &user, &name, id, "open", true).await
}

async fn set_pr_state(
    state: &Shared,
    user: &AuthUser,
    name: &str,
    id: i64,
    new_state: &str,
    check_author_or_perm: bool,
) -> HResult<Json<PullRequest>> {
    auth::get_repo_or_404(state, name).await?;
    let pr = pr_or_404(state, name, id).await?;
    if check_author_or_perm && pr.author != user.username {
        require_perm(state, name, &user.user, perms::MERGE_PR).await?;
    }
    if pr.state == new_state {
        return Ok(Json(pr_api(&pr)));
    }
    if pr.state == "merged" {
        return Err(api_error(StatusCode::CONFLICT, "cannot reopen a merged PR"));
    }
    state
        .db
        .update_pr(id, None, None, Some(new_state), None)
        .map_err(auth::anyhow_error)?;
    Ok(Json(pr_api(&pr_or_404(state, name, id).await?)))
}

// ---------- issues ----------

pub async fn list_issues(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Query(q): Query<std::collections::HashMap<String, String>>,
) -> HResult<Json<Page<Issue>>> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ISSUES).await?;
    let state_filter = q.get("state").map(|s| s.as_str());
    let rows = state
        .db
        .list_issues(&name, state_filter)
        .map_err(auth::anyhow_error)?;
    Ok(Json(Page {
        items: rows.iter().map(issue_api).collect(),
    }))
}

pub async fn create_issue(
    State(state): State<Shared>,
    user: AuthUser,
    Path(name): Path<String>,
    Json(req): Json<CreateIssueRequest>,
) -> HResult<(StatusCode, Json<Issue>)> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ISSUES).await?;
    let row = IssueRow {
        id: 0,
        repo: name.clone(),
        title: req.title,
        body: req.body,
        labels_json: serde_json::to_string(&req.labels).unwrap_or_else(|_| "[]".into()),
        assignees_json: serde_json::to_string(&req.assignees).unwrap_or_else(|_| "[]".into()),
        state: "open".into(),
        author: user.username.clone(),
        created_at: now(),
        updated_at: now(),
    };
    let id = state.db.create_issue(&row).map_err(auth::anyhow_error)?;
    let fresh = issue_or_404(&state, &name, id).await?;
    Ok((StatusCode::CREATED, Json(issue_api(&fresh))))
}

pub async fn get_issue(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
) -> HResult<Json<Issue>> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ISSUES).await?;
    Ok(Json(issue_api(&issue_or_404(&state, &name, id).await?)))
}

pub async fn update_issue(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
    Json(req): Json<UpdateIssueRequest>,
) -> HResult<Json<Issue>> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ISSUES).await?;
    let state_str = req.state.map(|s| match s {
        IssueState::Open => "open",
        IssueState::Closed => "closed",
    });
    let labels = req
        .labels
        .as_ref()
        .map(|l| serde_json::to_string(l).unwrap());
    let assignees = req
        .assignees
        .as_ref()
        .map(|a| serde_json::to_string(a).unwrap());
    state
        .db
        .update_issue(
            id,
            req.title.as_deref(),
            req.body.as_deref(),
            labels.as_deref(),
            assignees.as_deref(),
            state_str,
        )
        .map_err(auth::anyhow_error)?;
    Ok(Json(issue_api(&issue_or_404(&state, &name, id).await?)))
}

pub async fn list_issue_comments(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
) -> HResult<Json<Vec<Comment>>> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ISSUES).await?;
    issue_or_404(&state, &name, id).await?;
    let rows = state
        .db
        .list_comments(None, Some(id))
        .map_err(auth::anyhow_error)?;
    Ok(Json(rows.iter().map(comment_api).collect()))
}

pub async fn create_issue_comment(
    State(state): State<Shared>,
    user: AuthUser,
    Path((name, id)): Path<(String, i64)>,
    Json(req): Json<CreateCommentRequest>,
) -> HResult<(StatusCode, Json<Comment>)> {
    auth::get_repo_or_404(&state, &name).await?;
    require_perm(&state, &name, &user.user, perms::ISSUES).await?;
    issue_or_404(&state, &name, id).await?;
    let cid = state
        .db
        .create_comment(None, Some(id), &user.username, &req.body)
        .map_err(auth::anyhow_error)?;
    let rows = state
        .db
        .list_comments(None, Some(id))
        .map_err(auth::anyhow_error)?;
    let row = rows.iter().find(|r| r.id == cid).unwrap();
    Ok((StatusCode::CREATED, Json(comment_api(row))))
}
