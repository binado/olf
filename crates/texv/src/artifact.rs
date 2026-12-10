use std::{fmt::Write as _, path::Path};

use anyhow::{Context, Result, anyhow};
use texv_artifact::{ArtifactReport, ArtifactStore, ArtifactSummary, ExistingSources};

use crate::shell::shell_word;

pub(crate) fn store<'a>(root: &'a Path, prefix: &'a str) -> ArtifactStore<'a> {
    ArtifactStore::new(root, prefix, "texv.lock")
        .with_lockfile_header("# Managed by texv; do not edit by hand.")
}

pub(crate) fn report_json(report: &ArtifactReport) -> Result<String> {
    serde_json::to_string_pretty(report).context("could not format artifact report JSON")
}

pub(crate) fn counts_line(summary: &ArtifactSummary) -> String {
    format!(
        "{} total ({} fresh, {} stale, {} drifted, {} dirty, {} missing)",
        summary.total,
        summary.fresh,
        summary.stale,
        summary.drifted,
        summary.dirty,
        summary.missing
    )
}

pub(crate) fn issue_summary(report: &ArtifactReport) -> String {
    let mut parts = Vec::new();
    if report.stale > 0 {
        parts.push(format!("{} stale", report.stale));
    }
    if report.drifted > 0 {
        parts.push(format!("{} drifted", report.drifted));
    }
    if report.dirty > 0 {
        parts.push(format!("{} dirty", report.dirty));
    }
    if report.missing > 0 {
        parts.push(format!("{} missing", report.missing));
    }
    parts.join(", ")
}

pub(crate) fn report_text(report: &ArtifactReport) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "lockfile: {}", report.lockfile);
    let _ = writeln!(out, "summary: {}", counts_line(&report.summary()));
    if report.has_rebuild_dependencies() && !report.rebuild_order.is_empty() {
        let _ = writeln!(out, "rebuild-order: {}", report.rebuild_order.join(", "));
    }
    for entry in &report.entries {
        let short_rev = &entry.git_rev[..entry.git_rev.len().min(7)];
        let _ = write!(
            out,
            "{}\t{} (rev {}, at {}",
            entry.status, entry.path, short_rev, entry.generated_at
        );
        if entry.dirty {
            out.push_str(", dirty-built");
        }
        out.push(')');
        if !entry.changed_sources.is_empty() {
            let details: Vec<String> = entry
                .changed_sources
                .iter()
                .map(|change| format!("{} ({})", change.path, change.reason))
                .collect();
            let _ = write!(out, " [sources: {}]", details.join(", "));
        }
        out.push('\n');
    }
    if out.ends_with('\n') {
        out.pop();
    }
    out
}

pub(crate) enum RerecordAction<'a> {
    Record {
        command: Option<&'a str>,
        note: Option<&'a str>,
    },
    Run {
        note: Option<&'a str>,
        cmd: &'a [String],
    },
}

pub(crate) fn rerecord_error(
    error: anyhow::Error,
    project: Option<&str>,
    prefix: &str,
    action: &RerecordAction<'_>,
) -> anyhow::Error {
    let Some(existing) = error.downcast_ref::<ExistingSources>() else {
        return error;
    };
    let count = existing.sources.len();
    let noun = if count == 1 { "source" } else { "sources" };
    let suggested = format_rerecord_suggestion(project, prefix, existing, action);
    anyhow!(
        "artifact '{}' already tracks {count} {noun}; pass --source to update them or --force to drop them\nhint: re-record with the existing sources:\n  {suggested}",
        existing.path
    )
}

fn format_rerecord_suggestion(
    project: Option<&str>,
    prefix: &str,
    existing: &ExistingSources,
    action: &RerecordAction<'_>,
) -> String {
    let mut parts = Vec::new();
    parts.push("texv".to_owned());
    if let Some(project) = project {
        parts.push("--project".to_owned());
        parts.push(shell_word(project));
    }
    parts.push("artifact".to_owned());
    match action {
        RerecordAction::Record { command, note } => {
            parts.push("record".to_owned());
            if prefix != "paper" {
                parts.push("--prefix".to_owned());
                parts.push(shell_word(prefix));
            }
            parts.push(shell_word(&format!("{prefix}/{}", existing.path)));
            for source in &existing.sources {
                parts.push("--source".to_owned());
                parts.push(shell_word(source));
            }
            if let Some(command) = command {
                parts.push("--command".to_owned());
                parts.push(shell_word(command));
            }
            if let Some(note) = note {
                parts.push("--note".to_owned());
                parts.push(shell_word(note));
            }
        }
        RerecordAction::Run { note, cmd } => {
            parts.push("run".to_owned());
            if prefix != "paper" {
                parts.push("--prefix".to_owned());
                parts.push(shell_word(prefix));
            }
            parts.push("--out".to_owned());
            parts.push(shell_word(&format!("{prefix}/{}", existing.path)));
            for source in &existing.sources {
                parts.push("--source".to_owned());
                parts.push(shell_word(source));
            }
            if let Some(note) = note {
                parts.push("--note".to_owned());
                parts.push(shell_word(note));
            }
            parts.push("--".to_owned());
            for arg in *cmd {
                parts.push(shell_word(arg));
            }
        }
    }
    parts.join(" ")
}
