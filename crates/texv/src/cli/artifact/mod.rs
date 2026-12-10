mod check;
mod record;
mod remove;
mod run;

use anyhow::{Context, Result, ensure};
use clap::{Args, Subcommand};
use std::{
    collections::HashSet,
    env,
    path::{Path, PathBuf},
};

use crate::{
    artifact::{
        ArtifactEntry, SourceEntry, hash_file_sha256, lockfile_repo_path, now_utc,
        resolve_source_path,
    },
    config,
    error::ExitError,
    git::Git,
};

use self::{check::Check, record::Record, remove::Remove, run::Run};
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
    /// Check recorded artifacts for staleness, drift, dirty builds, or missing files
    Check(Check),
    /// Remove artifact entries from texv.lock
    Remove(Remove),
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
        };
        let prefix = config::resolve_prefix(git.root(), project, prefix_override)?;
        let cwd = env::current_dir().context("could not determine current working directory")?;
        match &self.command {
            Command::Record(command) => command.run(git, &cwd, project, &prefix)?,
            Command::Run(command) => command.run(git, &cwd, project, &prefix)?,
            Command::Check(command) => command.run(git, &prefix)?,
            Command::Remove(command) => command.run(git, &cwd, &prefix)?,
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

fn resolve_unique_sources(
    root: &Path,
    cwd: &Path,
    sources: &[PathBuf],
) -> Result<Vec<(String, PathBuf)>> {
    let mut resolved = Vec::with_capacity(sources.len());
    let mut seen = HashSet::new();
    for source in sources {
        let (rel, full) = resolve_source_path(root, cwd, source)?;
        if seen.insert(rel.clone()) {
            resolved.push((rel, full));
        }
    }
    Ok(resolved)
}

fn stamp_artifacts(
    git: &Git,
    prefix: &str,
    artifacts: &[(String, PathBuf)],
    sources: &[(String, PathBuf)],
    command: Option<&str>,
    note: Option<&str>,
) -> Result<Vec<ArtifactEntry>> {
    let git_rev = git.head_oid()?;
    let generated_at = now_utc()?;
    let mut excluded_repo_paths: HashSet<String> = artifacts
        .iter()
        .map(|(rel, _)| format!("{prefix}/{rel}"))
        .collect();
    excluded_repo_paths.insert(lockfile_repo_path(prefix));
    let source_repo_paths: Vec<String> = sources.iter().map(|(rel, _)| rel.clone()).collect();
    let dirty = git.workspace_dirty_for_artifacts(&excluded_repo_paths, &source_repo_paths)?;

    let mut source_entries = Vec::with_capacity(sources.len());
    for (rel, full) in sources {
        source_entries.push(SourceEntry {
            path: rel.clone(),
            sha256: hash_file_sha256(full)?,
        });
    }

    let mut entries = Vec::with_capacity(artifacts.len());
    for (rel, full) in artifacts {
        entries.push(ArtifactEntry {
            path: rel.clone(),
            sha256: hash_file_sha256(full)?,
            git_rev: git_rev.clone(),
            dirty,
            generated_at,
            command: command.map(str::to_owned),
            note: note.map(str::to_owned),
            sources: source_entries.clone(),
        });
    }
    Ok(entries)
}
