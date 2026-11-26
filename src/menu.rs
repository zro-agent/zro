use crossterm::{
    event::{self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::io::{self, IsTerminal, Stdout, Write};
use std::sync::Arc;
use tokio::sync::RwLock;
use anyhow::{Context, Result};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MenuAction {
    Hide,
    Exit,
}

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub url: String,
    pub port: u16,
    pub status: ServerStatus,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ServerStatus {
    Starting,
    Running,
    Stopped,
}

impl ServerStatus {
    fn as_str(&self) -> &str {
        match self {
            ServerStatus::Starting => "Starting...",
            ServerStatus::Running => "Running",
            ServerStatus::Stopped => "Stopped",
        }
    }
}

pub struct TerminalMenu {
    server_info: Arc<RwLock<ServerInfo>>,
    stdout: Stdout,
    in_alternate_screen: bool,
    raw_mode_enabled: bool,
}

impl TerminalMenu {
    pub fn new(server_info: Arc<RwLock<ServerInfo>>) -> Self {
        Self {
            server_info,
            stdout: io::stdout(),
            in_alternate_screen: false,
            raw_mode_enabled: false,
        }
    }

    pub async fn run(&mut self) -> Result<MenuAction> {
        if !io::stdout().is_terminal() {
            println!("zro-rig server running at http://127.0.0.1:20099");
            println!("Press Ctrl+C to stop.");
            tokio::signal::ctrl_c().await?;
            return Ok(MenuAction::Exit);
        }

        self.setup_terminal()?;

        let result = self.run_loop().await;

        self.cleanup()?;
        result
    }

    fn setup_terminal(&mut self) -> Result<()> {
        enable_raw_mode().context("Failed to enable raw mode")?;
        self.raw_mode_enabled = true;

        execute!(self.stdout, EnterAlternateScreen, EnableMouseCapture)
            .context("Failed to enter alternate screen")?;
        self.in_alternate_screen = true;

        Ok(())
    }

    pub fn cleanup(&mut self) -> Result<()> {
        let mut errors = Vec::new();

        if self.in_alternate_screen {
            if let Err(e) = execute!(self.stdout, DisableMouseCapture, LeaveAlternateScreen) {
                errors.push(format!("Failed to leave alternate screen: {}", e));
            }
            self.in_alternate_screen = false;
        }

        if self.raw_mode_enabled {
            if let Err(e) = disable_raw_mode() {
                errors.push(format!("Failed to disable raw mode: {}", e));
            }
            self.raw_mode_enabled = false;
        }

        if !errors.is_empty() {
            Err(anyhow::anyhow!("Cleanup errors: {}", errors.join("; ")))
        } else {
            Ok(())
        }
    }

    async fn run_loop(&mut self) -> Result<MenuAction> {
        loop {
            self.draw_menu().await?;

            if event::poll(std::time::Duration::from_millis(100))? {
                if let Event::Key(key) = event::read()? {
                    if key.kind == KeyEventKind::Press {
                        match key.code {
                            KeyCode::Char('h') | KeyCode::Char('H') => {
                                return Ok(MenuAction::Hide);
                            }
                            KeyCode::Char('q') | KeyCode::Char('Q') | KeyCode::Esc => {
                                return Ok(MenuAction::Exit);
                            }
                            KeyCode::Char('r') | KeyCode::Char('R') => {
                                // Refresh - just redraw
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    async fn draw_menu(&mut self) -> Result<()> {
        let info = self.server_info.read().await;
        let status_str = info.status.as_str();

        let content = format!(
            "\nzro-rig Chat Server\n\n\
Web Interface: {url}\n\
Port: {port}\n\
Status: {status}\n\n\
[H] Hide - Quit menu, keep server running in background\n\
[Q] Exit - Stop server and quit\n\
[R] Refresh\n\n",
            url = info.url,
            port = info.port,
            status = status_str
        );

        execute!(
            self.stdout,
            crossterm::cursor::MoveTo(0, 0),
            crossterm::terminal::Clear(crossterm::terminal::ClearType::All),
            crossterm::style::Print(content)
        ).context("Failed to draw menu")?;

        self.stdout.flush().context("Failed to flush stdout")?;
        Ok(())
    }
}

impl Drop for TerminalMenu {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}