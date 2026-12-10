use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use texv_artifact::ArtifactStore;

#[derive(clap::Args)]
pub(super) struct Remove {
    /// Artifact paths to remove from texv.lock
    #[arg(value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// Subtree path relative to the repository root (default: configured prefix, or paper)
    #[arg(long, value_name = "PREFIX")]
    prefix: Option<String>,

    /// Remove all entries whose artifact files are missing on disk
    #[arg(long)]
    prune: bool,
}

impl Remove {
    pub(super) fn prefix(&self) -> Option<&str> {
        self.prefix.as_deref()
    }

    pub(super) fn run(&self, store: &ArtifactStore<'_>, cwd: &Path, prefix: &str) -> Result<()> {
        let Self { paths, prune, .. } = self;
        let prune = *prune;
        ensure!(
            !paths.is_empty() || prune,
            "pass at least one artifact path or --prune"
        );
        if let Some(keys) = store.remove(cwd, paths, prune)? {
            for key in keys {
                println!("removed {prefix}/{key}");
            }
        } else {
            println!("no artifacts recorded in {}", store.lockfile_path());
        }
        Ok(())
    }
}
