use crate::{
    artifact::{load_lockfile, lockfile_repo_path, resolve_remove_key, save_lockfile},
    git::Git,
};
use anyhow::{Result, bail, ensure};
use std::path::{Path, PathBuf};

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

    pub(super) fn run(&self, git: &Git, cwd: &Path, prefix: &str) -> Result<()> {
        let Self { paths, prune, .. } = self;
        let prune = *prune;
        ensure!(
            !paths.is_empty() || prune,
            "pass at least one artifact path or --prune"
        );
        let Some(mut lockfile) = load_lockfile(git.root(), prefix)? else {
            if paths.is_empty() && prune {
                println!("no artifacts recorded in {}", lockfile_repo_path(prefix));
                return Ok(());
            }
            bail!("no lockfile found at {}", lockfile_repo_path(prefix));
        };
        let mut removed = Vec::new();
        for path in paths {
            let key = resolve_remove_key(git.root(), cwd, prefix, path, &lockfile)?;
            let before = lockfile.artifact.len();
            lockfile.artifact.retain(|entry| entry.path != key);
            ensure!(
                lockfile.artifact.len() < before,
                "artifact '{key}' is not recorded in {}",
                lockfile_repo_path(prefix)
            );
            removed.push(key);
        }
        if prune {
            let mut pruned = Vec::new();
            lockfile.artifact.retain(|entry| {
                let exists = git.root().join(prefix).join(&entry.path).is_file();
                if !exists {
                    pruned.push(entry.path.clone());
                }
                exists
            });
            removed.extend(pruned);
        }
        save_lockfile(git.root(), prefix, &lockfile)?;
        for key in removed {
            println!("removed {prefix}/{key}");
        }
        Ok(())
    }
}
