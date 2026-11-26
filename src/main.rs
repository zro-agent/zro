mod chat;
mod config;
mod menu;
mod web;

use axum::serve;
use menu::{MenuAction, ServerInfo, ServerStatus, TerminalMenu};
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::sync::{mpsc, RwLock};
use tokio::task::JoinHandle;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
use web::{create_router, AppState};
use crate::chat::ChatManager;
use crate::config::{AppConfig, DEFAULT_HOST, DEFAULT_PORT};
use anyhow::Result;

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let is_daemon = args.iter().any(|a| a == "--daemon");

    if is_daemon {
        run_daemon().await
    } else {
        run_interactive().await
    }
}

async fn run_interactive() -> Result<()> {
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()),
        ))
        .with(tracing_subscriber::fmt::layer())
        .init();

    let config = AppConfig::load().unwrap_or_default();

    let host = DEFAULT_HOST;
    let port = DEFAULT_PORT;

    let addr: SocketAddr = format!("{}:{}", host, port).parse()?;

    let host_for_menu = host.to_string();
    let host_for_server = host.to_string();

    let chat_manager = Arc::new(ChatManager::new());
    let server_info = Arc::new(RwLock::new(ServerInfo {
        url: format!("http://{}:{}", host, port),
        port,
        status: ServerStatus::Starting,
    }));

    let app_state = AppState {
        chat_manager: chat_manager.clone(),
        config: Arc::new(RwLock::new(config)),
    };

    let app = create_router(app_state);

    let (shutdown_tx, shutdown_rx) = mpsc::unbounded_channel::<()>();
    let server_info_clone = server_info.clone();

    let server_handle: JoinHandle<Result<()>> = tokio::spawn(async move {
        *server_info_clone.write().await = ServerInfo {
            url: format!("http://{}:{}", host_for_server, port),
            port,
            status: ServerStatus::Running,
        };

        let listener = tokio::net::TcpListener::bind(addr).await?;
        tracing::info!("Server running on http://{}:{}", host_for_server, port);

        serve(listener, app)
            .with_graceful_shutdown(async move {
                let mut shutdown_rx = shutdown_rx;
                let _ = shutdown_rx.recv().await;
            })
            .await?;

        *server_info_clone.write().await = ServerInfo {
            url: format!("http://{}:{}", host_for_server, port),
            port,
            status: ServerStatus::Stopped,
        };
        Ok(())
    });

    let mut menu = TerminalMenu::new(server_info.clone());
    let action = menu.run().await?;

    let result = match action {
        MenuAction::Hide => {
            menu.cleanup()?;
            println!("Server running in background at http://{}:{}", host_for_menu, port);
            detach_server(shutdown_tx, server_handle).await?;
            Ok(())
        }
        MenuAction::Exit => {
            menu.cleanup()?;
            println!("\n🛑 Shutting down server...");
            let _ = shutdown_tx.send(());
            server_handle.await??;
            println!("✅ Server stopped. Goodbye!");
            Ok(())
        }
    };

    result
}

// Hide stops the menu process and leaves nothing behind: the server listener
// lives in it, so the daemon re-binds the port once the listener is released.
async fn detach_server(shutdown_tx: mpsc::UnboundedSender<()>, handle: JoinHandle<Result<()>>) -> Result<()> {
    let _ = shutdown_tx.send(());
    handle.await??;

    let log_path = AppConfig::config_path().with_file_name("daemon.log");
    std::fs::create_dir_all(log_path.parent().expect("config path has a parent"))?;

    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--daemon")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)?,
        );
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    cmd.spawn()?;
    println!("Server daemonized successfully.");
    Ok(())
}

async fn run_daemon() -> Result<()> {
    tracing_subscriber::registry()
        .with(tracing_subscriber::EnvFilter::new(
            std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()),
        ))
        .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
        .init();

    let config = AppConfig::load().unwrap_or_default();

    let host = DEFAULT_HOST;
    let port = DEFAULT_PORT;

    let addr: SocketAddr = format!("{}:{}", host, port).parse()?;

    let chat_manager = Arc::new(ChatManager::new());

    let app_state = AppState {
        chat_manager: chat_manager.clone(),
        config: Arc::new(RwLock::new(config)),
    };

    let app = create_router(app_state);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    tracing::info!("Daemon server running on http://{}:{}", host, port);

    serve(listener, app).await?;

    Ok(())
}