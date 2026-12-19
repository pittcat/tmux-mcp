use std::net::SocketAddr;
use std::sync::Arc;

use axum::Router;
use tokio::net::TcpListener;
use tokio::signal;
use tracing::info;

use crate::config::Config;
use crate::state::command_registry::CommandRegistry;

mod cli;
mod config;
mod error;
mod limits;
mod logging;
mod mcp;
mod state;
mod tmux;
mod transport;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    match cli::try_run(std::env::args().skip(1)) {
        Ok(true) => return Ok(()),
        Ok(false) => {}
        Err(error) => {
            eprintln!("tmux-mcp-server: {error}");
            std::process::exit(2);
        }
    }

    let log_dir = logging::default_log_dir();
    let logging_guard = logging::init_logging(log_dir, true);
    logging::start_log_cleanup_task(logging_guard.cleanup_state());

    let config = Config::from_env()?;
    let bind_addr = config.bind_addr.clone();
    info!("Starting tmux-mcp-server on {}", bind_addr);

    let command_registry = Arc::new(CommandRegistry::new(
        config.max_commands,
        config.command_ttl_seconds,
    ));

    // Start command cleanup task
    tokio::spawn({
        let registry = command_registry.clone();
        async move {
            let mut interval = tokio::time::interval(tokio::time::Duration::from_secs(60));
            loop {
                interval.tick().await;
                registry.cleanup_expired();
            }
        }
    });

    let app = create_router(command_registry, Arc::new(config));

    let addr: SocketAddr = bind_addr.parse()?;
    let listener = TcpListener::bind(&addr).await?;
    info!("Server listening on http://{}", addr);

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    info!("Server shutdown complete");
    drop(logging_guard);

    Ok(())
}

fn create_router(command_registry: Arc<CommandRegistry>, config: Arc<Config>) -> Router {
    transport::create_transport_router(command_registry, config)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        signal::unix::signal(signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }

    info!("Shutdown signal received, starting graceful shutdown");
}
