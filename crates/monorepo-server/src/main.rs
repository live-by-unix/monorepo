//! `monorepo-server` standalone binary.
//!
//! Equivalent to `monorepo server start` in the CLI, for deployments that
//! want a dedicated server binary.

use anyhow::Result;
use clap::Parser;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "monorepo-server", about = "Monorepo VCS server")]
struct Args {
    /// Data directory (contains monorepo.db and repos/).
    #[arg(long, env = "MONOREPO_DATA_DIR", default_value = "./monorepo-data")]
    data_dir: PathBuf,
    #[arg(long, default_value = "127.0.0.1")]
    host: String,
    #[arg(long, default_value_t = 8080)]
    port: u16,
    #[arg(long)]
    tls_cert: Option<PathBuf>,
    #[arg(long)]
    tls_key: Option<PathBuf>,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "monorepo_server=info".into()),
        )
        .init();
    let args = Args::parse();
    monorepo_server::serve(monorepo_server::ServerConfig {
        data_dir: args.data_dir,
        host: args.host,
        port: args.port,
        tls_cert: args.tls_cert,
        tls_key: args.tls_key,
    })
    .await
}
