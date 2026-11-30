// Placeholder until the plugin is written: answers `init` with nothing to offer.
use std::io::{BufRead, Write};

fn main() {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for _line in stdin.lock().lines() {
        writeln!(stdout, r#"{{"name":"subagent"}}"#).ok();
        stdout.flush().ok();
    }
}
