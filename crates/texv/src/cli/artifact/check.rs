use texv_artifact::ArtifactStore;

use crate::{
    artifact::{issue_summary, report_json, report_text},
    error::ExitError,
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

    pub(super) fn run(&self, store: &ArtifactStore<'_>) -> Result<(), ExitError> {
        let Self { json, strict, .. } = *self;
        let Some(report) = store.check()? else {
            if json {
                println!("{}", report_json(&store.empty_report())?);
            } else {
                println!("no artifacts recorded in {}", store.lockfile_path());
            }
            return Ok(());
        };
        if json {
            println!("{}", report_json(&report)?);
        } else {
            println!("{}", report_text(&report));
        }
        if strict && report.has_issues() {
            return Err(ExitError::new(
                1,
                format!("artifact check failed ({})", issue_summary(&report)),
            ));
        }
        Ok(())
    }
}
