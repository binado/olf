use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use texv_artifact::{ArtifactStore, RecordOptions};

use crate::artifact::{RerecordAction, rerecord_error};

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
        store: &ArtifactStore<'_>,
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
        let out_keys = store
            .run(
                cwd,
                outs,
                RecordOptions {
                    sources,
                    note,
                    drop_existing_sources: force,
                },
                command,
            )
            .map_err(|error| {
                rerecord_error(
                    error,
                    project,
                    prefix,
                    &RerecordAction::Run { note, cmd: command },
                )
            })?;
        for key in out_keys {
            println!("recorded {prefix}/{key}");
        }
        Ok(())
    }
}
