//! Shared server state.

use crate::db::Db;
use monorepo_core::storage::Storage;
use std::path::PathBuf;

pub struct AppState {
    pub db: Db,
    /// Root data directory (contains `repos/` and `monorepo.db`).
    pub data_dir: PathBuf,
    /// Serializes commit creation so concurrent approvals cannot lose commits.
    pub commit_lock: tokio::sync::Mutex<()>,
    /// Per-IP request rate limiter.
    pub rate_limiter: crate::ratelimit::RateLimiter,
}

impl AppState {
    pub fn new(db: Db, data_dir: PathBuf) -> Self {
        Self {
            db,
            data_dir,
            commit_lock: tokio::sync::Mutex::new(()),
            rate_limiter: crate::ratelimit::RateLimiter::new(),
        }
    }

    /// Filesystem path of a repo's commit storage.
    pub fn repo_storage_dir(&self, repo_name: &str) -> PathBuf {
        self.data_dir.join("repos").join(repo_name)
    }

    /// Open the `Storage` for a repo (creates the directory if needed).
    pub fn storage(&self, repo_name: &str) -> anyhow::Result<Storage> {
        Ok(Storage::open(self.repo_storage_dir(repo_name))?)
    }
}
