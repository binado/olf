use std::path::{Path, PathBuf};

use anyhow::{Result, ensure};
use texv_artifact::{ArtifactStore, RecordOptions};

use crate::artifact::{RerecordAction, rerecord_error};

#[derive(clap::Args)]
pub(super) struct Record {
    /// Artifact file paths under the subtree
    #[arg(required = true, value_name = "PATH")]
    paths: Vec<PathBuf>,

    /// Subtree path relative to the repository root (default: configured prefix, or paper)
    #[arg(long, value_name = "PREFIX")]
    prefix: Option<String>,

    /// Input source files (relative to working directory or repo root)
    #[arg(long = "source", value_name = "PATH")]
    sources: Vec<PathBuf>,

    /// Command that produced the artifacts
    #[arg(long, value_name = "COMMAND")]
    command: Option<String>,

    /// Optional note describing the artifacts
    #[arg(long, value_name = "TEXT")]
    note: Option<String>,

    /// Drop previously recorded sources when re-recording without --source
    #[arg(long, conflicts_with = "sources")]
    force: bool,
}

impl Record {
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
            paths,
            sources,
            command,
            note,
            force,
            ..
        } = self;
        let (command, note, force) = (command.as_deref(), note.as_deref(), *force);
        if let Some(text) = command {
            ensure!(!text.trim().is_empty(), "--command must not be empty");
        }
        if let Some(text) = note {
            ensure!(!text.trim().is_empty(), "--note must not be empty");
        }
        let artifact_keys = store
            .record(
                cwd,
                paths,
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
                    &RerecordAction::Record { command, note },
                )
            })?;
        for key in artifact_keys {
            println!("recorded {prefix}/{key}");
        }
        Ok(())
    }
}
