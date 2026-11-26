//! `monorepo` — command-line client for the Monorepo VCS.

mod client;
mod commands;
mod config;

use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "monorepo",
    version,
    about = "Monorepo — a server-authoritative, remote-first version control system",
    long_about = "Monorepo is a version control system built around a \
        server-authoritative model: the server owns repository state, history \
        is stored as individual reversible diffs, and clients edit files \
        remotely through approval-gated change submissions."
)]
struct Cli {
    #[command(subcommand)]
    command: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Initialize the local client configuration.
    Init,
    /// Server management.
    Server {
        #[command(subcommand)]
        cmd: ServerCmd,
    },
    /// Authenticate with a server.
    Login {
        /// Server name (default: "default").
        #[arg(long, default_value = "default")]
        server: String,
        /// Server base URL (required on first login).
        #[arg(long)]
        url: Option<String>,
        #[arg(long)]
        username: Option<String>,
        #[arg(long)]
        password: Option<String>,
        /// Authenticate with a pre-existing token instead.
        #[arg(long, conflicts_with_all = ["username", "password"])]
        token: Option<String>,
    },
    /// Revoke the stored token.
    Logout,
    /// Select a repository (and optionally a branch).
    Connect {
        repo: String,
        #[arg(long)]
        server: Option<String>,
        #[arg(long)]
        branch: Option<String>,
    },
    /// Repository management.
    Repo {
        #[command(subcommand)]
        cmd: RepoCmd,
    },
    /// List files and directories at a path.
    Ls {
        #[arg(default_value = "")]
        path: String,
        #[arg(long)]
        branch: Option<String>,
    },
    /// Print a remote file to stdout (or --output).
    Cat {
        path: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, short)]
        output: Option<String>,
    },
    /// Open a remote file in $EDITOR and stage the result.
    Edit {
        path: String,
        #[arg(long)]
        branch: Option<String>,
    },
    /// Stage new content for a remote file (--file or --stdin).
    Write {
        path: String,
        #[arg(long)]
        file: Option<String>,
        #[arg(long)]
        stdin: bool,
        #[arg(long)]
        branch: Option<String>,
    },
    /// Stage deletion of a remote file.
    Rm {
        path: String,
        #[arg(long)]
        branch: Option<String>,
    },
    /// Submit all staged changes as one change (subject to approval).
    Commit {
        #[arg(short, long)]
        message: Option<String>,
        #[arg(long)]
        branch: Option<String>,
    },
    /// Show staged items and pending server-side changes.
    Status {
        #[arg(long)]
        branch: Option<String>,
    },
    /// Discard staged items.
    Reset { path: Option<String> },
    /// Branch management.
    Branch {
        #[command(subcommand)]
        cmd: BranchCmd,
    },
    /// Show commit history for the current branch.
    Log {
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, default_value_t = 30)]
        limit: usize,
    },
    /// Show a commit and its diff.
    Show { id: String },
    /// Show a commit's diff (or pending changes' diffs with no arg).
    Diff { id: Option<String> },
    /// Permanently delete a commit's diff record (admin; irreversible).
    DiffDelete { id: String },
    /// Revert a commit by submitting a reversing change.
    Revert {
        id: String,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long, short)]
        message: Option<String>,
    },
    /// List pending/all changes.
    Changes {
        #[arg(long)]
        status: Option<String>,
    },
    /// Approve a pending change.
    Approve { id: String },
    /// Reject a pending change.
    Reject {
        id: String,
        #[arg(long)]
        reason: Option<String>,
    },
    /// Merge one branch into another.
    Merge {
        source: String,
        #[arg(long)]
        target: Option<String>,
        /// Submit the merge as an approvable change instead of committing.
        #[arg(long)]
        as_change: bool,
        /// Conflict strategy: merge (default), ours, theirs.
        #[arg(long)]
        strategy: Option<String>,
    },
    /// Pull request management.
    Pr {
        #[command(subcommand)]
        cmd: PrCmd,
    },
    /// Issue management.
    Issue {
        #[command(subcommand)]
        cmd: IssueCmd,
    },
    /// Repository permission management.
    Permissions {
        #[command(subcommand)]
        cmd: PermCmd,
    },
    /// Download the current branch as a tar archive.
    Pull { dir: Option<String> },
}

