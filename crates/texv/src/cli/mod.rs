mod artifact;
mod init;
mod status;
mod sync;

use clap::{Parser, Subcommand};

use crate::{
    config::{self, Resolved},
    error::ExitError,
    git::Git,
    provider::ProviderKind,
};

use self::{init::Init, status::Status, sync::Sync};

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
  texv sync --push --prefix docs/paper
  texv artifact record paper/figures/loss.pdf --source scripts/plot.py
  texv artifact check"
)]
struct Cli {
    /// Upstream provider (overleaf or git), overriding the config file
    #[arg(long, global = true, value_enum)]
    provider: Option<ProviderKind>,

    /// Overleaf project ID, overriding the config file
    #[arg(long, global = true, conflicts_with_all = ["remote", "url"])]
    project_id: Option<String>,

    /// Existing Git remote name, overriding the config file
    #[arg(long, global = true, conflicts_with_all = ["project_id", "url"])]
    remote: Option<String>,

    /// Git repository URL or local path, overriding the config file
    #[arg(long, global = true, conflicts_with_all = ["project_id", "remote"])]
    url: Option<String>,

    /// Branch in the upstream repository (default: configured branch, or the remote HEAD)
    #[arg(long, global = true)]
    branch: Option<String>,

    /// Project from the config [projects] table
    #[arg(long, global = true, value_name = "NAME")]
    project: Option<String>,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Import an upstream project into a new subtree
    Init(Init),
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
    Sync(Sync),
    /// Report incoming and outgoing subtree changes
    Status(Status),
    /// Track and verify provenance of generated artifacts in texv.lock
    Artifact(artifact::Artifact),
}

pub(crate) fn run() -> Result<(), ExitError> {
    let cli = Cli::parse();
    let git = Git::discover()?;
    match &cli.command {
        Command::Init(command) => {
            let resolved = cli.resolve(&git, command.prefix())?;
            command.run(git, &resolved)
        }
        Command::Sync(command) => {
            let resolved = cli.resolve(&git, command.prefix())?;
            command.run(git, &resolved)
        }
        Command::Status(command) => {
            let resolved = cli.resolve(&git, command.prefix())?;
            command.run(git, &resolved)
        }
        Command::Artifact(command) => command.run(&git, &cli),
    }
}

impl Cli {
    fn resolve(&self, git: &Git, prefix: Option<&str>) -> anyhow::Result<Resolved> {
        config::resolve(
            git.root(),
            config::Overrides {
                provider: self.provider,
                project: self.project.as_deref(),
                project_id: self.project_id.as_deref(),
                remote: self.remote.as_deref(),
                url: self.url.as_deref(),
                branch: self.branch.as_deref(),
                prefix,
            },
        )
    }
}
