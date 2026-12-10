use anyhow::Result;

use crate::artifact::{Artifacts, Migration};

#[derive(clap::Args)]
pub(super) struct Migrate {
    /// Subtree path relative to the repository root (default: configured prefix, or paper)
    #[arg(long, value_name = "PREFIX")]
    prefix: Option<String>,
}

impl Migrate {
    pub(super) fn prefix(&self) -> Option<&str> {
        self.prefix.as_deref()
    }

    pub(super) fn run(artifacts: &Artifacts) -> Result<()> {
        let lockfile = artifacts.lockfile();
        match artifacts.migrate()? {
            Migration::NoLockfile => println!("no lockfile found at {lockfile}"),
            Migration::AlreadyCurrent => {
                println!("{lockfile} already uses the current format");
            }
            Migration::Migrated { artifacts } => {
                let noun = if artifacts == 1 {
                    "artifact"
                } else {
                    "artifacts"
                };
                println!("migrated {lockfile} ({artifacts} {noun})");
            }
        }
        Ok(())
    }
}
