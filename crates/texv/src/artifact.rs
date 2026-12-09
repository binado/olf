use std::{
    collections::HashSet,
    fmt::{self, Write as _},
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use toml_edit::{ArrayOfTables, DocumentMut, Item, Table};

use crate::{message::is_oid, shell_word};

pub(crate) const LOCKFILE_NAME: &str = "texv.lock";
const LOCKFILE_VERSION: u32 = 1;
const LOCKFILE_HEADER: &str = "# Managed by texv; do not edit by hand.\n";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Lockfile {
    pub(crate) version: u32,
    #[serde(default)]
    pub(crate) artifact: Vec<ArtifactEntry>,
}

impl Lockfile {
    pub(crate) fn empty() -> Self {
        Self {
            version: LOCKFILE_VERSION,
            artifact: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ArtifactEntry {
    pub(crate) path: String,
    pub(crate) sha256: String,
    pub(crate) git_rev: String,
    pub(crate) dirty: bool,
    pub(crate) generated_at: Timestamp,
    pub(crate) command: Option<String>,
    pub(crate) note: Option<String>,
    #[serde(default)]
    pub(crate) sources: Vec<SourceEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourceEntry {
    pub(crate) path: String,
    pub(crate) sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum ArtifactStatus {
    Fresh,
    Stale,
    Drifted,
    Dirty,
    Missing,
}

impl ArtifactStatus {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Stale => "stale",
            Self::Drifted => "drifted",
            Self::Dirty => "dirty",
            Self::Missing => "missing",
        }
    }
}

impl fmt::Display for ArtifactStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SourceChangeReason {
    Modified,
    Missing,
}

impl SourceChangeReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Modified => "modified",
            Self::Missing => "missing",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct SourceChange {
    pub(crate) path: String,
    pub(crate) reason: SourceChangeReason,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ArtifactCheckEntry {
    pub(crate) path: String,
    pub(crate) status: ArtifactStatus,
    pub(crate) sha256: String,
    pub(crate) git_rev: String,
    pub(crate) dirty: bool,
    pub(crate) generated_at: Timestamp,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) changed_sources: Vec<SourceChange>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ArtifactIssue {
    pub(crate) path: String,
    pub(crate) status: ArtifactStatus,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ArtifactSummary {
    pub(crate) total: usize,
    pub(crate) fresh: usize,
    pub(crate) stale: usize,
    pub(crate) drifted: usize,
    pub(crate) dirty: usize,
    pub(crate) missing: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) issues: Vec<ArtifactIssue>,
}

impl ArtifactSummary {
    pub(crate) fn counts_line(&self) -> String {
        format!(
            "{} total ({} fresh, {} stale, {} drifted, {} dirty, {} missing)",
            self.total, self.fresh, self.stale, self.drifted, self.dirty, self.missing
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct ArtifactReport {
    pub(crate) prefix: String,
    pub(crate) lockfile: String,
    pub(crate) total: usize,
    pub(crate) fresh: usize,
    pub(crate) stale: usize,
    pub(crate) drifted: usize,
    pub(crate) dirty: usize,
    pub(crate) missing: usize,
    pub(crate) entries: Vec<ArtifactCheckEntry>,
}

impl ArtifactReport {
    pub(crate) fn empty(prefix: &str) -> Self {
        Self {
            prefix: prefix.to_owned(),
            lockfile: lockfile_repo_path(prefix),
            total: 0,
            fresh: 0,
            stale: 0,
            drifted: 0,
            dirty: 0,
            missing: 0,
            entries: Vec::new(),
        }
    }

    pub(crate) fn has_issues(&self) -> bool {
        self.total != self.fresh
    }

    pub(crate) fn issue_summary(&self) -> String {
        let mut parts = Vec::new();
        if self.stale > 0 {
            parts.push(format!("{} stale", self.stale));
        }
        if self.drifted > 0 {
            parts.push(format!("{} drifted", self.drifted));
        }
        if self.dirty > 0 {
            parts.push(format!("{} dirty", self.dirty));
        }
        if self.missing > 0 {
            parts.push(format!("{} missing", self.missing));
        }
        parts.join(", ")
    }

    pub(crate) fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).context("could not format artifact report JSON")
    }

    pub(crate) fn to_text(&self) -> String {
        let mut out = String::new();
        let _ = writeln!(out, "lockfile: {}", self.lockfile);
        let _ = writeln!(out, "summary: {}", self.summary().counts_line());
        for entry in &self.entries {
            let short_rev = &entry.git_rev[..entry.git_rev.len().min(7)];
            let _ = write!(
                out,
                "{}\t{} (rev {}, at {}",
                entry.status, entry.path, short_rev, entry.generated_at
            );
            if entry.dirty {
                out.push_str(", dirty-built");
            }
            out.push(')');
            if !entry.changed_sources.is_empty() {
                let details: Vec<String> = entry
                    .changed_sources
                    .iter()
                    .map(|change| format!("{} ({})", change.path, change.reason.as_str()))
                    .collect();
                let _ = write!(out, " [sources: {}]", details.join(", "));
            }
            out.push('\n');
        }
        if out.ends_with('\n') {
            out.pop();
        }
        out
    }

    pub(crate) fn summary(&self) -> ArtifactSummary {
        let issues = self
            .entries
            .iter()
            .filter(|entry| entry.status != ArtifactStatus::Fresh)
            .map(|entry| ArtifactIssue {
                path: entry.path.clone(),
                status: entry.status,
            })
            .collect();
        ArtifactSummary {
            total: self.total,
            fresh: self.fresh,
            stale: self.stale,
            drifted: self.drifted,
            dirty: self.dirty,
            missing: self.missing,
            issues,
        }
    }
}

pub(crate) fn lockfile_repo_path(prefix: &str) -> String {
    format!("{prefix}/{LOCKFILE_NAME}")
}

pub(crate) fn lockfile_disk_path(root: &Path, prefix: &str) -> PathBuf {
    root.join(prefix).join(LOCKFILE_NAME)
}

pub(crate) fn now_utc() -> Result<Timestamp> {
    let seconds = Timestamp::now().as_second();
    Timestamp::from_second(seconds).context("could not format current UTC timestamp")
}

pub(crate) fn hash_file_sha256(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("could not open '{}'", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 8192];
    loop {
        let count = file
            .read(&mut buffer)
            .with_context(|| format!("could not read '{}'", path.display()))?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

pub(crate) fn load_lockfile(root: &Path, prefix: &str) -> Result<Option<Lockfile>> {
    let path = lockfile_disk_path(root, prefix);
    let raw = match fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error).with_context(|| format!("could not read {}", path.display()));
        }
    };
    let lockfile: Lockfile =
        toml_edit::de::from_str(&raw).with_context(|| format!("invalid {}", path.display()))?;
    validate_lockfile(&lockfile).with_context(|| format!("invalid {}", path.display()))?;
    Ok(Some(lockfile))
}

pub(crate) fn save_lockfile(root: &Path, prefix: &str, lockfile: &Lockfile) -> Result<()> {
    let mut sorted = lockfile.clone();
    sorted.version = LOCKFILE_VERSION;
    sorted.artifact.sort_by(|a, b| a.path.cmp(&b.path));
    for entry in &mut sorted.artifact {
        entry.sources.sort_by(|a, b| a.path.cmp(&b.path));
        entry.sources.dedup_by(|a, b| a.path == b.path);
    }
    validate_lockfile(&sorted)?;

    let mut doc = DocumentMut::new();
    doc.insert("version", toml_edit::value(i64::from(sorted.version)));

    if !sorted.artifact.is_empty() {
        let mut artifacts = ArrayOfTables::new();
        for entry in &sorted.artifact {
            let mut table = Table::new();
            table.insert("path", toml_edit::value(entry.path.as_str()));
            table.insert("sha256", toml_edit::value(entry.sha256.as_str()));
            table.insert("git_rev", toml_edit::value(entry.git_rev.as_str()));
            table.insert("dirty", toml_edit::value(entry.dirty));
            table.insert(
                "generated_at",
                toml_edit::value(entry.generated_at.to_string()),
            );
            if let Some(command) = &entry.command {
                table.insert("command", toml_edit::value(command.as_str()));
            }
            if let Some(note) = &entry.note {
                table.insert("note", toml_edit::value(note.as_str()));
            }
            if !entry.sources.is_empty() {
                let mut sources = ArrayOfTables::new();
                for source in &entry.sources {
                    let mut source_table = Table::new();
                    source_table.insert("path", toml_edit::value(source.path.as_str()));
                    source_table.insert("sha256", toml_edit::value(source.sha256.as_str()));
                    sources.push(source_table);
                }
                table.insert("sources", Item::ArrayOfTables(sources));
            }
            artifacts.push(table);
        }
        doc.insert("artifact", Item::ArrayOfTables(artifacts));
    }

    let path = lockfile_disk_path(root, prefix);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("could not create '{}'", parent.display()))?;
    }
    let contents = format!("{LOCKFILE_HEADER}{doc}");
    fs::write(&path, contents).with_context(|| format!("could not write {}", path.display()))
}

pub(crate) fn validate_lockfile(lockfile: &Lockfile) -> Result<()> {
    ensure!(
        lockfile.version == LOCKFILE_VERSION,
        "unsupported lockfile version {}; expected {LOCKFILE_VERSION}",
        lockfile.version
    );
    let mut seen_artifacts = HashSet::new();
    for entry in &lockfile.artifact {
        validate_relative_posix_path(&entry.path, "artifact path")?;
        ensure!(
            entry.path != LOCKFILE_NAME,
            "artifact path cannot be '{LOCKFILE_NAME}'"
        );
        ensure!(
            seen_artifacts.insert(entry.path.as_str()),
            "duplicate artifact entry '{}'",
            entry.path
        );
        ensure!(
            is_sha256_hex(&entry.sha256),
            "artifact '{}' has invalid sha256",
            entry.path
        );
        ensure!(
            is_oid(&entry.git_rev),
            "artifact '{}' has invalid git_rev '{}'",
            entry.path,
            entry.git_rev
        );
        let mut seen_sources = HashSet::new();
        for source in &entry.sources {
            validate_relative_posix_path(&source.path, "source path")?;
            ensure!(
                seen_sources.insert(source.path.as_str()),
                "artifact '{}' has duplicate source '{}'",
                entry.path,
                source.path
            );
            ensure!(
                is_sha256_hex(&source.sha256),
                "source '{}' for artifact '{}' has invalid sha256",
                source.path,
                entry.path
            );
        }
    }
    Ok(())
}

fn validate_relative_posix_path(value: &str, label: &str) -> Result<()> {
    ensure!(
        !value.is_empty()
            && !value.starts_with('/')
            && !value.contains('\\')
            && !value.contains(['\n', '\r', '\0']),
        "{label} '{value}' must be a relative POSIX path"
    );
    let valid_components = Path::new(value)
        .components()
        .all(|component| matches!(component, Component::Normal(_)));
    ensure!(
        valid_components,
        "{label} '{value}' must not contain '.' or '..'"
    );
    Ok(())
}

fn is_sha256_hex(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn normalize_lexical(path: &Path) -> Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    bail!("path '{}' escapes the filesystem root", path.display());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

fn canonical_root(root: &Path) -> Result<PathBuf> {
    fs::canonicalize(root).with_context(|| format!("could not resolve '{}'", root.display()))
}

fn canonical_cwd(cwd: &Path) -> Result<PathBuf> {
    fs::canonicalize(cwd)
        .with_context(|| format!("could not resolve working directory '{}'", cwd.display()))
}

fn path_to_posix(path: &Path) -> Result<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let text = part
                    .to_str()
                    .context("paths must be valid UTF-8 for texv.lock")?;
                parts.push(text);
            }
            _ => bail!("expected relative path, found '{}'", path.display()),
        }
    }
    ensure!(!parts.is_empty(), "path must not be empty");
    Ok(parts.join("/"))
}

