//! tab-triage: lets a terminal agent read and organize browser tabs through a
//! Chrome extension. One binary: the CLI, and the daemon it starts
//! (`tab-triage daemon run`) that every profile's extension connects to.

mod actions;
mod auth;
mod cli;
mod client;
mod daemon;
mod format;
mod install;
mod model;
mod pairing;
mod paths;
mod slug;
mod snapshot_cache;

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let cli = cli::Cli::parse();
    match cli::run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}
