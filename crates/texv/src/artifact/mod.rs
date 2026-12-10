//! Artifact provenance in `<prefix>/texv.lock`, stored with selo.
//!
//! selo's root is the worktree root, so lockfile keys and sources are
//! repository-relative. Outputs must live under the subtree prefix and are
//! shown relative to it.

mod git;
mod legacy;
mod paths;
mod report;
#[cfg(test)]
mod tests;

use std::{
    collections::HashSet,
    fmt,
    path::{Path, PathBuf},
    process::Command,
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use selo::{Lockfile, Meta, Record, RecordError, RelPath, Store};
use serde::{Deserialize, Serialize};

use crate::shell::shell_word;

use self::paths::Resolver;
pub(crate) use self::{
    legacy::Migration,
    paths::ArtifactPath,
    report::{Report, Summary, counts_line, issue_summary, report_json, report_text},
};

const LOCKFILE_NAME: &str = "texv.lock";
const LOCKFILE_HEADER: &str = "Managed by texv; do not edit by hand.";

/// texv's metadata for each lockfile entry. An artifact built from a dirty
/// worktree is tainted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TexvMeta {
    pub(crate) git_rev: GitRev,
    pub(crate) dirty: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
}

impl Meta for TexvMeta {
    fn tainted(&self) -> bool {
        self.dirty
    }
}

/// A full hexadecimal Git object ID (SHA-1 or SHA-256).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub(crate) struct GitRev(String);

impl TryFrom<String> for GitRev {
    type Error = String;

    fn try_from(value: String) -> Result<Self, String> {
        if matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            Ok(Self(value))
        } else {
            Err(format!("invalid git_rev '{value}'"))
        }
    }
}

impl From<GitRev> for String {
    fn from(rev: GitRev) -> Self {
        rev.0
    }
}

impl fmt::Display for GitRev {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Shared inputs for recording artifacts with or without running a command.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct RecordOptions<'a> {
    pub(crate) sources: &'a [PathBuf],
    pub(crate) note: Option<&'a str>,
    /// Allow an empty source list to replace a previously recorded one.
    pub(crate) drop_existing_sources: bool,
}

/// A recording would discard existing sources without explicit permission.
#[derive(Debug)]
pub(crate) struct ExistingSources {
    /// Artifact path relative to the subtree.
    pub(crate) path: String,
    /// Existing source paths relative to the worktree root.
    pub(crate) sources: Vec<String>,
}

impl fmt::Display for ExistingSources {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "artifact '{}' already tracks sources", self.path)
    }
}

impl std::error::Error for ExistingSources {}

/// The artifact lockfile of one subtree.
pub(crate) struct Artifacts {
    root: PathBuf,
    prefix: RelPath,
    store: Store<TexvMeta>,
}

impl Artifacts {
    /// Use the lockfile at `<prefix>/texv.lock` in the worktree at `root`.
    pub(crate) fn new(root: &Path, prefix: &str) -> Result<Self> {
        let prefix =
            RelPath::new(prefix).with_context(|| format!("invalid subtree path '{prefix}'"))?;
        let lockfile = prefix.join(&RelPath::new(LOCKFILE_NAME)?);
        Ok(Self {
            root: root.to_path_buf(),
            prefix,
            store: Store::new(root, lockfile).with_header(LOCKFILE_HEADER),
        })
    }

    /// The repository-relative lockfile path.
    pub(crate) fn lockfile(&self) -> &RelPath {
        self.store.lockfile()
    }

    /// Read and validate the lockfile, if present. A lockfile in the legacy
    /// format is an error that points at `texv artifact migrate`.
    fn load(&self) -> Result<Option<Lockfile<TexvMeta>>> {
        let lockfile = match self.store.load() {
            Ok(Some(lockfile)) => lockfile,
            Ok(None) => return Ok(None),
            Err(error) if legacy::is_legacy(&error) => bail!(
                "{} uses the lockfile format of texv 0.4 and earlier; run `texv artifact migrate` to convert it",
                self.lockfile()
            ),
            Err(error) => return Err(error.into()),
        };
        self.ensure_in_subtree(&lockfile)?;
        Ok(Some(lockfile))
    }

    /// Refuse a lockfile with an output outside the subtree.
    fn ensure_in_subtree(&self, lockfile: &Lockfile<TexvMeta>) -> Result<()> {
        for output in lockfile.entries().keys() {
            ensure!(
                output.strip_prefix(&self.prefix).is_some(),
                "invalid {}: artifact '{output}' is outside subtree '{}'",
                self.lockfile(),
                self.prefix
            );
        }
        Ok(())
    }

