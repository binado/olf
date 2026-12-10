use std::fmt::Write as _;

use anyhow::{Context, Result};
use selo::{Counts, Digest, Reason, RelPath, Status};
use serde::Serialize;

use super::TexvMeta;

/// The result of `texv artifact check`. Paths of outputs are relative to the
/// subtree; source paths in `reasons` are relative to the repository root.
#[derive(Debug, Serialize)]
pub(crate) struct Report {
    pub(crate) prefix: String,
    pub(crate) lockfile: String,
    #[serde(flatten)]
    pub(crate) counts: Counts,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) rebuild_order: Vec<String>,
    /// Whether some output in `rebuild_order` is a source of another one.
    pub(crate) rebuild_dependencies: bool,
    pub(crate) entries: Vec<EntryReport>,
}

#[derive(Debug, Serialize)]
pub(crate) struct EntryReport {
    pub(crate) path: String,
    pub(crate) status: Status,
    pub(crate) digest: Digest,
    pub(crate) git_rev: String,
    pub(crate) dirty: bool,
    pub(crate) generated_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) reasons: Vec<Reason>,
}

/// Counts and the non-fresh artifacts in rebuild order, for `texv status`.
#[derive(Debug, Serialize)]
pub(crate) struct Summary {
    #[serde(flatten)]
    pub(crate) counts: Counts,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) issues: Vec<Issue>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Issue {
    pub(crate) path: String,
    pub(crate) status: Status,
}

/// An output path relative to the subtree. Loading the lockfile checks that
/// every output is inside it.
fn local(prefix: &RelPath, repo: &RelPath) -> String {
    repo.as_str()
        .strip_prefix(prefix.as_str())
        .and_then(|rest| rest.strip_prefix('/'))
        .unwrap_or(repo.as_str())
        .to_owned()
}

impl Report {
    pub(super) fn new(
        prefix: &RelPath,
        lockfile: &RelPath,
        report: selo::Report<TexvMeta>,
    ) -> Self {
        let entries = report
            .entries
            .into_iter()
            .map(|entry| {
                let meta = entry.recorded.meta;
                EntryReport {
                    path: local(prefix, &entry.path),
                    status: entry.status,
                    digest: entry.recorded.digest,
                    git_rev: meta.git_rev.to_string(),
                    dirty: meta.dirty,
                    generated_at: entry.recorded.generated_at.to_string(),
                    command: meta.command,
                    note: meta.note,
                    reasons: entry.reasons,
                }
            })
            .collect();
        Self {
            prefix: prefix.to_string(),
            lockfile: lockfile.to_string(),
            counts: report.counts,
            rebuild_order: report
                .rebuild_order
                .into_iter()
                .map(|path| local(prefix, &path))
                .collect(),
            rebuild_dependencies: report.rebuild_dependencies,
            entries,
        }
    }

    pub(super) fn empty(prefix: &RelPath, lockfile: &RelPath) -> Self {
        Self {
            prefix: prefix.to_string(),
            lockfile: lockfile.to_string(),
            counts: Counts::default(),
            rebuild_order: Vec::new(),
            rebuild_dependencies: false,
            entries: Vec::new(),
        }
    }

    pub(crate) fn has_issues(&self) -> bool {
        self.counts.total != self.counts.fresh
    }

    pub(crate) fn summary(&self) -> Summary {
        let issues = self
            .rebuild_order
            .iter()
            .filter_map(|path| {
                self.entries
                    .iter()
                    .find(|entry| &entry.path == path)
                    .map(|entry| Issue {
                        path: path.clone(),
                        status: entry.status,
                    })
            })
            .collect();
        Summary {
            counts: self.counts,
            issues,
        }
    }
}

pub(crate) fn report_json(report: &Report) -> Result<String> {
    serde_json::to_string_pretty(report).context("could not format artifact report JSON")
}

pub(crate) fn counts_line(counts: &Counts) -> String {
    format!(
        "{} total ({} fresh, {} stale, {} drifted, {} tainted, {} missing)",
        counts.total, counts.fresh, counts.stale, counts.drifted, counts.tainted, counts.missing
    )
}

pub(crate) fn issue_summary(counts: &Counts) -> String {
    [
        Status::Stale,
        Status::Drifted,
        Status::Tainted,
        Status::Missing,
    ]
    .into_iter()
    .filter(|&status| counts.get(status) > 0)
    .map(|status| format!("{} {status}", counts.get(status)))
    .collect::<Vec<_>>()
    .join(", ")
}

fn reason_text(reason: &Reason) -> String {
    match reason {
        Reason::SourceModified { path } => format!("{path} (modified)"),
        Reason::SourceMissing { path } => format!("{path} (missing)"),
        Reason::UpstreamStale { path } => format!("{path} (stale)"),
        Reason::UpstreamDrifted { path } => format!("{path} (drifted)"),
        Reason::UpstreamTainted { path } => format!("{path} (tainted)"),
        Reason::ValueChanged { name } => format!("value {name} (changed)"),
    }
}

pub(crate) fn report_text(report: &Report) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "lockfile: {}", report.lockfile);
    let _ = writeln!(out, "summary: {}", counts_line(&report.counts));
    if report.rebuild_dependencies && !report.rebuild_order.is_empty() {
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
        if !entry.reasons.is_empty() {
            let details: Vec<String> = entry.reasons.iter().map(reason_text).collect();
            let _ = write!(out, " [sources: {}]", details.join(", "));
        }
        out.push('\n');
    }
    if out.ends_with('\n') {
        out.pop();
    }
    out
}
