use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    version,
    about,
    after_long_help = "\
Examples:
  olf init paper
  olf sync
  olf sync --push
  olf sync --push --prefix docs/paper"
)]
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
    /// Pull Overleaf changes and optionally push committed subtree changes.
    ///
    /// Refuses to contact Overleaf when HEAD is detached, a merge or rebase is
    /// in progress, or a file under the subtree contains conflict markers.
    #[command(after_long_help = "\
Examples:
  olf sync
  olf sync --push
  olf sync --dry-run
  olf sync --push --prefix docs/paper

`status` and `--dry-run` report detached HEAD, an unfinished merge or rebase,
and conflict markers in the preview. They exit 0 instead of codes 3, 4, and 5.

Exit codes:
  0  success
  1  sync or setup failed
  2  invalid arguments
  3  HEAD is detached
  4  a merge or rebase is in progress
  5  the subtree contains conflict markers")]
    Sync {
        /// Push after a successful pull
        #[arg(long)]
        push: bool,

        /// Show the merge and push without changing the repository
        #[arg(long)]
        dry_run: bool,

        /// Subtree path relative to the repository root
        #[arg(long, default_value = "paper")]
        prefix: String,
    },
    /// Report incoming and outgoing subtree changes
    Status {
        /// Subtree path relative to the repository root
        #[arg(long, default_value = "paper")]
        prefix: String,

        /// Print the report as JSON
        #[arg(long)]
        json: bool,
    },
}
