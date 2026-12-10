//! The lockfile format of texv 0.4 and earlier, and its migration.
//!
//! The legacy format has one `[[artifact]]` table per output, with its path
//! relative to the subtree, a bare `sha256`, texv's metadata inline, and
//! sources as an array of `{ path, sha256 }` tables.

use std::{collections::BTreeMap, fs};

use anyhow::{Context, Result, anyhow, ensure};
use selo::{Digest, RelPath, Store};
use serde::Deserialize;
use toml_edit::{DocumentMut, Item, Table};

use super::{Artifacts, GitRev, LOCKFILE_HEADER, LOCKFILE_NAME, TexvMeta};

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
    generated_at: String,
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

/// Whether `raw` is a lockfile in the legacy format.
pub(super) fn is_legacy(raw: &str) -> bool {
    raw.parse::<DocumentMut>()
        .is_ok_and(|document| document.contains_key("artifact"))
}

/// The outcome of `texv artifact migrate`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Migration {
    NoLockfile,
    AlreadyCurrent,
    Migrated { artifacts: usize },
}

impl Artifacts {
    /// Convert a legacy lockfile to the current format in place. The new
    /// file is validated before it replaces the old one.
    pub(crate) fn migrate(&self) -> Result<Migration> {
        let Some(raw) = self.read_raw()? else {
            return Ok(Migration::NoLockfile);
        };
        if !is_legacy(&raw) {
            self.load()?;
            return Ok(Migration::AlreadyCurrent);
        }
        let invalid = || format!("invalid legacy lockfile {}", self.lockfile());
        let legacy: LegacyLockfile = toml_edit::de::from_str(&raw).with_context(invalid)?;
        let artifacts = legacy.artifact.len();
        let contents = convert(&self.prefix, self.lockfile(), legacy).with_context(invalid)?;

        let staging = RelPath::new(format!("{}/.{LOCKFILE_NAME}.migrate", self.prefix))?;
        let staging_path = staging.to_path(&self.root);
        let result = fs::write(&staging_path, contents)
            .with_context(|| format!("could not write {}", staging_path.display()))
            .and_then(|()| {
                Store::<TexvMeta>::new(&self.root, staging)
                    .load()
                    .with_context(invalid)?;
                fs::rename(&staging_path, self.lockfile_path())
                    .with_context(|| format!("could not replace {}", self.lockfile()))
            });
        if result.is_err() {
            let _ = fs::remove_file(&staging_path);
        }
        result?;
        Ok(Migration::Migrated { artifacts })
    }
}

fn digest(hex: &str) -> Result<Digest> {
    format!("sha256:{hex}")
        .parse()
        .map_err(|error| anyhow!("invalid sha256 '{hex}': {error}"))
}

/// Write `legacy` in the current format, with output paths made
/// repository-relative.
fn convert(prefix: &RelPath, lockfile: &RelPath, legacy: LegacyLockfile) -> Result<String> {
    ensure!(
        legacy.version == LEGACY_VERSION,
        "unsupported lockfile version {}; expected {LEGACY_VERSION}",
        legacy.version
    );
    let mut entries = BTreeMap::new();
    for entry in legacy.artifact {
        let output = RelPath::new(format!("{prefix}/{}", entry.path))
            .with_context(|| format!("invalid artifact path '{}'", entry.path))?;
        ensure!(&output != lockfile, "artifact path cannot be '{lockfile}'");
        let mut table = Table::new();
        table.insert(
            "digest",
            toml_edit::value(
                digest(&entry.sha256)
                    .with_context(|| format!("artifact '{}'", entry.path))?
                    .to_string(),
            ),
        );
        table.insert("generated_at", toml_edit::value(entry.generated_at));

        let mut sources = BTreeMap::new();
        for source in entry.sources {
            let path = RelPath::new(source.path)?;
            ensure!(&path != lockfile, "source path cannot be '{lockfile}'");
            let digest = digest(&source.sha256).with_context(|| format!("source '{path}'"))?;
            ensure!(
                sources.insert(path.clone(), digest).is_none(),
                "artifact '{}' has duplicate source '{path}'",
                entry.path
            );
        }
        if !sources.is_empty() {
            let mut table_sources = Table::new();
            for (path, digest) in sources {
                table_sources.insert(path.as_str(), toml_edit::value(digest.to_string()));
            }
            table.insert("sources", Item::Table(table_sources));
        }

        let meta = TexvMeta {
            git_rev: GitRev::try_from(entry.git_rev).map_err(|error| anyhow!(error))?,
            dirty: entry.dirty,
            command: entry.command,
            note: entry.note,
        };
        let meta = toml_edit::ser::to_document(&meta).context("could not write metadata")?;
        table.insert("meta", Item::Table(meta.as_table().clone()));

        ensure!(
            entries.insert(output, table).is_none(),
            "duplicate artifact entry '{}'",
            entry.path
        );
    }

    let mut document = DocumentMut::new();
    document.insert("version", toml_edit::value(i64::from(selo::FORMAT_VERSION)));
    if !entries.is_empty() {
        let mut outputs = Table::new();
        outputs.set_implicit(true);
        for (output, table) in entries {
            outputs.insert(output.as_str(), Item::Table(table));
        }
        document.insert("outputs", Item::Table(outputs));
    }
    Ok(format!("# {LOCKFILE_HEADER}\n{document}"))
}
