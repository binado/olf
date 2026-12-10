mod check;
mod migrate;
mod record;
mod remove;
mod run;

use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use std::env;

use crate::{artifact::Artifacts, config, error::ExitError, git::Git};

use self::{check::Check, migrate::Migrate, record::Record, remove::Remove, run::Run};
use super::Cli;

#[derive(Args)]
pub(super) struct Artifact {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Record provenance for existing artifact files under the subtree
    Record(Record),
    /// Run a command and record its output artifacts in texv.lock
    Run(Run),
    /// Check recorded artifacts for staleness, drift, taint from dirty builds, or missing files
    Check(Check),
    /// Remove artifact entries from texv.lock
    Remove(Remove),
    /// Convert a texv.lock written by texv 0.4 or earlier to the current format
    Migrate(Migrate),
}

impl Artifact {
    pub(super) fn run(&self, git: &Git, cli: &Cli) -> Result<(), ExitError> {
        reject_upstream_flags(cli)?;
        let project = cli.project.as_deref();
        let prefix_override = match &self.command {
            Command::Record(command) => command.prefix(),
            Command::Run(command) => command.prefix(),
            Command::Check(command) => command.prefix(),
            Command::Remove(command) => command.prefix(),
            Command::Migrate(command) => command.prefix(),
        };
        let prefix = config::resolve_prefix(git.root(), project, prefix_override)?;
        let cwd = env::current_dir().context("could not determine current working directory")?;
        let artifacts = Artifacts::new(git.root(), &prefix)?;
        match &self.command {
            Command::Record(command) => command.run(&artifacts, &cwd, project, &prefix)?,
            Command::Run(command) => command.run(&artifacts, &cwd, project, &prefix)?,
            Command::Check(command) => command.run(&artifacts)?,
            Command::Remove(command) => command.run(&artifacts, &cwd)?,
            Command::Migrate(_) => Migrate::run(&artifacts)?,
        }
        Ok(())
    }
}

fn reject_upstream_flags(cli: &Cli) -> Result<()> {
    ensure!(
        cli.provider.is_none()
            && cli.project_id.is_none()
            && cli.remote.is_none()
            && cli.url.is_none()
            && cli.branch.is_none(),
        "upstream flags (--provider, --project-id, --remote, --url, --branch) cannot be used with `texv artifact`"
    );
    Ok(())
}
