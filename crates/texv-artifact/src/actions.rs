use std::{
    collections::HashSet,
    fmt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, bail, ensure};

use crate::{
    ArtifactEntry, ArtifactStore, Lockfile, SourceEntry, artifact_repo_path, git, hash_file_sha256,
    now_utc, resolve_artifact_path, resolve_remove_key, resolve_source_path, upsert_entries,
    validate_proposed_dependencies,
};

/// Shared inputs for recording artifacts with or without running a command.
#[derive(Clone, Copy, Debug, Default)]
pub struct RecordOptions<'a> {
    pub sources: &'a [PathBuf],
    pub note: Option<&'a str>,
    /// Allow an empty source list to replace a previously recorded source list.
    pub drop_existing_sources: bool,
}

/// A recording would discard existing sources without explicit permission.
#[derive(Debug)]
pub struct ExistingSources {
    /// Artifact path relative to the store's prefix.
    pub path: String,
    /// Existing source paths relative to the worktree root.
    pub sources: Vec<String>,
}

impl fmt::Display for ExistingSources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "artifact '{}' already tracks sources", self.path)
    }
}

impl std::error::Error for ExistingSources {}

impl ArtifactStore<'_> {
    /// Record the hashes and provenance of existing output files.
    ///
    /// Relative input paths resolve from `cwd`. Returns the output paths
    /// relative to the store's prefix in the order supplied.
    ///
    /// # Errors
    ///
    /// Returns an error if files or Git metadata cannot be read, dependencies
    /// form a cycle, or the lockfile cannot be written. An existing source list
    /// that would be discarded produces an [`ExistingSources`] error.
    pub fn record(
        &self,
        cwd: &Path,
        outputs: &[PathBuf],
        options: RecordOptions<'_>,
        command: Option<&str>,
    ) -> Result<Vec<String>> {
        let outputs = self.resolve_outputs(cwd, outputs, true)?;
        let sources = resolve_unique_sources(self.root, cwd, options.sources)?;
        let mut lockfile = self.load()?.unwrap_or_else(Lockfile::empty);
        let keys = self.validate_recording(&lockfile, &outputs, &sources, options)?;
        let entries = self.stamp(&outputs, &sources, command, options.note)?;
        upsert_entries(&mut lockfile, entries);
        self.save(&lockfile)?;
        Ok(keys)
    }

    /// Execute a program in `cwd` and record its outputs after it succeeds.
    ///
    /// The first command element is the executable and the rest are its
    /// arguments. Relative input paths resolve from `cwd`. Returns the output
    /// paths relative to the store's prefix.
    ///
    /// # Errors
    ///
    /// Returns an error if the command fails or its outputs cannot be recorded.
    /// Proposed dependency cycles and [`ExistingSources`] errors are checked
    /// before starting the command.
    pub fn run(
        &self,
        cwd: &Path,
        outputs: &[PathBuf],
        options: RecordOptions<'_>,
        command: &[String],
    ) -> Result<Vec<String>> {
        let prospective_outputs = self.resolve_outputs(cwd, outputs, false)?;
        let sources = resolve_unique_sources(self.root, cwd, options.sources)?;
        let mut lockfile = self.load()?.unwrap_or_else(Lockfile::empty);
        let keys = self.validate_recording(&lockfile, &prospective_outputs, &sources, options)?;

        let (program, args) = command.split_first().context("command must not be empty")?;
        let status = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .status()
            .with_context(|| format!("could not run '{program}'"))?;
        ensure!(status.success(), "command '{program}' failed ({status})");

        let verified_outputs = self.resolve_outputs(cwd, outputs, true)?;
        let formatted_cmd = command
            .iter()
            .map(|part| shell_word(part))
            .collect::<Vec<_>>()
            .join(" ");
        let entries = self.stamp(
            &verified_outputs,
            &sources,
            Some(&formatted_cmd),
            options.note,
        )?;
        upsert_entries(&mut lockfile, entries);
        self.save(&lockfile)?;
        Ok(keys)
    }

    /// Remove selected entries and optionally prune entries for missing files.
    ///
    /// Returns removed paths relative to the store's prefix. When only pruning,
    /// returns `None` if there is no lockfile.
    ///
    /// # Errors
    ///
    /// Returns an error if no paths or prune operation were requested, a path
    /// is unrecorded, or the lockfile cannot be read or written.
    pub fn remove(
        &self,
        cwd: &Path,
        paths: &[PathBuf],
        prune: bool,
    ) -> Result<Option<Vec<String>>> {
        ensure!(
            !paths.is_empty() || prune,
            "pass at least one artifact path or enable pruning"
        );
        let Some(mut lockfile) = self.load()? else {
            if paths.is_empty() && prune {
                return Ok(None);
            }
            bail!("no lockfile found at {}", self.lockfile_path());
        };
        let mut removed = Vec::new();
        for path in paths {
            let key = resolve_remove_key(self.root, cwd, self.prefix, path, &lockfile)?;
            let before = lockfile.artifact.len();
            lockfile.artifact.retain(|entry| entry.path != key);
            ensure!(
                lockfile.artifact.len() < before,
                "artifact '{key}' is not recorded in {}",
                self.lockfile_path()
            );
            removed.push(key);
        }
        if prune {
            lockfile.artifact.retain(|entry| {
                let exists = self.root.join(self.prefix).join(&entry.path).is_file();
                if !exists {
                    removed.push(entry.path.clone());
                }
                exists
            });
        }
        self.save(&lockfile)?;
        Ok(Some(removed))
    }

    fn resolve_outputs(
        &self,
        cwd: &Path,
        outputs: &[PathBuf],
        must_exist: bool,
    ) -> Result<Vec<(String, PathBuf)>> {
        ensure!(!outputs.is_empty(), "at least one output path is required");
        let mut resolved = Vec::with_capacity(outputs.len());
        let mut seen = HashSet::new();
        for path in outputs {
            let (rel, full) = resolve_artifact_path(
                self.root,
                cwd,
                self.prefix,
                path,
                must_exist,
                self.lockfile_name,
            )?;
            if seen.insert(rel.clone()) {
                resolved.push((rel, full));
            }
        }
        Ok(resolved)
    }

    fn validate_recording(
        &self,
        lockfile: &Lockfile,
        outputs: &[(String, PathBuf)],
        sources: &[(String, PathBuf)],
        options: RecordOptions<'_>,
    ) -> Result<Vec<String>> {
        let output_keys: Vec<_> = outputs.iter().map(|(rel, _)| rel.clone()).collect();
        let source_keys: Vec<_> = sources.iter().map(|(rel, _)| rel.clone()).collect();
        if sources.is_empty() && !options.drop_existing_sources {
            check_existing_sources(lockfile, &output_keys)?;
        }
        validate_proposed_dependencies(self.prefix, lockfile, &output_keys, &source_keys)?;
        Ok(output_keys)
    }

    fn stamp(
        &self,
        outputs: &[(String, PathBuf)],
        sources: &[(String, PathBuf)],
        command: Option<&str>,
        note: Option<&str>,
    ) -> Result<Vec<ArtifactEntry>> {
        let git_rev = git::head_oid(self.root)?;
        let generated_at = now_utc()?;
        let mut excluded_repo_paths: HashSet<String> = outputs
            .iter()
            .map(|(rel, _)| artifact_repo_path(self.prefix, rel))
            .collect();
        excluded_repo_paths.insert(self.lockfile_path());
        let source_repo_paths: Vec<String> = sources.iter().map(|(rel, _)| rel.clone()).collect();
        let dirty = git::workspace_dirty(self.root, &excluded_repo_paths, &source_repo_paths)?;

        let mut source_entries = Vec::with_capacity(sources.len());
        for (rel, full) in sources {
            source_entries.push(SourceEntry {
                path: rel.clone(),
                sha256: hash_file_sha256(full)?,
            });
        }

        let mut entries = Vec::with_capacity(outputs.len());
        for (rel, full) in outputs {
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
}

fn check_existing_sources(lockfile: &Lockfile, outputs: &[String]) -> Result<()> {
    for path in outputs {
        let Some(existing) = lockfile.artifact.iter().find(|entry| &entry.path == path) else {
            continue;
        };
        if !existing.sources.is_empty() {
            return Err(ExistingSources {
                path: path.clone(),
                sources: existing
                    .sources
                    .iter()
                    .map(|source| source.path.clone())
                    .collect(),
            }
            .into());
        }
    }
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

fn shell_word(value: &str) -> String {
    if value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/' | b',')
    }) {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}
