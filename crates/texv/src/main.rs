mod artifact;
mod cli;
mod config;
mod error;
mod exclude;
mod git;
mod message;
mod preview;
mod provider;
mod shell;

use std::process::ExitCode;

fn main() -> ExitCode {
    match cli::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("texv: {error}");
            ExitCode::from(error.code)
        }
    }
}
