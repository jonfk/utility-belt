//! tab-triage: lets a terminal agent read and organize browser tabs through a
//! Chrome extension. One binary, two modes: the native messaging host (when
//! the browser starts it with a `chrome-extension://` origin) and the CLI.

mod actions;
mod cli;
mod client;
mod format;
mod framing;
mod host;
mod install;
mod model;
mod paths;
mod profile;
mod snapshot_cache;

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let is_host = std::env::args_os()
        .nth(1)
        .is_some_and(|a| a.to_string_lossy().starts_with("chrome-extension://"));
    if is_host {
        return match host::run() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("tab-triage host: {e:#}");
                ExitCode::FAILURE
            }
        };
    }
    let cli = cli::Cli::parse();
    match cli::run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}
