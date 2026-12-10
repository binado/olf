use crate::{
    artifact::{ArtifactReport, check_artifacts, lockfile_repo_path},
    error::ExitError,
    git::Git,
};

#[derive(clap::Args)]
pub(super) struct Check {
    /// Subtree path relative to the repository root (default: configured prefix, or paper)
    #[arg(long, value_name = "PREFIX")]
    prefix: Option<String>,

    /// Print the report as JSON
    #[arg(long)]
    json: bool,

    /// Exit with status 1 if any tracked artifact is not fresh
    #[arg(long)]
    strict: bool,
}

impl Check {
    pub(super) fn prefix(&self) -> Option<&str> {
        self.prefix.as_deref()
    }

    pub(super) fn run(&self, git: &Git, prefix: &str) -> Result<(), ExitError> {
        let Self { json, strict, .. } = *self;
        let report = check_artifacts(git.root(), prefix)?;
        match report {
            None => {
                if json {
                    println!("{}", ArtifactReport::empty(prefix).to_json()?);
                } else {
                    println!("no artifacts recorded in {}", lockfile_repo_path(prefix));
                }
                Ok(())
            }
            Some(report) => {
                if json {
                    println!("{}", report.to_json()?);
                } else {
                    println!("{}", report.to_text());
                }
                if strict && report.has_issues() {
                    return Err(ExitError::new(
                        1,
                        format!("artifact check failed ({})", report.issue_summary()),
                    ));
                }
                Ok(())
            }
        }
    }
}