#[derive(Subcommand)]
enum ServerCmd {
    /// Initialize a server data directory and create the admin user.
    Init {
        #[arg(long, default_value = "./monorepo-data")]
        data_dir: PathBuf,
        #[arg(long, default_value = "admin")]
        admin_user: String,
        #[arg(long)]
        admin_pass: Option<String>,
    },
    /// Start the server (blocks).
    Start {
        #[arg(long, default_value = "./monorepo-data")]
        data_dir: PathBuf,
        #[arg(long, default_value = "127.0.0.1")]
        host: String,
        #[arg(long, default_value_t = 8080)]
        port: u16,
        #[arg(long)]
        tls_cert: Option<PathBuf>,
        #[arg(long)]
        tls_key: Option<PathBuf>,
    },
    /// Check whether a server is reachable.
    Status {
        #[arg(long)]
        url: Option<String>,
    },
    /// Add a user directly to a server data directory.
    AddUser {
        #[arg(long, default_value = "./monorepo-data")]
        data_dir: PathBuf,
        #[arg(long)]
        username: String,
        #[arg(long)]
        password: String,
        #[arg(long, default_value = "user")]
        kind: String,
        #[arg(long)]
        admin: bool,
    },
}

#[derive(Subcommand)]
enum RepoCmd {
    /// Create a repository.
    Create {
        name: String,
        #[arg(long, default_value = "")]
        description: String,
        #[arg(long)]
        public: bool,
        /// Commit changes immediately without manual approval.
        #[arg(long)]
        auto_approve: bool,
    },
    /// List repositories.
    List,
    /// Show repository info.
    Info { name: Option<String> },
}

#[derive(Subcommand)]
enum BranchCmd {
    List,
    Create {
        name: String,
        #[arg(long)]
        from: Option<String>,
    },
    Delete {
        name: String,
    },
    /// Switch the local branch context.
    Switch {
        name: String,
    },
    /// Compare two branches/commits.
    Compare {
        a: String,
        b: String,
    },
}

#[derive(Subcommand)]
enum PrCmd {
    Create {
        #[arg(long)]
        title: String,
        #[arg(long)]
        head: String,
        #[arg(long)]
        base: String,
        #[arg(long)]
        body: Option<String>,
    },
    List {
        #[arg(long)]
        state: Option<String>,
    },
    View {
        id: i64,
    },
    Review {
        id: i64,
        #[arg(long, conflicts_with = "request_changes")]
        approve: bool,
        #[arg(long)]
        request_changes: bool,
        #[arg(long)]
        body: Option<String>,
    },
    Comment {
        id: i64,
        body: String,
    },
    Merge {
        id: i64,
        #[arg(long)]
        strategy: Option<String>,
    },
    Close {
        id: i64,
    },
    Reopen {
        id: i64,
    },
}

#[derive(Subcommand)]
enum IssueCmd {
    Create {
        title: String,
        #[arg(long)]
        body: Option<String>,
        #[arg(long = "label")]
        labels: Vec<String>,
        #[arg(long = "assignee")]
        assignees: Vec<String>,
    },
    List {
        #[arg(long)]
        state: Option<String>,
    },
    View {
        id: i64,
    },
    Comment {
        id: i64,
        body: String,
    },
    Close {
        id: i64,
    },
    Reopen {
        id: i64,
    },
}

#[derive(Subcommand)]
enum PermCmd {
    List,
    Grant {
        username: String,
        #[arg(required = true)]
        permissions: Vec<String>,
    },
    /// Revoke permissions; with no permission args, revoke all.
    Revoke {
        username: String,
        permissions: Vec<String>,
    },
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();

