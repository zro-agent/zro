mod backend;
mod menu;
mod web;

use crate::backend::chat::ChatManager;
use crate::backend::config::{self, AppConfig, DEFAULT_HOST};
use crate::backend::store::Store;
use crate::backend::workspace::Workspace;
use anyhow::{Result, bail, ensure};
use axum::serve;
use menu::{MenuAction, ServerInfo, ServerStatus, TerminalMenu};
use std::{
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use tokio::sync::{RwLock, mpsc};
use tokio::task::JoinHandle;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
use web::{AppState, create_router};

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

async fn build_app(store: Arc<Store>, workspace: Option<&Workspace>) -> Result<axum::Router> {
    let data_dir = AppConfig::data_dir();
    let chat_manager =
        Arc::new(ChatManager::new(store.clone())?.with_workspace(workspace.cloned()));
    // Bundled plugins are put in place first, so they load like any other.
    if let Some(binaries) = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf)) {
        crate::backend::bundled::install(&data_dir.join("extensions"), &binaries);
    }
    // Plugins start with the server; a broken one is logged and skipped.
    chat_manager.load_extensions().await;
    let mut config = AppConfig::load(&store)?;
    // The folder every agent works in lives in settings, so a restart keeps it.
    if let Some(path) = config.workspace.clone() {
        match Workspace::open(&path) {
            Ok(folder) => config.workspace = Some(folder.root().to_string_lossy().to_string()),
            Err(error) => {
                tracing::warn!(%error, folder = %path, "saved workspace is unusable; agents start without one")
            }
        }
    }
    tracing::info!(database = %data_dir.join("data.db").display(), "Sessions and settings loaded");

    Ok(create_router(AppState {
        chat_manager,
        config: Arc::new(RwLock::new(config)),
        store,
    }))
}

fn init_tracing(daemon: bool) {
    let filter = tracing_subscriber::EnvFilter::new(
        std::env::var("RUST_LOG").unwrap_or_else(|_| "info".into()),
    );

    if daemon {
        tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer().with_writer(std::io::stderr))
            .init();
    } else {
        tracing_subscriber::registry()
            .with(filter)
            .with(tracing_subscriber::fmt::layer())
            .init();
    }
}

fn daemon_pid_path() -> PathBuf {
    AppConfig::config_path().with_file_name("daemon.pid")
}

fn server_is_reachable(addr: SocketAddr) -> bool {
    TcpStream::connect_timeout(&addr, Duration::from_millis(250)).is_ok()
}

#[cfg(unix)]
fn process_is_running(pid: u32) -> bool {
    let pid = pid.to_string();
    Command::new("kill")
        .args(["-0", pid.as_str()])
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
fn process_is_running(pid: u32) -> bool {
    let filter = format!("PID eq {pid}");
    Command::new("tasklist")
        .args(["/FI", filter.as_str(), "/FO", "CSV", "/NH"])
        .output()
        .is_ok_and(|output| {
            let needle = format!(",\"{pid}\",");
            String::from_utf8_lossy(&output.stdout).contains(&needle)
        })
}

// shortcut: only detached daemons can be attached; an interactive server keeps its own menu.
fn existing_daemon_pid(addr: SocketAddr) -> Result<Option<u32>> {
    let path = daemon_pid_path();
    if !server_is_reachable(addr) {
        if path.exists() {
            std::fs::remove_file(path)?;
        }
        return Ok(None);
    }

    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            bail!(
                "A server is already using {addr}, but it has no managed daemon PID. Use its terminal menu or stop it before starting another."
            );
        }
        Err(error) => return Err(error.into()),
    };
    let pid: u32 = contents.trim().parse()?;
    ensure!(
        pid > 1 && process_is_running(pid),
        "The daemon PID file is stale or invalid; stop the process using {addr} before continuing."
    );
    Ok(Some(pid))
}

