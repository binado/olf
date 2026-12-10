use crate::{config::Resolved, error::ExitError, git::Git};

#[derive(clap::Args)]
pub(super) struct Status {
    /// Subtree path relative to the repository root (default: configured prefix, or paper)
    #[arg(long, value_name = "PREFIX")]
    prefix: Option<String>,

    /// Subtree path relative to the repository root (same as --prefix)
    #[arg(value_name = "PREFIX", conflicts_with = "prefix")]
    directory: Option<String>,

    /// Print the report as JSON
    #[arg(long)]
    json: bool,
}

impl Status {
    pub(super) fn prefix(&self) -> Option<&str> {
        self.prefix.as_deref().or(self.directory.as_deref())
    }

    pub(super) fn run(&self, mut git: Git, resolved: &Resolved) -> Result<(), ExitError> {
        git.configure(&resolved.provider)?;
        git.require_committed_directory(&resolved.prefix)?;
        git.warn_tracked_artifacts(&resolved.prefix)?;
        let remote_ref =
            git.remote_branch(resolved.provider.target_str(), resolved.branch.as_deref())?;
        let upstream =
            git.fetched_upstream(&resolved.provider, &remote_ref, &resolved.prefix, false)?;
        let preview = git.preview(&resolved.provider, &remote_ref, &resolved.prefix, &upstream)?;
        if self.json {
            println!("{}", preview.to_json()?);
        } else {
            println!("{}", preview.status_text());
        }
        Ok(())
    }
}