pub(crate) fn resolve_artifact_path(
    root: &Path,
    cwd: &Path,
    prefix: &str,
    input: &Path,
    must_exist: bool,
) -> Result<(String, PathBuf)> {
    let canon_root = canonical_root(root)?;
    let canon_cwd = canonical_cwd(cwd)?;
    let prefix_root = canon_root.join(prefix);
    let candidate = if input.is_absolute() {
        input.to_path_buf()
    } else {
        canon_cwd.join(input)
    };
    let resolved = if must_exist {
        let meta = fs::metadata(&candidate)
            .with_context(|| format!("artifact '{}' does not exist", input.display()))?;
        ensure!(
            meta.is_file(),
            "artifact '{}' must be a regular file",
            input.display()
        );
        fs::canonicalize(&candidate)
            .with_context(|| format!("could not resolve artifact '{}'", input.display()))?
    } else {
        normalize_lexical(&candidate)?
    };
    let rel = resolved.strip_prefix(&prefix_root).map_err(|_| {
        anyhow::anyhow!(
            "artifact '{}' must live under subtree '{prefix}'",
            input.display()
        )
    })?;
    let rel_posix = path_to_posix(rel)?;
    ensure!(
        rel_posix != LOCKFILE_NAME,
        "cannot track '{LOCKFILE_NAME}' as an artifact"
    );
    Ok((rel_posix, resolved))
}

