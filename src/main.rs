//! Binary entry point: config, tracing, database, router, graceful shutdown
//! (`docs/spec.md §2`, `§7.5`).
//!
//! Boot order matters: configuration and the master key are validated **before**
//! anything else, so a misconfigured deployment fails closed instead of starting
//! a router that cannot decrypt upstream keys. Any failure exits `1` with a
//! message naming the problem and never a secret value.

use std::process::ExitCode;
use std::time::Duration;

use llm_router::config::Config;
use llm_router::db;
use llm_router::state::{self, AppState};
use tracing_subscriber::EnvFilter;

/// Grace period for closing the pool and finishing in-flight streams on SIGTERM
/// (`docs/spec.md §7.5`).
const SHUTDOWN_GRACE: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() -> ExitCode {
    // Configuration first: it validates `ROUTER_MASTER_KEY` (length included)
    // and must fail before tracing is initialised, since a bad config means the
    // log format itself may be unknown.
    let config = match Config::from_env() {
        Ok(config) => config,
        Err(err) => {
            // Plain `eprintln!`: the tracing layer is not up yet, and the
            // operator greps `docker logs` for this line.
            eprintln!("fatal: {err}");
            return ExitCode::FAILURE;
        }
    };

    init_tracing(&config);

    match run(config).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            tracing::error!(error = %err, "fatal");
            eprintln!("fatal: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn init_tracing(config: &Config) {
    let filter = EnvFilter::try_new(&config.rust_log).unwrap_or_else(|_| EnvFilter::new("info"));

    // `try_init` so a second initialisation (tests, embedded use) cannot panic.
    let result = match config.log_format {
        llm_router::config::LogFormat::Json => tracing_subscriber::fmt()
            .json()
            .with_env_filter(filter)
            .try_init(),
        llm_router::config::LogFormat::Text => {
            tracing_subscriber::fmt().with_env_filter(filter).try_init()
        }
    };

    if result.is_err() {
        eprintln!("warning: tracing subscriber was already initialised");
    }
}

async fn run(config: Config) -> anyhow::Result<()> {
    let bind = config.bind.clone();
    let db_path = config.db_path.clone();
    let bootstrap_email = config.bootstrap_admin_email.clone();
    let upstream_timeout = config.upstream_timeout;
    let max_attempts = config.max_attempts;
    let retry_deadline = config.retry_deadline;

    let state = AppState::bootstrap(config).await?;

    // One-time owner seed, only while `admin_user` is empty (`§6.3`). A bootstrap
    // password shorter than the minimum is a boot failure: a weak owner password
    // guards every upstream key, so it must not be accepted with a warning.
    llm_router::admin::bootstrap_owner(&state).await?;

    if bootstrap_email.is_some() {
        // Never log the value, only the fact that it is set (spec §5).
        tracing::warn!(
            "ROUTER_BOOTSTRAP_ADMIN_EMAIL is set; it is only used while no admin \
             exists — remove it from the environment after the first run"
        );
    }

    let listener = tokio::net::TcpListener::bind(&bind)
        .await
        .map_err(|e| anyhow::anyhow!("cannot bind {bind}: {e}"))?;
    let local_addr = listener
        .local_addr()
        .map(|addr| addr.to_string())
        .unwrap_or_else(|_| bind.clone());

    tracing::info!(
        bind = %local_addr,
        db = %db_path.display(),
        log_format = ?state.config.log_format,
        upstream_timeout_secs = upstream_timeout.as_secs(),
        max_attempts,
        retry_deadline_ms = retry_deadline.as_millis(),
        "llm-router listening"
    );

    let shutdown = shutdown_signal();
    let app = state::router(state.clone());

    // One in-process sweep loop: expired admin sessions every 15 minutes, usage
    // retention at most once per UTC day (`src/maintenance.rs`). It is a task,
    // not a separate service, and it reads `usage_retention_days` per sweep so a
    // `/settings` change applies without a restart.
    let maintenance = llm_router::maintenance::spawn(state.clone());

    let serve_result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await;

    // Drain the batched usage writer *before* the pool closes, so no committed
    // request loses its `usage_log` row on a normal SIGTERM (`docs/spec.md §7.3`).
    maintenance.abort();
    tracing::info!("shutting down: flushing the usage writer");
    state.usage_writer.shutdown().await;

    tracing::info!("shutting down: closing database pool");
    db::close(state.pool.clone(), SHUTDOWN_GRACE).await;

    serve_result.map_err(|e| anyhow::anyhow!("server error: {e}"))?;
    tracing::info!("shutdown complete");
    Ok(())
}

/// Resolve on SIGTERM or Ctrl-C, whichever arrives first.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %e, "cannot listen for SIGINT");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(e) => {
                tracing::error!(error = %e, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => tracing::info!("received SIGINT, draining"),
        () = terminate => tracing::info!("received SIGTERM, draining"),
    }
}
