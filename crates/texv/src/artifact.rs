use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    fmt::{self, Write as _},
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use dagr::{Dag, Node, WouldCycle};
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
    Stale,
    Drifted,
    Dirty,
}

impl SourceChangeReason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Modified => "modified",
            Self::Missing => "missing",
            Self::Stale => "stale",
            Self::Drifted => "drifted",
            Self::Dirty => "dirty",
        }
    }

    fn invalidates_artifact(self) -> bool {
        matches!(
            self,
            Self::Modified | Self::Missing | Self::Stale | Self::Drifted
        )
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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) rebuild_order: Vec<String>,
    #[serde(skip)]
    has_rebuild_dependencies: bool,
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
            rebuild_order: Vec::new(),
            has_rebuild_dependencies: false,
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
        if self.has_rebuild_dependencies && !self.rebuild_order.is_empty() {
            let _ = writeln!(out, "rebuild-order: {}", self.rebuild_order.join(", "));
        }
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
        let status_by_path: HashMap<&str, ArtifactStatus> = self
            .entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry.status))
            .collect();
        let issues = self
            .rebuild_order
            .iter()
            .filter_map(|path| {
                status_by_path
                    .get(path.as_str())
                    .map(|&status| ArtifactIssue {
                        path: path.clone(),
                        status,
                    })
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
    validate_lockfile(prefix, &lockfile).with_context(|| format!("invalid {}", path.display()))?;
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
    validate_lockfile(prefix, &sorted)?;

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

pub(crate) fn validate_lockfile(prefix: &str, lockfile: &Lockfile) -> Result<()> {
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
    let _ = ProvenanceGraph::from_lockfile(prefix, lockfile)?;
    Ok(())
}

pub(crate) fn validate_proposed_dependencies(
    prefix: &str,
    lockfile: &Lockfile,
    artifact_paths: &[String],
    source_paths: &[String],
) -> Result<()> {
    let replaced: HashSet<&str> = artifact_paths.iter().map(String::as_str).collect();
    let mut specs: Vec<(Option<usize>, String, Vec<&str>)> = Vec::new();
    for entry in &lockfile.artifact {
        if replaced.contains(entry.path.as_str()) {
            continue;
        }
        specs.push((
            None,
            artifact_repo_path(prefix, &entry.path),
            entry
                .sources
                .iter()
                .map(|source| source.path.as_str())
                .collect(),
        ));
    }
    for path in artifact_paths {
        specs.push((
            None,
            artifact_repo_path(prefix, path),
            source_paths.iter().map(String::as_str).collect(),
        ));
    }
    let _ = ProvenanceGraph::build(specs)?;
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
    if !input.is_absolute()
        && let Ok(normalized) = normalize_lexical(input)
        && let Ok(direct) = path_to_posix(&normalized)
        && lockfile.artifact.iter().any(|entry| entry.path == direct)
    {
        return Ok(direct);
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

#[derive(Clone, Debug)]
struct ProvenanceNode {
    repo_path: String,
    artifact_index: Option<usize>,
}

#[derive(Clone, Debug)]
struct ProvenanceGraph {
    dag: Dag,
    nodes: Vec<ProvenanceNode>,
}

impl ProvenanceGraph {
    fn from_lockfile(prefix: &str, lockfile: &Lockfile) -> Result<Self> {
        let specs = lockfile.artifact.iter().enumerate().map(|(index, entry)| {
            (
                Some(index),
                artifact_repo_path(prefix, &entry.path),
                entry.sources.iter().map(|source| source.path.as_str()),
            )
        });
        Self::build(specs)
    }

    fn build<'a, I, S>(specs: I) -> Result<Self>
    where
        I: IntoIterator<Item = (Option<usize>, String, S)>,
        S: IntoIterator<Item = &'a str>,
    {
        let mut entries: Vec<(String, Vec<String>)> = Vec::new();
        let mut all_paths = BTreeSet::new();
        let mut artifact_indices: HashMap<String, usize> = HashMap::new();

        for (artifact_index, repo_path, sources) in specs {
            all_paths.insert(repo_path.clone());
            if let Some(index) = artifact_index {
                artifact_indices.insert(repo_path.clone(), index);
            }
            let mut source_paths: Vec<String> = sources.into_iter().map(str::to_owned).collect();
            source_paths.sort();
            source_paths.dedup();
            for source in &source_paths {
                all_paths.insert(source.clone());
            }
            entries.push((repo_path, source_paths));
        }

        let mut nodes = Vec::with_capacity(all_paths.len());
        let mut by_repo_path = HashMap::with_capacity(all_paths.len());
        for (index, repo_path) in all_paths.into_iter().enumerate() {
            let node = Node::new(index);
            let artifact_index = artifact_indices.get(&repo_path).copied();
            by_repo_path.insert(repo_path.clone(), node);
            nodes.push(ProvenanceNode {
                repo_path,
                artifact_index,
            });
        }

        entries.sort_by(|a, b| a.0.cmp(&b.0));
        let mut dag = Dag::with_nodes(nodes.len());
        for (artifact_path, source_paths) in entries {
            let child = by_repo_path[&artifact_path];
            for source_path in source_paths {
                let parent = by_repo_path[&source_path];
                if let Err(WouldCycle { parent, child }) = dag.add_edge(parent, child) {
                    if parent == child {
                        bail!(
                            "artifact '{}' cannot list itself as a source",
                            nodes[child.index()].repo_path
                        );
                    }
                    let cycle = describe_cycle(&dag, &nodes, parent, child);
                    bail!("provenance dependency cycle detected: {cycle}");
                }
            }
        }

        Ok(Self { dag, nodes })
    }

    fn repo_path(&self, node: Node) -> &str {
        &self.nodes[node.index()].repo_path
    }

    fn artifact_index(&self, node: Node) -> Option<usize> {
        self.nodes[node.index()].artifact_index
    }
}

fn artifact_repo_path(prefix: &str, artifact_path: &str) -> String {
    format!("{prefix}/{artifact_path}")
}

fn describe_cycle(dag: &Dag, nodes: &[ProvenanceNode], parent: Node, child: Node) -> String {
    let mut prev: Vec<Option<Node>> = vec![None; dag.len()];
    let mut visited = vec![false; dag.len()];
    let mut queue = VecDeque::new();
    visited[child.index()] = true;
    queue.push_back(child);

    while let Some(current) = queue.pop_front() {
        if current == parent {
            break;
        }
        for next in dag.children(current) {
            if !visited[next.index()] {
                visited[next.index()] = true;
                prev[next.index()] = Some(current);
                queue.push_back(next);
            }
        }
    }

    let mut path = Vec::new();
    let mut cursor = Some(parent);
    while let Some(node) = cursor {
        path.push(node);
        if node == child {
            break;
        }
        cursor = prev[node.index()];
    }
    if path.last() != Some(&child) {
        return format!(
            "{} -> {}",
            nodes[parent.index()].repo_path,
            nodes[child.index()].repo_path
        );
    }
    path.reverse();
    path.push(child);

    path.into_iter()
        .map(|node| nodes[node.index()].repo_path.as_str())
        .collect::<Vec<_>>()
        .join(" -> ")
}

enum DiskFile {
    Present(String),
    Missing,
}

fn inspect_disk_files(root: &Path, graph: &ProvenanceGraph) -> Result<Vec<DiskFile>> {
    let mut files = Vec::with_capacity(graph.dag.len());
    for node in graph.dag.nodes() {
        let repo_path = graph.repo_path(node);
        let full_path = root.join(repo_path);
        let kind = if graph.artifact_index(node).is_some() {
            "artifact"
        } else {
            "source"
        };
        let state = match fs::metadata(&full_path) {
            Ok(meta) if meta.is_file() => DiskFile::Present(hash_file_sha256(&full_path)?),
            Ok(_) => DiskFile::Missing,
            Err(error) if error.kind() == ErrorKind::NotFound => DiskFile::Missing,
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("could not inspect {kind} '{repo_path}'"));
            }
        };
        files.push(state);
    }
    Ok(files)
}

fn evaluate_artifact_node(
    graph: &ProvenanceGraph,
    disk_files: &[DiskFile],
    node_status: &[Option<ArtifactStatus>],
    node: Node,
    entry: &ArtifactEntry,
) -> ArtifactCheckEntry {
    let recorded_sources: HashMap<&str, &str> = entry
        .sources
        .iter()
        .map(|source| (source.path.as_str(), source.sha256.as_str()))
        .collect();

    let mut changed_sources = Vec::new();
    for parent in graph.dag.parents(node) {
        let source_path = graph.repo_path(parent);
        let Some(&recorded_sha256) = recorded_sources.get(source_path) else {
            continue;
        };
        match &disk_files[parent.index()] {
            DiskFile::Missing => {
                changed_sources.push(SourceChange {
                    path: source_path.to_owned(),
                    reason: SourceChangeReason::Missing,
                });
            }
            DiskFile::Present(current_hash) if current_hash != recorded_sha256 => {
                changed_sources.push(SourceChange {
                    path: source_path.to_owned(),
                    reason: SourceChangeReason::Modified,
                });
            }
            DiskFile::Present(_) => match node_status[parent.index()] {
                Some(ArtifactStatus::Stale) => {
                    changed_sources.push(SourceChange {
                        path: source_path.to_owned(),
                        reason: SourceChangeReason::Stale,
                    });
                }
                Some(ArtifactStatus::Drifted) => {
                    changed_sources.push(SourceChange {
                        path: source_path.to_owned(),
                        reason: SourceChangeReason::Drifted,
                    });
                }
                Some(ArtifactStatus::Dirty) => {
                    changed_sources.push(SourceChange {
                        path: source_path.to_owned(),
                        reason: SourceChangeReason::Dirty,
                    });
                }
                Some(ArtifactStatus::Fresh | ArtifactStatus::Missing) | None => {}
            },
        }
    }

    let has_stale_source = changed_sources
        .iter()
        .any(|change| change.reason.invalidates_artifact());
    let has_dirty_source = changed_sources
        .iter()
        .any(|change| change.reason == SourceChangeReason::Dirty);

    let status = match &disk_files[node.index()] {
        DiskFile::Missing => ArtifactStatus::Missing,
        DiskFile::Present(current_hash) if current_hash != &entry.sha256 => ArtifactStatus::Drifted,
        DiskFile::Present(_) if has_stale_source => ArtifactStatus::Stale,
        DiskFile::Present(_) if entry.dirty || has_dirty_source => ArtifactStatus::Dirty,
        DiskFile::Present(_) => ArtifactStatus::Fresh,
    };

    ArtifactCheckEntry {
        path: entry.path.clone(),
        status,
        sha256: entry.sha256.clone(),
        git_rev: entry.git_rev.clone(),
        dirty: entry.dirty,
        generated_at: entry.generated_at,
        command: entry.command.clone(),
        note: entry.note.clone(),
        changed_sources,
    }
}

fn compute_rebuild_order(
    graph: &ProvenanceGraph,
    lockfile: &Lockfile,
    node_status: &[Option<ArtifactStatus>],
) -> (Vec<String>, bool) {
    let non_fresh_nodes: Vec<Node> = graph
        .dag
        .nodes()
        .filter(|&node| {
            graph.artifact_index(node).is_some()
                && node_status[node.index()].is_some_and(|status| status != ArtifactStatus::Fresh)
        })
        .collect();
    let (affected_sub, old_nodes) = graph.dag.subgraph(non_fresh_nodes);
    let has_rebuild_dependencies = affected_sub.edges().next().is_some();
    let rebuild_order = affected_sub
        .topological()
        .filter_map(|sub_node| {
            let original = old_nodes[sub_node.index()];
            let artifact_idx = graph.artifact_index(original)?;
            Some(lockfile.artifact[artifact_idx].path.clone())
        })
        .collect();
    (rebuild_order, has_rebuild_dependencies)
}

pub(crate) fn check_artifacts(root: &Path, prefix: &str) -> Result<Option<ArtifactReport>> {
    let Some(lockfile) = load_lockfile(root, prefix)? else {
        return Ok(None);
    };
    let graph = ProvenanceGraph::from_lockfile(prefix, &lockfile)?;
    let disk_files = inspect_disk_files(root, &graph)?;

    let mut evaluated: Vec<Option<ArtifactCheckEntry>> = vec![None; lockfile.artifact.len()];
    let mut node_status: Vec<Option<ArtifactStatus>> = vec![None; graph.dag.len()];

    for node in graph.dag.topological() {
        let Some(artifact_idx) = graph.artifact_index(node) else {
            continue;
        };
        let check_entry = evaluate_artifact_node(
            &graph,
            &disk_files,
            &node_status,
            node,
            &lockfile.artifact[artifact_idx],
        );
        node_status[node.index()] = Some(check_entry.status);
        evaluated[artifact_idx] = Some(check_entry);
    }

    let (rebuild_order, has_rebuild_dependencies) =
        compute_rebuild_order(&graph, &lockfile, &node_status);

    let mut entries = Vec::with_capacity(lockfile.artifact.len());
    let mut fresh = 0;
    let mut stale = 0;
    let mut drifted = 0;
    let mut dirty = 0;
    let mut missing = 0;

    for entry in evaluated.into_iter().flatten() {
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
        rebuild_order,
        has_rebuild_dependencies,
        entries,
    }))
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
        validate_proposed_dependencies,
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

    #[test]
    fn rejects_cyclic_lockfiles_and_proposed_cycles() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("paper")).unwrap();
        let lock_path = root.join("paper/texv.lock");

        let self_loop = "\
version = 1
[[artifact]]
path = \"figures/a.pdf\"
sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"
git_rev = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"
dirty = false
generated_at = \"2026-12-09T14:30:00Z\"
[[artifact.sources]]
path = \"paper/figures/a.pdf\"
sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"
";
        fs::write(&lock_path, self_loop).unwrap();
        let err = load_lockfile(root, "paper").unwrap_err();
        assert!(
            format!("{err:#}").contains("cannot list itself as a source"),
            "{err:#}"
        );

        let three_cycle = "\
version = 1
[[artifact]]
path = \"a.csv\"
sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"
git_rev = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"
dirty = false
generated_at = \"2026-12-09T14:30:00Z\"
[[artifact.sources]]
path = \"paper/b.csv\"
sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"

