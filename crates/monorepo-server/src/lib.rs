//! Monorepo server library: data-dir initialization and the HTTP server.

// Handler results carry `axum::response::Response` as the error type, which
// is inherently large; boxing it in every signature would add noise without
// measurable benefit.
#![allow(clippy::result_large_err)]

pub mod auth;
pub mod db;
pub mod handlers;
pub mod ratelimit;
pub mod state;

use anyhow::{Context, Result};
use axum::middleware;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub use state::AppState;

/// Configuration for `serve`.
pub struct ServerConfig {
    pub data_dir: PathBuf,
    pub host: String,
    pub port: u16,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
}

impl ServerConfig {
    pub fn addr(&self) -> SocketAddr {
        format!("{}:{}", self.host, self.port)
            .parse()
            .expect("invalid bind address")
    }
}

/// Initialize a fresh data directory: create structure, open the database,
/// create the admin user and issue a bootstrap token.
///
/// Returns the raw admin token (also written to `<data_dir>/admin-token`).
pub fn init_data_dir(
    data_dir: &Path,
    admin_username: &str,
    admin_password: &str,
) -> Result<String> {
    std::fs::create_dir_all(data_dir.join("repos"))?;
    let db = db::Db::open(&data_dir.join("monorepo.db"))?;
    if db.user_exists(admin_username)? {
        anyhow::bail!("user `{admin_username}` already exists");
    }
    let hash = auth::hash_password(admin_password);
    db.create_user(admin_username, &hash, "user", true)?;
    let token = auth::generate_token();
    db.create_token(
        &auth::token_hash(&token),
        admin_username,
        auth::TOKEN_TTL_SECS,
    )?;
    let token_path = data_dir.join("admin-token");
    std::fs::write(&token_path, format!("{token}\n"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token_path, std::fs::Permissions::from_mode(0o600))?;
    }
    db.audit(
        "",
        admin_username,
        "server.init",
        "data directory initialized",
    )?;
    Ok(token)
}

/// Open the database and build shared state for an existing data dir.
pub fn open_state(data_dir: &Path) -> Result<Arc<AppState>> {
    std::fs::create_dir_all(data_dir.join("repos"))?;
    let db = db::Db::open(&data_dir.join("monorepo.db"))?;
    Ok(Arc::new(AppState::new(db, data_dir.to_path_buf())))
}

/// Build the axum router (without rate-limit middleware; used by tests).
pub fn app(state: Arc<AppState>) -> axum::Router {
    handlers::router().with_state(state)
}

/// Build the production router including rate limiting.
pub fn app_with_middleware(state: Arc<AppState>) -> axum::Router {
    handlers::router()
        .layer(middleware::from_fn_with_state(
            state.clone(),
            ratelimit::rate_limit,
        ))
        .with_state(state)
}

/// Run the server until shutdown. Binds TCP, optionally with TLS.
pub async fn serve(config: ServerConfig) -> Result<()> {
    let state = open_state(&config.data_dir)?;
    let router = app_with_middleware(state);
    let addr = config.addr();

    match (&config.tls_cert, &config.tls_key) {
        (Some(cert), Some(key)) => {
            let rustls_config = axum_server::tls_rustls::RustlsConfig::from_pem_file(cert, key)
                .await
                .context("failed to load TLS certificate/key")?;
            tracing::info!("monorepo server listening on https://{addr}");
            axum_server::bind_rustls(addr, rustls_config)
                .serve(router.into_make_service_with_connect_info::<SocketAddr>())
                .await?;
        }
        _ => {
            if config.tls_cert.is_some() != config.tls_key.is_some() {
                anyhow::bail!("both --tls-cert and --tls-key are required for TLS");
            }
            tracing::warn!(
                "monorepo server listening on http://{addr} — no TLS configured; \
                 use TLS or a trusted network for production"
            );
            let listener = tokio::net::TcpListener::bind(addr).await?;
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await?;
        }
    }
    Ok(())
}
