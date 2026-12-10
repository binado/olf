//! The lockfile format of texv 0.4 and earlier, and its migration.
//!
//! The legacy format has one `[[artifact]]` table per output, with its path
//! relative to the subtree, a bare `sha256`, texv's metadata inline, and
//! sources as an array of `{ path, sha256 }` tables.

use std::{
    collections::{BTreeMap, btree_map},
    fs,
};

use anyhow::{Context, Result, anyhow, ensure};
use selo::{Digest, Entry, FormatProblem, Lockfile, LockfileError, RelPath, Timestamp};
use serde::Deserialize;

use super::{Artifacts, GitRev, TexvMeta};

const LEGACY_VERSION: u32 = 1;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyLockfile {
    version: u32,
    #[serde(default)]
    artifact: Vec<LegacyEntry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacyEntry {
    path: String,
    sha256: String,
    git_rev: String,
    dirty: bool,
    generated_at: Timestamp,
    command: Option<String>,
    note: Option<String>,
    #[serde(default)]
    sources: Vec<LegacySource>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LegacySource {
    path: String,
    sha256: String,
}

/// Whether selo refused the lockfile because it is in the legacy format.
pub(super) fn is_legacy(error: &LockfileError) -> bool {
    matches!(
        error,
        LockfileError::Format { problem: FormatProblem::UnknownKey(key), .. } if key == "artifact"
    )
}

/// The outcome of `texv artifact migrate`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Migration {
    NoLockfile,
    AlreadyCurrent,
    Migrated { artifacts: usize },
}

impl Artifacts {
    /// Convert a legacy lockfile to the current format in place. selo
    /// validates the new lockfile and writes it atomically.
    pub(crate) fn migrate(&self) -> Result<Migration> {
        match self.store.load() {
            Ok(None) => return Ok(Migration::NoLockfile),
            Ok(Some(lockfile)) => {
                self.ensure_in_subtree(&lockfile)?;
                return Ok(Migration::AlreadyCurrent);
            }
            Err(error) if is_legacy(&error) => {}
            Err(error) => return Err(error.into()),
        }
        let invalid = || format!("invalid legacy lockfile {}", self.lockfile());
        let path = self.lockfile().to_path(&self.root);
        let raw = fs::read_to_string(&path)
            .with_context(|| format!("could not read {}", path.display()))?;
        let legacy: LegacyLockfile = toml_edit::de::from_str(&raw).with_context(invalid)?;
        let artifacts = legacy.artifact.len();
        let lockfile = convert(&self.prefix, legacy).with_context(invalid)?;
        self.store.save(&lockfile).with_context(invalid)?;
        Ok(Migration::Migrated { artifacts })
    }
}

fn digest(hex: &str) -> Result<Digest> {
    format!("sha256:{hex}")
        .parse()
        .map_err(|error| anyhow!("invalid sha256 '{hex}': {error}"))
}

/// Convert `legacy`, with output paths made repository-relative.
fn convert(prefix: &RelPath, legacy: LegacyLockfile) -> Result<Lockfile<TexvMeta>> {
    ensure!(
        legacy.version == LEGACY_VERSION,
        "unsupported lockfile version {}; expected {LEGACY_VERSION}",
        legacy.version
    );
    let mut entries = BTreeMap::new();
    for legacy_entry in legacy.artifact {
        let local = RelPath::new(legacy_entry.path.as_str())
            .with_context(|| format!("invalid artifact path '{}'", legacy_entry.path))?;
        let meta = TexvMeta {
            git_rev: GitRev::try_from(legacy_entry.git_rev).map_err(|error| anyhow!(error))?,
            dirty: legacy_entry.dirty,
            command: legacy_entry.command,
            note: legacy_entry.note,
        };
        let output_digest =
            digest(&legacy_entry.sha256).with_context(|| format!("artifact '{local}'"))?;
        let mut entry = Entry::new(output_digest, legacy_entry.generated_at, meta);
        for source in legacy_entry.sources {
            let path = RelPath::new(source.path)?;
            let source_digest =
                digest(&source.sha256).with_context(|| format!("source '{path}'"))?;
            ensure!(
                entry.sources.insert(path.clone(), source_digest).is_none(),
                "artifact '{local}' has duplicate source '{path}'"
            );
        }
        match entries.entry(prefix.join(&local)) {
            btree_map::Entry::Vacant(slot) => {
                slot.insert(entry);
            }
            btree_map::Entry::Occupied(_) => anyhow::bail!("duplicate artifact entry '{local}'"),
        }
    }
    Ok(Lockfile::from_entries(entries)?)
}
