use clap::ValueEnum;

use crate::{
    config::{self, ConfigFormat, Resolved},
    error::ExitError,
    git::Git,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum WriteConfig {
    /// texv.toml
    Texv,
    /// [tool.texv] in pyproject.toml
    Pyproject,
}

impl From<WriteConfig> for ConfigFormat {
    fn from(value: WriteConfig) -> Self {
        match value {
            WriteConfig::Texv => Self::Texv,
            WriteConfig::Pyproject => Self::Pyproject,
        }
    }
}

#[derive(clap::Args)]
pub(super) struct Init {
    /// Record the project settings used for this import
    #[arg(long, value_name = "FORMAT")]
    write_config: Option<WriteConfig>,

    /// Subtree path relative to the repository root (default: configured prefix, or paper)
    #[arg(long, value_name = "PREFIX")]
    prefix: Option<String>,

    /// Subtree path relative to the repository root (same as --prefix)
    #[arg(value_name = "PREFIX", conflicts_with = "prefix")]
    directory: Option<String>,
}

impl Init {
    pub(super) fn prefix(&self) -> Option<&str> {
        self.prefix.as_deref().or(self.directory.as_deref())
    }

    pub(super) fn run(&self, mut git: Git, resolved: &Resolved) -> Result<(), ExitError> {
        let prepared = self
            .write_config
            .map(|format| config::prepare_write(git.root(), format.into(), resolved))
            .transpose()?;
        git.configure(&resolved.provider)?;
        git.ensure_excludes()?;
        git.warn_tracked_artifacts(&resolved.prefix)?;
        let remote_ref =
            git.remote_branch(resolved.provider.target_str(), resolved.branch.as_deref())?;
        git.import_subtree(
            resolved.provider.target_str(),
            &remote_ref,
            &resolved.prefix,
        )?;
        if let Some(prepared) = &prepared {
            config::commit_prepared(prepared)?;
        }
        Ok(())
    }
}
