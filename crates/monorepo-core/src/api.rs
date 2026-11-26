//! Wire types for the Monorepo client protocol (REST/JSON over HTTP).
//!
//! All types in this module are the public protocol contract. Third-party
//! clients should treat field names and semantics as stable within a major
//! version. Binary file contents are carried as base64 strings.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

// ---------- common ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ErrorBody {
    pub error: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page<T> {
    pub items: Vec<T>,
}

// ---------- auth / server ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginRequest {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LoginResponse {
    pub token: String,
    pub user: UserInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserInfo {
    pub username: String,
    pub kind: String, // "user" | "agent"
    pub is_admin: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub protocol: u32,
}

// ---------- repos ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[derive(Default)]
pub enum Visibility {
    #[default]
    Private,
    Public,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApprovalPolicy {
    /// Changes are committed immediately on submission.
    Auto,
    /// Changes wait for an authorized approver.
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RepoInfo {
    pub name: String,
    pub description: String,
    pub visibility: Visibility,
    pub approval_policy: ApprovalPolicy,
    pub default_branch: String,
    pub created_at: i64,
    pub created_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateRepoRequest {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub visibility: Visibility,
    #[serde(default = "default_approval")]
    pub approval_policy: ApprovalPolicy,
}

fn default_approval() -> ApprovalPolicy {
    ApprovalPolicy::Manual
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateRepoRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub visibility: Option<Visibility>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_policy: Option<ApprovalPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_branch: Option<String>,
}

// ---------- branches ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BranchInfo {
    pub name: String,
    pub head_commit: Option<Uuid>,
    pub is_default: bool,
    pub protected: bool,
    pub created_at: i64,
    pub created_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateBranchRequest {
    pub name: String,
    /// Source branch to fork from (defaults to repo default branch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_branch: Option<String>,
    /// Explicit starting commit (overrides from_branch).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_commit: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareRequest {
    pub a: String,
    pub b: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompareResult {
    pub merge_base: Option<Uuid>,
    pub ahead: usize,
    pub behind: usize,
    pub files_changed: usize,
    pub diff: Vec<crate::diff::FileChange>,
}

// ---------- files ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirListing {
    pub path: String,
    pub branch: String,
    pub commit: Uuid,
    pub entries: Vec<DirEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileContent {
    pub path: String,
    pub branch: String,
    pub commit: Uuid,
    pub sha256: String,
    pub size: u64,
    /// Base64-encoded file contents.
    pub content_base64: String,
}

// ---------- sessions ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenSessionRequest {
    pub branch: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: Uuid,
    pub repo: String,
    pub branch: String,
    pub path: String,
    /// SHA-256 of the file content the session was opened against.
    pub base_sha256: Option<String>,
    /// SHA-256 of the currently staged session content (after PUTs).
    pub staged_sha256: Option<String>,
    pub has_staged_content: bool,
    pub expires_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateSessionRequest {
    /// Base64-encoded new content.
    pub content_base64: String,
}

// ---------- changes (submissions) ----------

/// A single file operation inside a change submission.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeOp {
    /// "add" | "modify" | "delete"
    pub op: String,
    pub path: String,
    /// Base64 content for add/modify.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_base64: Option<String>,
    /// Expected current SHA-256 (hex) of the file, for optimistic
    /// concurrency. `None` means "expect file absent" for adds, or "don't
    /// care" is NOT supported — callers should always supply it when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha256: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SubmitChangeRequest {
    pub branch: String,
    pub message: String,
    #[serde(default)]
    pub ops: Vec<ChangeOp>,
    /// Alternative to `ops`: submit the staged contents of these sessions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub session_ids: Vec<Uuid>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeStatus {
    Pending,
    Approved,
    Rejected,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangeInfo {
    pub id: Uuid,
    pub repo: String,
    pub branch: String,
    pub message: String,
    pub author: String,
    pub status: ChangeStatus,
    pub commit_id: Option<Uuid>,
    pub created_at: i64,
    pub decided_at: Option<i64>,
    pub decided_by: Option<String>,
    pub reject_reason: Option<String>,
    pub ops: Vec<ChangeOp>,
    /// For merge changes: the source head commit being merged in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_source_head: Option<Uuid>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_source_branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_strategy: Option<crate::merge::MergeStrategy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RejectRequest {
    #[serde(default)]
    pub reason: String,
}

// ---------- commits ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitInfo {
    pub id: Uuid,
    pub parents: Vec<Uuid>,
    pub branch: String,
    pub author: String,
    pub client: String,
    pub timestamp: i64,
    pub message: String,
    pub files_changed: usize,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitDetail {
    #[serde(flatten)]
    pub info: CommitInfo,
    pub changes: Vec<crate::diff::FileChange>,
}

// ---------- pull requests ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PrState {
    Open,
    Closed,
    Merged,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PullRequest {
    pub id: i64,
    pub repo: String,
    pub title: String,
    pub body: String,
    pub head_branch: String,
    pub base_branch: String,
    pub author: String,
    pub state: PrState,
    pub created_at: i64,
    pub updated_at: i64,
    pub merge_commit: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreatePrRequest {
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub head_branch: String,
    pub base_branch: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdatePrRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<PrState>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Approved,
    ChangesRequested,
    Commented,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Review {
    pub id: i64,
    pub pr_id: i64,
    pub reviewer: String,
    pub state: ReviewState,
    pub body: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateReviewRequest {
    pub state: ReviewState,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Comment {
    pub id: i64,
    pub author: String,
    pub body: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateCommentRequest {
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergePrRequest {
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub strategy: Option<crate::merge::MergeStrategy>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeResult {
    pub commit_id: Uuid,
    pub pr_id: i64,
}

// ---------- issues ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IssueState {
    Open,
    Closed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Issue {
    pub id: i64,
    pub repo: String,
    pub title: String,
    pub body: String,
    pub labels: Vec<String>,
    pub assignees: Vec<String>,
    pub state: IssueState,
    pub author: String,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateIssueRequest {
    pub title: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub assignees: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateIssueRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignees: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<IssueState>,
}

// ---------- permissions ----------

/// Permission strings understood by the server.
pub mod perms {
    pub const READ: &str = "read";
    pub const BROWSE: &str = "browse";
    pub const READ_FILES: &str = "read_files";
    pub const EDIT: &str = "edit";
    pub const SUBMIT: &str = "submit";
    pub const APPROVE: &str = "approve";
    pub const CREATE_BRANCH: &str = "create_branch";
    pub const DELETE_BRANCH: &str = "delete_branch";
    pub const CREATE_PR: &str = "create_pr";
    pub const MERGE_PR: &str = "merge_pr";
    pub const ISSUES: &str = "issues";
    pub const DELETE_DIFFS: &str = "delete_diffs";
    pub const ADMIN: &str = "admin";

    pub const ALL: &[&str] = &[
        READ,
        BROWSE,
        READ_FILES,
        EDIT,
        SUBMIT,
        APPROVE,
        CREATE_BRANCH,
        DELETE_BRANCH,
        CREATE_PR,
        MERGE_PR,
        ISSUES,
        DELETE_DIFFS,
        ADMIN,
    ];
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrantRequest {
    pub username: String,
    pub permissions: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PermissionEntry {
    pub username: String,
    pub permissions: Vec<String>,
}

// ---------- audit ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AuditEntry {
    pub id: i64,
    pub actor: String,
    pub action: String,
    pub detail: String,
    pub created_at: i64,
}

// ---------- merge (direct) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MergeRequest {
    pub source_branch: String,
    pub target_branch: String,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub strategy: Option<crate::merge::MergeStrategy>,
    /// When true, create a pending change instead of requiring merge perms
    /// to commit directly — the merge still goes through approval.
    #[serde(default)]
    pub as_change: bool,
}