    /// Check the artifacts and their sources. Returns `None` without a lockfile.
    pub(crate) fn check(&self) -> Result<Option<Report>> {
        let Some(lockfile) = self.load()? else {
            return Ok(None);
        };
        let report = self.store.check_lockfile(lockfile, |_| None)?;
        Ok(Some(Report::new(&self.prefix, self.lockfile(), report)))
    }

    /// A report for a missing lockfile.
    pub(crate) fn empty_report(&self) -> Report {
        Report::empty(&self.prefix, self.lockfile())
    }

    fn resolver<'a>(&'a self, cwd: &Path) -> Result<Resolver<'a>> {
        Resolver::new(&self.root, cwd, &self.prefix, self.lockfile())
    }

    /// Record existing output files. Relative paths resolve from `cwd`.
    /// Returns the outputs in the order given.
    pub(crate) fn record(
        &self,
        cwd: &Path,
        outputs: &[PathBuf],
        options: RecordOptions<'_>,
        command: Option<&str>,
    ) -> Result<Vec<ArtifactPath>> {
        let resolver = self.resolver(cwd)?;
        let outputs = resolver.outputs(outputs, true)?;
        let sources = resolver.sources(options.sources)?;
        self.validate_recording(&outputs, &sources, options)?;
        self.stamp(&outputs, &sources, command, options)?;
        Ok(outputs)
    }

    /// Execute a program in `cwd` and record its outputs after it succeeds.
    /// Cycles and discarded sources are refused before the program starts.
    pub(crate) fn run(
        &self,
        cwd: &Path,
        outputs: &[PathBuf],
        options: RecordOptions<'_>,
        command: &[String],
    ) -> Result<Vec<ArtifactPath>> {
        let resolver = self.resolver(cwd)?;
        let prospective = resolver.outputs(outputs, false)?;
        let sources = resolver.sources(options.sources)?;
        self.validate_recording(&prospective, &sources, options)?;

        let (program, args) = command.split_first().context("command must not be empty")?;
        let status = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .status()
            .with_context(|| format!("could not run '{program}'"))?;
        ensure!(status.success(), "command '{program}' failed ({status})");

        let outputs = resolver.outputs(outputs, true)?;
        let formatted = command
            .iter()
            .map(|part| shell_word(part))
            .collect::<Vec<_>>()
            .join(" ");
        self.stamp(&outputs, &sources, Some(&formatted), options)?;
        Ok(outputs)
    }

    /// Refuse a recording that would make the provenance graph cyclic or
    /// silently drop recorded sources, before any output is written. Loading
    /// the lockfile also checks that every recorded output is inside the
    /// subtree.
    fn validate_recording(
        &self,
        outputs: &[ArtifactPath],
        sources: &[RelPath],
        options: RecordOptions<'_>,
    ) -> Result<()> {
        let record = Self::prepare(Record::new(()), outputs, sources, options);
        self.load()?
            .unwrap_or_default()
            .check_record(&record)
            .map_err(|error| self.record_error(error))
    }

    /// Fill in a record's paths. Without sources, existing ones are kept
    /// unless the caller allows dropping them.
    fn prepare<M>(
        mut record: Record<M>,
        outputs: &[ArtifactPath],
        sources: &[RelPath],
        options: RecordOptions<'_>,
    ) -> Record<M> {
        record.outputs = outputs.iter().map(|output| output.repo().clone()).collect();
        record.sources = sources.to_vec();
        if sources.is_empty() && !options.drop_existing_sources {
            record.protect_sources()
        } else {
            record
        }
    }

    fn record_error(&self, error: RecordError) -> anyhow::Error {
        match error {
            RecordError::Cycle(cycle) => match cycle.cycle() {
                [only, _] => anyhow!("artifact '{only}' cannot list itself as a source"),
                paths => anyhow!(
                    "provenance dependency cycle detected: {}",
                    paths
                        .iter()
                        .map(RelPath::as_str)
                        .collect::<Vec<_>>()
                        .join(" -> ")
                ),
            },
            RecordError::DropsSources { output, dropped } => ExistingSources {
                path: output
                    .strip_prefix(&self.prefix)
                    .map_or_else(|| output.to_string(), String::from),
                sources: dropped.into_iter().map(String::from).collect(),
            }
            .into(),
            RecordError::Lockfile(error) if legacy::is_legacy(&error) => anyhow!(
                "{} uses the lockfile format of texv 0.4 and earlier; run `texv artifact migrate` to convert it",
                self.lockfile()
            ),
            error => anyhow::Error::new(error)
                .context(format!("could not record artifacts in {}", self.lockfile())),
        }
    }

    fn stamp(
        &self,
        outputs: &[ArtifactPath],
        sources: &[RelPath],
        command: Option<&str>,
        options: RecordOptions<'_>,
    ) -> Result<()> {
        let git_rev =
            GitRev::try_from(git::head_oid(&self.root)?).map_err(|error| anyhow!(error))?;
        let mut excluded: HashSet<&str> = outputs
            .iter()
            .map(|output| output.repo().as_str())
            .collect();
        excluded.insert(self.lockfile().as_str());
        let source_set: HashSet<&str> = sources.iter().map(RelPath::as_str).collect();
        let dirty = git::workspace_dirty(&self.root, &excluded, &source_set)?;

        let record = Record::new(TexvMeta {
            git_rev,
            dirty,
            command: command.map(str::to_owned),
            note: options.note.map(str::to_owned),
        });
        let record = Self::prepare(record, outputs, sources, options);
        self.store
            .record(record)
            .map_err(|error| self.record_error(error))
    }

    /// Remove entries and optionally prune those whose files are missing.
    /// Returns the removed outputs, or `None` when only pruning without a
    /// lockfile.
    pub(crate) fn remove(
        &self,
        cwd: &Path,
        paths: &[PathBuf],
        prune: bool,
    ) -> Result<Option<Vec<ArtifactPath>>> {
        ensure!(
            !paths.is_empty() || prune,
            "pass at least one artifact path or enable pruning"
        );
        let Some(lockfile) = self.load()? else {
            if paths.is_empty() {
                return Ok(None);
            }
            bail!("no lockfile found at {}", self.lockfile());
        };
        let resolver = self.resolver(cwd)?;
        let mut keys = Vec::with_capacity(paths.len());
        for path in paths {
            let key =
                resolver.recorded_output(path, |repo| lockfile.get(repo.as_str()).is_some())?;
            ensure!(
                lockfile.get(key.repo().as_str()).is_some(),
                "artifact '{}' is not recorded in {}",
                key.local(),
                self.lockfile()
            );
            keys.push(key.repo().clone());
        }
        let removed = self.store.remove(&keys, prune)?;
        Ok(Some(
            removed
                .into_iter()
                .filter_map(|repo| ArtifactPath::new(&self.prefix, repo))
                .collect(),
        ))
    }
}

