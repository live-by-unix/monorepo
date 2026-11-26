//! Client-side configuration stored at `~/.config/monorepo/config.json`.
//!
//! Tokens are stored in the user config directory with user-only
//! permissions on Unix. They are never written into repositories.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ServerEntry {
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Config {
    #[serde(default)]
    pub servers: HashMap<String, ServerEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_server: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("monorepo")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

/// Pending local operations awaiting `monorepo commit`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum PendingItem {
    /// A server-side edit session with staged content.
    Session { id: String, path: String },
    /// An inline op (used by `rm`; `write`/`edit` use sessions).
    Op {
        op: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_base64: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PendingOps {
    #[serde(default)]
    pub items: Vec<PendingItem>,
}

pub fn pending_dir() -> PathBuf {
    config_dir().join("pending")
}

pub fn pending_path(server: &str, repo: &str, branch: &str) -> PathBuf {
    pending_dir()
        .join(sanitize(server))
        .join(sanitize(repo))
        .join(format!("{}.json", sanitize(branch)))
}

fn sanitize(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl Config {
    pub fn load() -> Result<Self> {
        let path = config_path();
        if !path.exists() {
            return Ok(Config::default());
        }
        let data = std::fs::read_to_string(&path)?;
        serde_json::from_str(&data).context("corrupt config file; delete it and re-login")
    }

    pub fn save(&self) -> Result<()> {
        let dir = config_dir();
        std::fs::create_dir_all(&dir)?;
        let path = config_path();
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(())
    }

    /// The active server entry (name + url + token).
    pub fn active_server(&self) -> Result<ServerEntry> {
        let name = self
            .current_server
            .clone()
            .context("no server configured; run `monorepo login` first")?;
        self.servers
            .get(&name)
            .cloned()
            .with_context(|| format!("server `{name}` not found in config"))
    }

    pub fn current_repo(&self) -> Result<String> {
        self.repo
            .clone()
            .context("no repository selected; run `monorepo connect <repo>`")
    }
}

impl PendingOps {
    pub fn load(server: &str, repo: &str, branch: &str) -> Result<Self> {
        let path = pending_path(server, repo, branch);
        if !path.exists() {
            return Ok(PendingOps::default());
        }
        let data = std::fs::read_to_string(&path)?;
        Ok(serde_json::from_str(&data)?)
    }

    pub fn save(&self, server: &str, repo: &str, branch: &str) -> Result<()> {
        let path = pending_path(server, repo, branch);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}
