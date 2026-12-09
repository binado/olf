use clap::{Parser, Subcommand, ValueEnum};

use crate::config::ConfigFormat;
use crate::provider::ProviderKind;

#[derive(Parser)]
#[command(
    version,
    about,
    after_long_help = "\
Examples:
  texv init paper --project-id 1234567890abcdef12345678
  texv init paper --remote origin
  texv init paper --url ../paper.git
  texv sync
  texv sync --dry-run
  texv sync --push
  texv status
  texv sync --push --prefix docs/paper"
)]
pub struct Cli {
    /// Upstream provider (overleaf or git), overriding the config file
    #[arg(long, global = true, value_enum)]
    pub provider: Option<ProviderKind>,

    /// Overleaf project ID, overriding the config file
    #[arg(long, global = true, conflicts_with_all = ["remote", "url"])]
    pub project_id: Option<String>,

    /// Existing Git remote name, overriding the config file
    #[arg(long, global = true, conflicts_with_all = ["project_id", "url"])]
    pub remote: Option<String>,

    /// Git repository URL or local path, overriding the config file
    #[arg(long, global = true, conflicts_with_all = ["project_id", "remote"])]
    pub url: Option<String>,

    /// Branch in the upstream repository (default: configured branch, or the remote HEAD)
    #[arg(long, global = true)]
    pub branch: Option<String>,

    /// Project from the config [projects] table
    #[arg(long, global = true, value_name = "NAME")]
    pub project: Option<String>,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum WriteConfig {
    /// texv.toml
    Texv,
    /// [tool.texv] in pyproject.toml
    Pyproject,
}

impl From<WriteConfig> for ConfigFormat {
    fn from(value: WriteConfig) -> Self {
        match value {
            WriteConfig::Texv => Self::Texv,
            WriteConfig::Pyproject => Self::Pyproject,
        }
    }
}

#[derive(Subcommand)]
pub enum Command {
    /// Import an upstream project into a new subtree
    Init {
        /// Record the project settings used for this import
        #[arg(long, value_name = "FORMAT")]
        write_config: Option<WriteConfig>,

        /// Subtree path relative to the repository root (default: configured prefix, or paper)
        #[arg(long, value_name = "PREFIX")]
        prefix: Option<String>,

        /// Subtree path relative to the repository root (same as --prefix)
        #[arg(value_name = "PREFIX", conflicts_with = "prefix")]
        directory: Option<String>,
    },
    /// Pull upstream changes and optionally push committed subtree changes.
    ///
    /// Refuses to contact the upstream when HEAD is detached, a merge or rebase is
    /// in progress, or a file under the subtree contains conflict markers.
    #[command(after_long_help = "\
Examples:
  texv sync
  texv sync --push
  texv sync --dry-run
  texv sync --push -m 'Revise the methods'
  texv sync --push --prefix docs/paper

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

        /// Message for the commit created on the upstream branch
        #[arg(short, long, requires = "push", value_name = "MESSAGE")]
        message: Option<String>,

        /// Show the merge and push without changing the repository
        #[arg(long)]
        dry_run: bool,

        /// Subtree path relative to the repository root (default: configured prefix, or paper)
        #[arg(long, value_name = "PREFIX")]
        prefix: Option<String>,

        /// Subtree path relative to the repository root (same as --prefix)
        #[arg(value_name = "PREFIX", conflicts_with = "prefix")]
        directory: Option<String>,
    },
    /// Report incoming and outgoing subtree changes
    Status {
        /// Subtree path relative to the repository root (default: configured prefix, or paper)
        #[arg(long, value_name = "PREFIX")]
        prefix: Option<String>,

        /// Subtree path relative to the repository root (same as --prefix)
        #[arg(value_name = "PREFIX", conflicts_with = "prefix")]
        directory: Option<String>,

        /// Print the report as JSON
        #[arg(long)]
        json: bool,
    },
}