[[artifact]]
path = \"b.csv\"
sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"
git_rev = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"
dirty = false
generated_at = \"2026-12-09T14:30:00Z\"
[[artifact.sources]]
path = \"paper/c.csv\"
sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"

[[artifact]]
path = \"c.csv\"
sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"
git_rev = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"
dirty = false
generated_at = \"2026-12-09T14:30:00Z\"
[[artifact.sources]]
path = \"paper/a.csv\"
sha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"
";
        fs::write(&lock_path, three_cycle).unwrap();
        let err = load_lockfile(root, "paper").unwrap_err();
        let message = format!("{err:#}");
        assert!(
            message.contains("provenance dependency cycle detected"),
            "{message}"
        );
        assert!(
            message.contains("paper/c.csv -> paper/b.csv -> paper/a.csv -> paper/c.csv"),
            "{message}"
        );

        let existing = Lockfile {
            version: 1,
            artifact: vec![ArtifactEntry {
                path: "a.csv".to_owned(),
                sha256: "0".repeat(64),
                git_rev: sample_oid(),
                dirty: false,
                generated_at: sample_timestamp(),
                command: None,
                note: None,
                sources: vec![SourceEntry {
                    path: "paper/b.csv".to_owned(),
                    sha256: "0".repeat(64),
                }],
            }],
        };
        let err = validate_proposed_dependencies(
            "paper",
            &existing,
            &["b.csv".to_owned()],
            &["paper/a.csv".to_owned()],
        )
        .unwrap_err();
        assert!(
            err.to_string()
                .contains("paper/b.csv -> paper/a.csv -> paper/b.csv"),
            "{err}"
        );
    }

    #[test]
    fn check_propagates_staleness_and_orders_rebuild_topologically() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("paper")).unwrap();
        fs::create_dir_all(root.join("scripts")).unwrap();

        let sim = root.join("scripts/sim.py");
        let summary = root.join("paper/z_summary.csv");
        let figure = root.join("paper/a_plot.pdf");
        fs::write(&sim, b"sim-v1").unwrap();
        fs::write(&summary, b"summary-v1").unwrap();
        fs::write(&figure, b"plot-v1").unwrap();

        let lockfile = Lockfile {
            version: 1,
            artifact: vec![
                ArtifactEntry {
                    path: "z_summary.csv".to_owned(),
                    sha256: hash_file_sha256(&summary).unwrap(),
                    git_rev: sample_oid(),
                    dirty: false,
                    generated_at: sample_timestamp(),
                    command: None,
                    note: None,
                    sources: vec![SourceEntry {
                        path: "scripts/sim.py".to_owned(),
                        sha256: hash_file_sha256(&sim).unwrap(),
                    }],
                },
                ArtifactEntry {
                    path: "a_plot.pdf".to_owned(),
                    sha256: hash_file_sha256(&figure).unwrap(),
                    git_rev: sample_oid(),
                    dirty: false,
                    generated_at: sample_timestamp(),
                    command: None,
                    note: None,
                    sources: vec![SourceEntry {
                        path: "paper/z_summary.csv".to_owned(),
                        sha256: hash_file_sha256(&summary).unwrap(),
                    }],
                },
            ],
        };
        save_lockfile(root, "paper", &lockfile).unwrap();

        let fresh = check_artifacts(root, "paper").unwrap().unwrap();
        assert_eq!(fresh.fresh, 2);
        assert_eq!(fresh.rebuild_order, Vec::<String>::new());

        fs::write(&sim, b"sim-v2").unwrap();
        let report = check_artifacts(root, "paper").unwrap().unwrap();
        assert_eq!(report.stale, 2);
        assert_eq!(report.rebuild_order, vec!["z_summary.csv", "a_plot.pdf"]);
        assert_eq!(
            report
                .summary()
                .issues
                .iter()
                .map(|issue| issue.path.as_str())
                .collect::<Vec<_>>(),
            vec!["z_summary.csv", "a_plot.pdf"]
        );
        let plot_entry = report
            .entries
            .iter()
            .find(|entry| entry.path == "a_plot.pdf")
            .unwrap();
        assert_eq!(plot_entry.status, ArtifactStatus::Stale);
        assert_eq!(plot_entry.changed_sources.len(), 1);
        assert_eq!(plot_entry.changed_sources[0].path, "paper/z_summary.csv");
        assert_eq!(
            plot_entry.changed_sources[0].reason,
            SourceChangeReason::Stale
        );
        let text = report.to_text();
        assert!(
            text.contains("rebuild-order: z_summary.csv, a_plot.pdf"),
            "{text}"
        );
    }

    fn sample_entry(
        path: &str,
        sha256: String,
        dirty: bool,
        sources: Vec<SourceEntry>,
    ) -> ArtifactEntry {
        ArtifactEntry {
            path: path.to_owned(),
            sha256,
            git_rev: sample_oid(),
            dirty,
            generated_at: sample_timestamp(),
            command: None,
            note: None,
            sources,
        }
    }

    #[test]
    fn check_propagates_dirty_and_drifted_upstream_in_diamond() {
        let dir = TempDir::new().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("paper")).unwrap();
        fs::create_dir_all(root.join("data")).unwrap();

        let raw = root.join("data/raw.csv");
        let left = root.join("paper/left.csv");
        let right = root.join("paper/right.csv");
        let combined = root.join("paper/combined.pdf");
        fs::write(&raw, b"raw-v1").unwrap();
        fs::write(&left, b"left-v1").unwrap();
        fs::write(&right, b"right-v1").unwrap();
        fs::write(&combined, b"combined-v1").unwrap();

        let raw_hash = hash_file_sha256(&raw).unwrap();
        let left_hash = hash_file_sha256(&left).unwrap();
        let right_hash = hash_file_sha256(&right).unwrap();
        let combined_hash = hash_file_sha256(&combined).unwrap();

        let make_lockfile = |left_dirty: bool, left_sha: String, combined_left_sha: String| {
            let raw_src = vec![SourceEntry {
                path: "data/raw.csv".to_owned(),
                sha256: raw_hash.clone(),
            }];
            Lockfile {
                version: 1,
                artifact: vec![
                    sample_entry("left.csv", left_sha, left_dirty, raw_src.clone()),
                    sample_entry("right.csv", right_hash.clone(), false, raw_src),
                    sample_entry(
                        "combined.pdf",
                        combined_hash.clone(),
                        false,
                        vec![
                            SourceEntry {
                                path: "paper/left.csv".to_owned(),
                                sha256: combined_left_sha,
                            },
                            SourceEntry {
                                path: "paper/right.csv".to_owned(),
                                sha256: right_hash.clone(),
                            },
                        ],
                    ),
                ],
            }
        };

        // Upstream dirty propagates to combined.pdf.
        save_lockfile(
            root,
            "paper",
            &make_lockfile(true, left_hash.clone(), left_hash.clone()),
        )
        .unwrap();
        let dirty_report = check_artifacts(root, "paper").unwrap().unwrap();
        assert_eq!(dirty_report.fresh, 1);
        assert_eq!(dirty_report.dirty, 2);
        assert_eq!(dirty_report.rebuild_order, vec!["left.csv", "combined.pdf"]);
        let combined_entry = dirty_report
            .entries
            .iter()
            .find(|entry| entry.path == "combined.pdf")
            .unwrap();
        assert_eq!(combined_entry.status, ArtifactStatus::Dirty);
        assert_eq!(combined_entry.changed_sources.len(), 1);
        assert_eq!(
            combined_entry.changed_sources[0].reason,
            SourceChangeReason::Dirty
        );

        // Upstream drifted (even when downstream was recorded against the drifted bytes) marks downstream stale.
        fs::write(&left, b"left-drifted").unwrap();
        let drifted_left_hash = hash_file_sha256(&left).unwrap();
        save_lockfile(
            root,
            "paper",
            &make_lockfile(false, left_hash, drifted_left_hash),
        )
        .unwrap();
        let drifted_report = check_artifacts(root, "paper").unwrap().unwrap();
        let combined_entry = drifted_report
            .entries
            .iter()
            .find(|entry| entry.path == "combined.pdf")
            .unwrap();
        assert_eq!(combined_entry.status, ArtifactStatus::Stale);
        assert_eq!(combined_entry.changed_sources.len(), 1);
        assert_eq!(
            combined_entry.changed_sources[0].reason,
            SourceChangeReason::Drifted
        );
        assert_eq!(
            drifted_report.rebuild_order,
            vec!["left.csv", "combined.pdf"]
        );
    }
}
