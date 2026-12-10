use std::path::{Path, PathBuf};

use crate::artifact::Artifacts;
use anyhow::{Result, ensure};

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

    pub(super) fn run(&self, artifacts: &Artifacts, cwd: &Path) -> Result<()> {
        let Self { paths, prune, .. } = self;
        let prune = *prune;
        ensure!(
            !paths.is_empty() || prune,
            "pass at least one artifact path or --prune"
        );
        if let Some(keys) = artifacts.remove(cwd, paths, prune)? {
            for key in keys {
                println!("removed {}", key.repo());
            }
        } else {
            println!("no artifacts recorded in {}", artifacts.lockfile());
        }
        Ok(())
    }
}