async fn stop_daemon(pid: u32, addr: SocketAddr) -> Result<()> {
    let pid_arg = pid.to_string();
    #[cfg(unix)]
    let status = Command::new("kill")
        .args(["-TERM", pid_arg.as_str()])
        .status()?;
    #[cfg(windows)]
    let status = Command::new("taskkill")
        .args(["/PID", pid_arg.as_str(), "/T"])
        .status()?;
    ensure!(status.success(), "Could not stop daemon PID {pid}");

    for _ in 0..40 {
        if !server_is_reachable(addr) {
            let path = daemon_pid_path();
            if std::fs::read_to_string(&path).is_ok_and(|contents| contents.trim() == pid_arg) {
                let _ = std::fs::remove_file(path);
            }
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    bail!("Daemon PID {pid} did not release port {}", addr.port())
}

struct DaemonPidFile {
    path: PathBuf,
    pid: u32,
}

impl DaemonPidFile {
    fn create() -> Result<Self> {
        let path = daemon_pid_path();
        std::fs::create_dir_all(path.parent().expect("daemon PID file has a parent"))?;
        let pid = std::process::id();
        std::fs::write(&path, format!("{pid}\n"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        }
        Ok(Self { path, pid })
    }
}

impl Drop for DaemonPidFile {
    fn drop(&mut self) {
        if std::fs::read_to_string(&self.path)
            .is_ok_and(|contents| contents.trim() == self.pid.to_string())
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

async fn run_interactive() -> Result<()> {
    init_tracing(false);

    let host = DEFAULT_HOST;
    let port = config::port();
    let addr: SocketAddr = format!("{}:{}", host, port).parse()?;

    if let Some(pid) = existing_daemon_pid(addr)? {
        let server_info = Arc::new(RwLock::new(ServerInfo {
            url: format!("http://{}:{}", host, port),
            port,
            status: ServerStatus::Running,
            pid: Some(pid),
        }));
        let mut menu = TerminalMenu::new(server_info);
        match menu.run().await? {
            MenuAction::Hide => println!("Menu closed; daemon keeps running."),
            MenuAction::Exit => {
                stop_daemon(pid, addr).await?;
                println!("Server stopped.");
            }
        }
        return Ok(());
    }

    let host_for_menu = host.to_string();
    let host_for_server = host.to_string();
    // One app value owns the store, so the folder is read before building it.
    let store = Arc::new(Store::open(&AppConfig::data_dir())?);
    let workspace = AppConfig::load(&store)?
        .workspace
        .as_deref()
        .and_then(|path| Workspace::open(path).ok());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let app = build_app(store, workspace.as_ref()).await?;
    let server_info = Arc::new(RwLock::new(ServerInfo {
        url: format!("http://{}:{}", host, port),
        port,
        status: ServerStatus::Running,
        pid: None,
    }));

    let (shutdown_tx, shutdown_rx) = mpsc::unbounded_channel::<()>();
    let server_info_clone = server_info.clone();

    let server_handle: JoinHandle<Result<()>> = tokio::spawn(async move {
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
            pid: None,
        };
        Ok(())
    });

    let mut menu = TerminalMenu::new(server_info.clone());
    let action = menu.run().await?;

    let result = match action {
        MenuAction::Hide => {
            menu.cleanup()?;
            println!(
                "Server running in background at http://{}:{}",
                host_for_menu, port
            );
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
async fn detach_server(
    shutdown_tx: mpsc::UnboundedSender<()>,
    handle: JoinHandle<Result<()>>,
) -> Result<()> {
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
    init_tracing(true);

    let host = DEFAULT_HOST;
    let port = config::port();

    let addr: SocketAddr = format!("{}:{}", host, port).parse()?;

    let listener = tokio::net::TcpListener::bind(addr).await?;
    let _pid_file = DaemonPidFile::create()?;
    tracing::info!("Daemon server running on http://{}:{}", host, port);

    let store = Arc::new(Store::open(&AppConfig::data_dir())?);
    let workspace = AppConfig::load(&store)?
        .workspace
        .as_deref()
        .and_then(|path| Workspace::open(path).ok());

    serve(listener, build_app(store, workspace.as_ref()).await?).await?;

    Ok(())
}
