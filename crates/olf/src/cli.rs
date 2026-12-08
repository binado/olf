use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(version, about)]
pub struct Cli {
    /// Overleaf Cloud project ID, overriding olf.toml
    #[arg(long, global = true, conflicts_with = "remote")]
    pub project_id: Option<String>,

    /// Use an existing Git remote instead of the configured project
    #[arg(long, global = true)]
    pub remote: Option<String>,

    /// Branch in the Overleaf repository (defaults to the remote HEAD)
    #[arg(long, global = true)]
    pub branch: Option<String>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Import an Overleaf project into a new subtree
    Init {
        /// Subtree path relative to the repository root
        #[arg(default_value = "paper")]
        directory: String,
    },
    /// Pull Overleaf changes and optionally push committed subtree changes
    Sync {
        /// Push after a successful pull
        #[arg(long)]
        push: bool,

        /// Subtree path relative to the repository root
        #[arg(long, default_value = "paper")]
        prefix: String,
    },
}