pub(crate) enum RerecordAction<'a> {
    Record {
        command: Option<&'a str>,
        note: Option<&'a str>,
    },
    Run {
        note: Option<&'a str>,
        cmd: &'a [String],
    },
}

pub(crate) fn rerecord_error(
    error: anyhow::Error,
    project: Option<&str>,
    prefix: &str,
    action: &RerecordAction<'_>,
) -> anyhow::Error {
    let Some(existing) = error.downcast_ref::<ExistingSources>() else {
        return error;
    };
    let count = existing.sources.len();
    let noun = if count == 1 { "source" } else { "sources" };
    let suggested = format_rerecord_suggestion(project, prefix, existing, action);
    anyhow!(
        "artifact '{}' already tracks {count} {noun}; pass --source to update them or --force to drop them\nhint: re-record with the existing sources:\n  {suggested}",
        existing.path
    )
}

fn format_rerecord_suggestion(
    project: Option<&str>,
    prefix: &str,
    existing: &ExistingSources,
    action: &RerecordAction<'_>,
) -> String {
    let mut parts = Vec::new();
    parts.push("texv".to_owned());
    if let Some(project) = project {
        parts.push("--project".to_owned());
        parts.push(shell_word(project));
    }
    parts.push("artifact".to_owned());
    match action {
        RerecordAction::Record { command, note } => {
            parts.push("record".to_owned());
            if prefix != "paper" {
                parts.push("--prefix".to_owned());
                parts.push(shell_word(prefix));
            }
            parts.push(shell_word(&format!("{prefix}/{}", existing.path)));
            for source in &existing.sources {
                parts.push("--source".to_owned());
                parts.push(shell_word(source));
            }
            if let Some(command) = command {
                parts.push("--command".to_owned());
                parts.push(shell_word(command));
            }
            if let Some(note) = note {
                parts.push("--note".to_owned());
                parts.push(shell_word(note));
            }
        }
        RerecordAction::Run { note, cmd } => {
            parts.push("run".to_owned());
            if prefix != "paper" {
                parts.push("--prefix".to_owned());
                parts.push(shell_word(prefix));
            }
            parts.push("--out".to_owned());
            parts.push(shell_word(&format!("{prefix}/{}", existing.path)));
            for source in &existing.sources {
                parts.push("--source".to_owned());
                parts.push(shell_word(source));
            }
            if let Some(note) = note {
                parts.push("--note".to_owned());
                parts.push(shell_word(note));
            }
            parts.push("--".to_owned());
            for arg in *cmd {
                parts.push(shell_word(arg));
            }
        }
    }
    parts.join(" ")
}