    let cli = Cli::parse();
    match cli.command {
        Cmd::Init => commands::cmd_init().await,
        Cmd::Server { cmd } => match cmd {
            ServerCmd::Init {
                data_dir,
                admin_user,
                admin_pass,
            } => {
                let generated = admin_pass.is_none();
                let pass = admin_pass.unwrap_or_else(|| {
                    format!(
                        "{}{}",
                        uuid::Uuid::new_v4().simple(),
                        uuid::Uuid::new_v4().simple()
                    )
                });
                if generated {
                    eprintln!("generated admin password: {pass}");
                }
                commands::cmd_server_init(&data_dir, &admin_user, &pass).await
            }
            ServerCmd::Start {
                data_dir,
                host,
                port,
                tls_cert,
                tls_key,
            } => {
                commands::cmd_server_start(
                    &data_dir,
                    &host,
                    port,
                    tls_cert.as_deref(),
                    tls_key.as_deref(),
                )
                .await
            }
            ServerCmd::Status { url } => commands::cmd_server_status(url.as_deref()).await,
            ServerCmd::AddUser {
                data_dir,
                username,
                password,
                kind,
                admin,
            } => commands::cmd_server_add_user(&data_dir, &username, &password, &kind, admin).await,
        },
        Cmd::Login {
            server,
            url,
            username,
            password,
            token,
        } => {
            commands::cmd_login(
                &server,
                url.as_deref(),
                username.as_deref(),
                password.as_deref(),
                token.as_deref(),
            )
            .await
        }
        Cmd::Logout => commands::cmd_logout().await,
        Cmd::Connect {
            repo,
            server,
            branch,
        } => commands::cmd_connect(&repo, server.as_deref(), branch.as_deref()).await,
        Cmd::Repo { cmd } => match cmd {
            RepoCmd::Create {
                name,
                description,
                public,
                auto_approve,
            } => commands::cmd_repo_create(&name, &description, public, auto_approve).await,
            RepoCmd::List => commands::cmd_repo_list().await,
            RepoCmd::Info { name } => commands::cmd_repo_info(name.as_deref()).await,
        },
        Cmd::Ls { path, branch } => commands::cmd_ls(Some(&path), branch.as_deref()).await,
        Cmd::Cat {
            path,
            branch,
            output,
        } => commands::cmd_cat(&path, branch.as_deref(), output.as_deref()).await,
        Cmd::Edit { path, branch } => commands::cmd_edit(&path, branch.as_deref()).await,
        Cmd::Write {
            path,
            file,
            stdin,
            branch,
        } => commands::cmd_write(&path, file.as_deref(), stdin, branch.as_deref()).await,
        Cmd::Rm { path, branch } => commands::cmd_rm(&path, branch.as_deref()).await,
        Cmd::Commit { message, branch } => {
            commands::cmd_commit(message.as_deref(), branch.as_deref()).await
        }
        Cmd::Status { branch } => commands::cmd_status(branch.as_deref()).await,
        Cmd::Reset { path } => commands::cmd_reset(path.as_deref()).await,
        Cmd::Branch { cmd } => match cmd {
            BranchCmd::List => commands::cmd_branch_list().await,
            BranchCmd::Create { name, from } => {
                commands::cmd_branch_create(&name, from.as_deref()).await
            }
            BranchCmd::Delete { name } => commands::cmd_branch_delete(&name).await,
            BranchCmd::Switch { name } => commands::cmd_branch_switch(&name).await,
            BranchCmd::Compare { a, b } => commands::cmd_branch_compare(&a, &b).await,
        },
        Cmd::Log { branch, limit } => commands::cmd_log(branch.as_deref(), limit).await,
        Cmd::Show { id } => commands::cmd_show(&id).await,
        Cmd::Diff { id } => commands::cmd_diff(id.as_deref()).await,
        Cmd::DiffDelete { id } => commands::cmd_diff_delete(&id).await,
        Cmd::Revert {
            id,
            branch,
            message,
        } => commands::cmd_revert(&id, branch.as_deref(), message.as_deref()).await,
        Cmd::Changes { status } => commands::cmd_changes(status.as_deref()).await,
        Cmd::Approve { id } => commands::cmd_approve(&id).await,
        Cmd::Reject { id, reason } => commands::cmd_reject(&id, reason.as_deref()).await,
        Cmd::Merge {
            source,
            target,
            as_change,
            strategy,
        } => commands::cmd_merge(&source, target.as_deref(), as_change, strategy.as_deref()).await,
        Cmd::Pr { cmd } => match cmd {
            PrCmd::Create {
                title,
                head,
                base,
                body,
            } => commands::cmd_pr_create(&title, &head, &base, body.as_deref()).await,
            PrCmd::List { state } => commands::cmd_pr_list(state.as_deref()).await,
            PrCmd::View { id } => commands::cmd_pr_view(id).await,
            PrCmd::Review {
                id,
                approve,
                request_changes,
                body,
            } => commands::cmd_pr_review(id, approve, request_changes, body.as_deref()).await,
            PrCmd::Comment { id, body } => commands::cmd_pr_comment(id, &body).await,
            PrCmd::Merge { id, strategy } => commands::cmd_pr_merge(id, strategy.as_deref()).await,
            PrCmd::Close { id } => commands::cmd_pr_close(id, false).await,
            PrCmd::Reopen { id } => commands::cmd_pr_close(id, true).await,
        },
        Cmd::Issue { cmd } => match cmd {
            IssueCmd::Create {
                title,
                body,
                labels,
                assignees,
            } => commands::cmd_issue_create(&title, body.as_deref(), labels, assignees).await,
            IssueCmd::List { state } => commands::cmd_issue_list(state.as_deref()).await,
            IssueCmd::View { id } => commands::cmd_issue_view(id).await,
            IssueCmd::Comment { id, body } => commands::cmd_issue_comment(id, &body).await,
            IssueCmd::Close { id } => commands::cmd_issue_close(id, false).await,
            IssueCmd::Reopen { id } => commands::cmd_issue_close(id, true).await,
        },
        Cmd::Permissions { cmd } => match cmd {
            PermCmd::List => commands::cmd_perms_list().await,
            PermCmd::Grant {
                username,
                permissions,
            } => commands::cmd_perms_grant(&username, permissions).await,
            PermCmd::Revoke {
                username,
                permissions,
            } => commands::cmd_perms_revoke(&username, permissions).await,
        },
        Cmd::Pull { dir } => commands::cmd_pull(dir.as_deref()).await,
    }
}