pub(crate) fn resolve_source_path(
    root: &Path,
    cwd: &Path,
    input: &Path,
) -> Result<(String, PathBuf)> {
    let canon_root = canonical_root(root)?;
    let canon_cwd = canonical_cwd(cwd)?;
    let candidate = if input.is_absolute() {
        input.to_path_buf()
    } else {
        canon_cwd.join(input)
    };
    let meta = fs::metadata(&candidate)
        .with_context(|| format!("source '{}' does not exist", input.display()))?;
    ensure!(
        meta.is_file(),
        "source '{}' must be a regular file",
        input.display()
    );
    let resolved = fs::canonicalize(&candidate)
        .with_context(|| format!("could not resolve source '{}'", input.display()))?;
    let rel = resolved.strip_prefix(&canon_root).map_err(|_| {
        anyhow::anyhow!(
            "source '{}' must live inside the repository root",
            input.display()
        )
    })?;
    let rel_posix = path_to_posix(rel)?;
    ensure!(
        !rel_posix.split('/').any(|part| part == ".git"),
        "source '{}' cannot point inside .git",
        input.display()
    );
    Ok((rel_posix, resolved))
}

pub(crate) fn resolve_remove_key(
    root: &Path,
    cwd: &Path,
    prefix: &str,
    input: &Path,
    lockfile: &Lockfile,
) -> Result<String> {
    if !input.is_absolute() {
        if let Ok(normalized) = normalize_lexical(input) {
            if let Ok(direct) = path_to_posix(&normalized) {
                if lockfile.artifact.iter().any(|entry| entry.path == direct) {
                    return Ok(direct);
                }
            }
        }
    }
    let canon_root = canonical_root(root)?;
    let canon_cwd = canonical_cwd(cwd)?;
    let prefix_root = canon_root.join(prefix);
    let candidate = if input.is_absolute() {
        input.to_path_buf()
    } else {
        canon_cwd.join(input)
    };
    let normalized = normalize_lexical(&candidate)?;
    let rel = normalized.strip_prefix(&prefix_root).map_err(|_| {
        anyhow::anyhow!(
            "artifact '{}' must live under subtree '{prefix}'",
            input.display()
        )
    })?;
    path_to_posix(rel)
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

pub(crate) fn check_rerecord_guard(
    lockfile: Option<&Lockfile>,
    artifact_paths: &[String],
    has_new_sources: bool,
    force: bool,
    project: Option<&str>,
    prefix: &str,
    action: &RerecordAction<'_>,
) -> Result<()> {
    if has_new_sources || force {
        return Ok(());
    }
    let Some(lockfile) = lockfile else {
        return Ok(());
    };
    for path in artifact_paths {
        let Some(existing) = lockfile.artifact.iter().find(|entry| &entry.path == path) else {
            continue;
        };
        if existing.sources.is_empty() {
            continue;
        }
        let count = existing.sources.len();
        let noun = if count == 1 { "source" } else { "sources" };
        let suggested = format_rerecord_suggestion(project, prefix, existing, action);
        bail!(
            "artifact '{}' already tracks {count} {noun}; pass --source to update them or --force to drop them\nhint: re-record with the existing sources:\n  {suggested}",
            existing.path
        );
    }
    Ok(())
}

fn format_rerecord_suggestion(
    project: Option<&str>,
    prefix: &str,
    existing: &ArtifactEntry,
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
                parts.push(shell_word(&source.path));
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
                parts.push(shell_word(&source.path));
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

pub(crate) fn check_artifacts(root: &Path, prefix: &str) -> Result<Option<ArtifactReport>> {
    let Some(lockfile) = load_lockfile(root, prefix)? else {
        return Ok(None);
    };
    let mut entries = Vec::with_capacity(lockfile.artifact.len());
    let mut fresh = 0;
    let mut stale = 0;
    let mut drifted = 0;
    let mut dirty = 0;
    let mut missing = 0;

    for item in lockfile.artifact {
        let entry = evaluate_entry(root, prefix, item)?;
        match entry.status {
            ArtifactStatus::Fresh => fresh += 1,
            ArtifactStatus::Stale => stale += 1,
            ArtifactStatus::Drifted => drifted += 1,
            ArtifactStatus::Dirty => dirty += 1,
            ArtifactStatus::Missing => missing += 1,
        }
        entries.push(entry);
    }

    Ok(Some(ArtifactReport {
        prefix: prefix.to_owned(),
        lockfile: lockfile_repo_path(prefix),
        total: entries.len(),
        fresh,
        stale,
        drifted,
        dirty,
        missing,
        entries,
    }))
}

fn evaluate_entry(root: &Path, prefix: &str, entry: ArtifactEntry) -> Result<ArtifactCheckEntry> {
    let mut changed_sources = Vec::new();
    for source in &entry.sources {
        let source_path = root.join(&source.path);
        match fs::metadata(&source_path) {
            Ok(meta) if meta.is_file() => {
                let current_hash = hash_file_sha256(&source_path)?;
                if current_hash != source.sha256 {
                    changed_sources.push(SourceChange {
                        path: source.path.clone(),
                        reason: SourceChangeReason::Modified,
                    });
                }
            }
            Ok(_) => {
                changed_sources.push(SourceChange {
                    path: source.path.clone(),
                    reason: SourceChangeReason::Missing,
                });
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                changed_sources.push(SourceChange {
                    path: source.path.clone(),
                    reason: SourceChangeReason::Missing,
                });
            }
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not inspect source '{}'", source.path));
            }
        }
    }

    let artifact_path = root.join(prefix).join(&entry.path);
    let status = match fs::metadata(&artifact_path) {
        Ok(meta) if meta.is_file() => {
            let current_hash = hash_file_sha256(&artifact_path)?;
            if current_hash != entry.sha256 {
                ArtifactStatus::Drifted
            } else if !changed_sources.is_empty() {
                ArtifactStatus::Stale
            } else if entry.dirty {
                ArtifactStatus::Dirty
            } else {
                ArtifactStatus::Fresh
            }
        }
        Ok(_) => ArtifactStatus::Missing,
        Err(error) if error.kind() == ErrorKind::NotFound => ArtifactStatus::Missing,
        Err(error) => {
            return Err(error)
                .with_context(|| format!("could not inspect artifact '{}'", entry.path));
        }
    };

    Ok(ArtifactCheckEntry {
        path: entry.path,
        status,
        sha256: entry.sha256,
        git_rev: entry.git_rev,
        dirty: entry.dirty,
        generated_at: entry.generated_at,
        command: entry.command,
        note: entry.note,
        changed_sources,
    })
}

pub(crate) fn upsert_entries(lockfile: &mut Lockfile, entries: Vec<ArtifactEntry>) {
    for entry in entries {
        if let Some(existing) = lockfile
            .artifact
            .iter_mut()
            .find(|item| item.path == entry.path)
        {
            *existing = entry;
        } else {
            lockfile.artifact.push(entry);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use jiff::Timestamp;
    use tempfile::TempDir;

    use super::{
        ArtifactEntry, ArtifactStatus, Lockfile, RerecordAction, SourceChangeReason, SourceEntry,
        check_artifacts, check_rerecord_guard, hash_file_sha256, load_lockfile, save_lockfile,
    };

    fn sample_oid() -> String {
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_owned()
    }

    fn sample_timestamp() -> Timestamp {
        "2026-12-09T14:30:00Z".parse().unwrap()
    }

    #[test]
    fn round_trip_and_deterministic_sorting() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("paper/figures")).unwrap();
        fs::write(root.join("paper/figures/b.pdf"), b"b").unwrap();
        fs::write(root.join("paper/figures/a.pdf"), b"a").unwrap();

        let lockfile = Lockfile {
            version: 1,
            artifact: vec![
                ArtifactEntry {
                    path: "figures/b.pdf".to_owned(),
                    sha256: hash_file_sha256(&root.join("paper/figures/b.pdf")).unwrap(),
                    git_rev: sample_oid(),
                    dirty: false,
                    generated_at: sample_timestamp(),
                    command: Some("python plot.py".to_owned()),
                    note: None,
                    sources: vec![
                        SourceEntry {
                            path: "z.py".to_owned(),
                            sha256: "b".repeat(64),
                        },
                        SourceEntry {
                            path: "a.csv".to_owned(),
                            sha256: "a".repeat(64),
                        },
                    ],
                },
                ArtifactEntry {
                    path: "figures/a.pdf".to_owned(),
                    sha256: hash_file_sha256(&root.join("paper/figures/a.pdf")).unwrap(),
                    git_rev: sample_oid(),
                    dirty: true,
                    generated_at: sample_timestamp(),
                    command: None,
                    note: Some("draft".to_owned()),
                    sources: Vec::new(),
                },
            ],
        };

        save_lockfile(root, "paper", &lockfile).unwrap();
        let loaded = load_lockfile(root, "paper").unwrap().unwrap();
        assert_eq!(loaded.artifact[0].path, "figures/a.pdf");
        assert_eq!(loaded.artifact[1].path, "figures/b.pdf");
        assert_eq!(loaded.artifact[1].sources[0].path, "a.csv");
        assert_eq!(loaded.artifact[1].sources[1].path, "z.py");

        let raw = fs::read_to_string(root.join("paper/texv.lock")).unwrap();
        assert!(raw.starts_with("# Managed by texv; do not edit by hand.\nversion = 1\n"));
        assert!(raw.contains("generated_at = \"2026-12-09T14:30:00Z\""));
    }

    #[test]
    fn rejects_invalid_lockfiles() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("paper")).unwrap();
        let lock_path = root.join("paper/texv.lock");

        let cases = [
            "version = 2\n",
            "version = 1\n[[artifact]]\npath = \"texv.lock\"\nsha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"\ngit_rev = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\ndirty = false\ngenerated_at = \"2026-12-09T14:30:00Z\"\n",
            "version = 1\n[[artifact]]\npath = \"../escape.pdf\"\nsha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"\ngit_rev = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\ndirty = false\ngenerated_at = \"2026-12-09T14:30:00Z\"\n",
            "version = 1\n[[artifact]]\npath = \"a.pdf\"\nsha256 = \"bad\"\ngit_rev = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\ndirty = false\ngenerated_at = \"2026-12-09T14:30:00Z\"\n",
            "version = 1\n[[artifact]]\npath = \"a.pdf\"\nsha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"\ngit_rev = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"\ndirty = false\ngenerated_at = \"not-a-timestamp\"\n",
        ];

        for bad in cases {
            fs::write(&lock_path, bad).unwrap();
            assert!(load_lockfile(root, "paper").is_err(), "{bad}");
        }
    }

    #[test]
    fn check_classifies_fresh_stale_drifted_dirty_and_missing() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("paper/figures")).unwrap();
        fs::create_dir_all(root.join("scripts")).unwrap();

        let fig = root.join("paper/figures/fig.pdf");
        let src = root.join("scripts/plot.py");
        fs::write(&fig, b"fig-v1").unwrap();
        fs::write(&src, b"print(1)").unwrap();

        let entry = ArtifactEntry {
            path: "figures/fig.pdf".to_owned(),
            sha256: hash_file_sha256(&fig).unwrap(),
            git_rev: sample_oid(),
            dirty: false,
            generated_at: sample_timestamp(),
            command: None,
            note: None,
            sources: vec![SourceEntry {
                path: "scripts/plot.py".to_owned(),
                sha256: hash_file_sha256(&src).unwrap(),
            }],
        };

        save_lockfile(
            root,
            "paper",
            &Lockfile {
                version: 1,
                artifact: vec![entry.clone()],
            },
        )
        .unwrap();
        let report = check_artifacts(root, "paper").unwrap().unwrap();
        assert_eq!(report.entries[0].status, ArtifactStatus::Fresh);

        // Dirty-built
        let mut dirty_entry = entry.clone();
        dirty_entry.dirty = true;
        save_lockfile(
            root,
            "paper",
            &Lockfile {
                version: 1,
                artifact: vec![dirty_entry],
            },
        )
        .unwrap();
        let report = check_artifacts(root, "paper").unwrap().unwrap();
        assert_eq!(report.entries[0].status, ArtifactStatus::Dirty);

        // Stale (source modified)
        save_lockfile(
            root,
            "paper",
            &Lockfile {
                version: 1,
                artifact: vec![entry.clone()],
            },
        )
        .unwrap();
        fs::write(&src, b"print(2)").unwrap();
        let report = check_artifacts(root, "paper").unwrap().unwrap();
        assert_eq!(report.entries[0].status, ArtifactStatus::Stale);
        assert_eq!(
            report.entries[0].changed_sources[0].reason,
            SourceChangeReason::Modified
        );

        // Drifted (artifact modified on disk)
        fs::write(&fig, b"fig-v2").unwrap();
        let report = check_artifacts(root, "paper").unwrap().unwrap();
        assert_eq!(report.entries[0].status, ArtifactStatus::Drifted);
        assert_eq!(report.entries[0].changed_sources.len(), 1);

        // Missing
        fs::remove_file(&fig).unwrap();
        let report = check_artifacts(root, "paper").unwrap().unwrap();
        assert_eq!(report.entries[0].status, ArtifactStatus::Missing);
    }

    #[test]
    fn rerecord_guard_suggests_command_unless_forced() {
        let lockfile = Lockfile {
            version: 1,
            artifact: vec![ArtifactEntry {
                path: "figures/loss.pdf".to_owned(),
                sha256: "a".repeat(64),
                git_rev: sample_oid(),
                dirty: false,
                generated_at: sample_timestamp(),
                command: None,
                note: None,
                sources: vec![SourceEntry {
                    path: "scripts/plot.py".to_owned(),
                    sha256: "b".repeat(64),
                }],
            }],
        };

        let error = check_rerecord_guard(
            Some(&lockfile),
            &["figures/loss.pdf".to_owned()],
            false,
            false,
            None,
            "paper",
            &RerecordAction::Record {
                command: None,
                note: None,
            },
        )
        .unwrap_err();
        let msg = error.to_string();
        assert!(msg.contains("--force"), "{msg}");
        assert!(
            msg.contains("texv artifact record paper/figures/loss.pdf --source scripts/plot.py"),
            "{msg}"
        );

        check_rerecord_guard(
            Some(&lockfile),
            &["figures/loss.pdf".to_owned()],
            false,
            true,
            None,
            "paper",
            &RerecordAction::Record {
                command: None,
                note: None,
            },
        )
        .unwrap();
    }
}
