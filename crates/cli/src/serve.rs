//! `serve`: the server on its own.

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, ensure};
use edgepredict_server::{Engine, Options, router};
use tokio::net::TcpListener;

#[derive(clap::Args)]
pub struct Args {
    /// Address to listen on. Use 0.0.0.0:8080 to be reachable from phones and devices.
    #[arg(long, default_value = "127.0.0.1:8080")]
    listen: SocketAddr,
    /// Database file. It is created if it does not exist.
    #[arg(long, default_value = "edgepredict.db")]
    db: PathBuf,
    /// Token that devices must send. Required when listening on other than this computer.
    #[arg(long, env = "EDGEPREDICT_TOKEN", hide_env_values = true)]
    token: Option<String>,
}

pub fn run(args: Args) -> anyhow::Result<()> {
    let Args { listen, db, token } = args;
    ensure!(
        listen.ip().is_loopback() || token.as_deref().is_some_and(|token| token.len() >= 16),
        "listening on {listen} lets others connect, so set EDGEPREDICT_TOKEN to a secret of at \
         least 16 characters"
    );
    let engine = Engine::open(&db).with_context(|| format!("cannot open {}", db.display()))?;
    runtime()?.block_on(listen_until_stopped(
        listen,
        engine,
        Options { token, allow_future: false },
    ))
}

pub fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread().enable_all().build().context("cannot start Tokio")
}

pub async fn listen_until_stopped(
    listen: SocketAddr,
    engine: Engine,
    options: Options,
) -> anyhow::Result<()> {
    let listener =
        TcpListener::bind(listen).await.with_context(|| format!("cannot listen on {listen}"))?;
    tracing::info!("dashboard at http://{}", listener.local_addr()?);
    let server = axum::serve(listener, router(engine, options));
    // Open dashboards hold a stream forever, so stopping does not wait for connections. Every
    // confirmed sample is already on disk.
    tokio::select! {
        result = server => result.context("server failed"),
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("stopping");
            Ok(())
        }
    }
}
