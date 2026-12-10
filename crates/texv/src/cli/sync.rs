use crate::{config::Resolved, error::ExitError, git::Git, message};

#[derive(clap::Args)]
pub(super) struct Sync {
    /// Push after a successful pull
    #[arg(long)]
    push: bool,

    /// Message for the commit created on the upstream branch
    #[arg(short, long, requires = "push", value_name = "MESSAGE")]
    message: Option<String>,

    /// Show the merge and push without changing the repository
    #[arg(long)]
    dry_run: bool,

    /// Subtree path relative to the repository root (default: configured prefix, or paper)
    #[arg(long, value_name = "PREFIX")]
    prefix: Option<String>,

    /// Subtree path relative to the repository root (same as --prefix)
    #[arg(value_name = "PREFIX", conflicts_with = "prefix")]
    directory: Option<String>,
}

impl Sync {
    pub(super) fn prefix(&self) -> Option<&str> {
        self.prefix.as_deref().or(self.directory.as_deref())
    }

    pub(super) fn run(&self, mut git: Git, resolved: &Resolved) -> Result<(), ExitError> {
        git.configure(&resolved.provider)?;
        // Reject an empty message before any remote contact.
        let message = match self.message.as_deref() {
            Some(message) => Some(message::normalize_explicit(message)?),
            None => None,
        };
        // Local repairs and refusals happen before `remote_branch`, which
        // may contact the upstream to resolve the default branch. Status and
        // dry-run report the same conditions without writing excludes or
        // refusing.
        if !self.dry_run {
            git.ensure_excludes()?;
        }
        git.require_committed_directory(&resolved.prefix)?;
        git.warn_tracked_artifacts(&resolved.prefix)?;
        if !self.dry_run {
            git.refuse_unsafe_sync(&resolved.prefix, self.push)?;
        }
        let remote_ref =
            git.remote_branch(resolved.provider.target_str(), resolved.branch.as_deref())?;
        git.sync(
            &resolved.provider,
            &remote_ref,
            &resolved.prefix,
            self.push,
            self.dry_run,
            message.as_deref(),
        )?;
        Ok(())
    }
}
