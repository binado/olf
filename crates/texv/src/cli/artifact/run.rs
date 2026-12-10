use super::{resolve_unique_sources, stamp_artifacts};
use crate::{
    artifact::{
        Lockfile, RerecordAction, check_rerecord_guard, load_lockfile, resolve_artifact_path,
        save_lockfile, upsert_entries, validate_proposed_dependencies,
    },
    git::Git,
    shell::shell_word,
};
use anyhow::{Context, Result, ensure};
use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(clap::Args)]
pub(super) struct Run {
    /// Output artifact file paths under the subtree
    #[arg(long = "out", required = true, value_name = "PATH")]
    outs: Vec<PathBuf>,

    /// Subtree path relative to the repository root (default: configured prefix, or paper)
    #[arg(long, value_name = "PREFIX")]
    prefix: Option<String>,

    /// Input source files (relative to working directory or repo root)
    #[arg(long = "source", value_name = "PATH")]
    sources: Vec<PathBuf>,

    /// Optional note describing the artifacts
    #[arg(long, value_name = "TEXT")]
    note: Option<String>,

    /// Drop previously recorded sources when re-running without --source
    #[arg(long, conflicts_with = "sources")]
    force: bool,

    /// Command and arguments to execute
    #[arg(last = true, required = true, value_name = "COMMAND")]
    cmd: Vec<String>,
}

impl Run {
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
            outs,
            sources,
            note,
            force,
            cmd: command,
            ..
        } = self;
        let (note, force) = (note.as_deref(), *force);
        if let Some(text) = note {
            ensure!(!text.trim().is_empty(), "--note must not be empty");
        }
        let mut resolved_outs = Vec::with_capacity(outs.len());
        let mut seen_outs = HashSet::new();
        for out in outs {
            let (rel, full) = resolve_artifact_path(git.root(), cwd, prefix, out, false)?;
            if seen_outs.insert(rel.clone()) {
                resolved_outs.push((rel, full));
            }
        }
        let resolved_sources = resolve_unique_sources(git.root(), cwd, sources)?;
        let mut lockfile = load_lockfile(git.root(), prefix)?.unwrap_or_else(Lockfile::empty);
        let out_keys: Vec<String> = resolved_outs.iter().map(|(rel, _)| rel.clone()).collect();
        let source_keys: Vec<String> = resolved_sources
            .iter()
            .map(|(rel, _)| rel.clone())
            .collect();
        check_rerecord_guard(
            Some(&lockfile),
            &out_keys,
            !resolved_sources.is_empty(),
            force,
            project,
            prefix,
            &RerecordAction::Run { note, cmd: command },
        )?;
        validate_proposed_dependencies(prefix, &lockfile, &out_keys, &source_keys)?;

        let (program, args) = command.split_first().context("command must not be empty")?;
        let status = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .status()
            .with_context(|| format!("could not run '{program}'"))?;
        ensure!(status.success(), "command '{program}' failed ({status})");

        let mut verified_outs = Vec::with_capacity(outs.len());
        let mut seen_verified = HashSet::new();
        for out in outs {
            let (rel, full) = resolve_artifact_path(git.root(), cwd, prefix, out, true)?;
            if seen_verified.insert(rel.clone()) {
                verified_outs.push((rel, full));
            }
        }
        let formatted_cmd = command
            .iter()
            .map(|part| shell_word(part))
            .collect::<Vec<_>>()
            .join(" ");
        let entries = stamp_artifacts(
            git,
            prefix,
            &verified_outs,
            &resolved_sources,
            Some(&formatted_cmd),
            note,
        )?;
        upsert_entries(&mut lockfile, entries);
        save_lockfile(git.root(), prefix, &lockfile)?;
        for key in out_keys {
            println!("recorded {prefix}/{key}");
        }
        Ok(())
    }
}
