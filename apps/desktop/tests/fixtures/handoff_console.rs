//! A standalone executable standing in for a configured terminal application.
use std::{env, fs, io::IsTerminal};

fn main() -> std::io::Result<()> {
    let mut report = format!(
        "{}\n",
        std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
    );
    for arg in env::args().skip(1) {
        report.push_str(&arg);
        report.push('\n');
    }
    fs::write("handoff.pending", report)?;
    fs::rename("handoff.pending", "handoff.completed")
}
