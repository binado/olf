use super::{resolve_unique_sources, stamp_artifacts};
use crate::{
    artifact::{
        Lockfile, RerecordAction, check_rerecord_guard, load_lockfile, resolve_artifact_path,
        save_lockfile, upsert_entries, validate_proposed_dependencies,
    },
    git::Git,
};
use anyhow::{Result, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub(super) struct Record {
    /// Artifact file paths under the subtree
    #[arg(required = true, value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// Subtree path relative to the repository root (default: configured prefix, or paper)
    #[arg(long, value_name = "PREFIX")]
    prefix: Option<String>,

    /// Input source files (relative to working directory or repo root)
    #[arg(long = "source", value_name = "PATH")]
    sources: Vec<PathBuf>,

    /// Command that produced the artifacts
    #[arg(long, value_name = "COMMAND")]
    command: Option<String>,

    /// Optional note describing the artifacts
    #[arg(long, value_name = "TEXT")]
    note: Option<String>,

    /// Drop previously recorded sources when re-recording without --source
    #[arg(long, conflicts_with = "sources")]
    force: bool,
}

impl Record {
    pub(super) fn prefix(&self) -> Option<&str> {
        self.prefix.as_deref()
    }

    pub(super) fn run(
        &self,
        git: &Git,
        cwd: &Path,
        project: Option<&str>,
        prefix: &str,
    ) -> Result<()> {
        let Self {
            paths,
            sources,
            command,
            note,
            force,
            ..
        } = self;
        let (command, note, force) = (command.as_deref(), note.as_deref(), *force);
        if let Some(text) = command {
            ensure!(!text.trim().is_empty(), "--command must not be empty");
        }
        if let Some(text) = note {
            ensure!(!text.trim().is_empty(), "--note must not be empty");
        }
        let mut resolved_artifacts = Vec::with_capacity(paths.len());
        let mut seen_artifacts = HashSet::new();
        for path in paths {
            let (rel, full) = resolve_artifact_path(git.root(), cwd, prefix, path, true)?;
            if seen_artifacts.insert(rel.clone()) {
                resolved_artifacts.push((rel, full));
            }
        }
        let resolved_sources = resolve_unique_sources(git.root(), cwd, sources)?;
        let mut lockfile = load_lockfile(git.root(), prefix)?.unwrap_or_else(Lockfile::empty);
        let artifact_keys: Vec<String> = resolved_artifacts
            .iter()
            .map(|(rel, _)| rel.clone())
            .collect();
        let source_keys: Vec<String> = resolved_sources
            .iter()
            .map(|(rel, _)| rel.clone())
            .collect();
        check_rerecord_guard(
            Some(&lockfile),
            &artifact_keys,
            !resolved_sources.is_empty(),
            force,
            project,
            prefix,
            &RerecordAction::Record { command, note },
        )?;
        validate_proposed_dependencies(prefix, &lockfile, &artifact_keys, &source_keys)?;
        let entries = stamp_artifacts(
            git,
            prefix,
            &resolved_artifacts,
            &resolved_sources,
            command,
            note,
        )?;
        upsert_entries(&mut lockfile, entries);
        save_lockfile(git.root(), prefix, &lockfile)?;
        for key in artifact_keys {
            println!("recorded {prefix}/{key}");
        }
        Ok(())
    }
}
