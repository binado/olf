use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;

use crate::artifact::{Summary, counts_line};

#[derive(Debug, PartialEq, Eq, Serialize)]
pub(crate) struct FileChange {
    pub(crate) status: String,
    pub(crate) path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) previous_path: Option<String>,
}

impl FileChange {
    fn display(&self) -> String {
        match &self.previous_path {
            Some(previous) => format!("{}\t{previous} -> {}", self.status, self.path),
            None => format!("{}\t{}", self.status, self.path),
        }
    }
}

#[derive(Debug, Serialize)]
#[allow(clippy::struct_excessive_bools)]
pub(crate) struct Preview {
    pub(crate) provider: String,
    pub(crate) target: String,
    pub(crate) prefix: String,
    pub(crate) branch: String,
    pub(crate) upstream: String,
    pub(crate) last_sync: String,
    pub(crate) incoming_commits: u64,
    pub(crate) incoming: Vec<FileChange>,
    pub(crate) outgoing: Vec<FileChange>,
    pub(crate) would_conflict: bool,
    pub(crate) conflict_files: Vec<String>,
    pub(crate) would_publish: bool,
    pub(crate) worktree_dirty: bool,
    pub(crate) detached_head: bool,
    pub(crate) unfinished: Option<String>,
    pub(crate) conflict_markers: Vec<String>,
    pub(crate) staged_changes: bool,
    pub(crate) refusal: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) artifacts: Option<Summary>,
}

/// Why `texv sync` would refuse before contacting the upstream. Staged changes are
/// omitted: only `sync --push` refuses them, and dry-run reports that on the
/// push line.
pub(crate) fn sync_refusal(
    detached_head: bool,
    unfinished: Option<&str>,
    conflict_markers: &[String],
) -> Option<String> {
    if unfinished == Some("merge") {
        Some("merge in progress".to_owned())
    } else if unfinished == Some("rebase") {
        Some("rebase in progress".to_owned())
    } else if !conflict_markers.is_empty() {
        Some("conflict markers".to_owned())
    } else if detached_head {
        Some("detached HEAD".to_owned())
    } else {
        None
    }
}

impl Preview {
    pub(crate) fn to_json(&self) -> Result<String> {
        serde_json::to_string_pretty(self).context("could not format status JSON")
    }

    pub(crate) fn status_text(&self) -> String {
        let mut text = String::new();
        self.write_summary(&mut text);
        finish(text)
    }

    pub(crate) fn dry_run_text(
        &self,
        push: bool,
        incoming_diff: &str,
        outgoing_diff: &str,
        publish_message: Option<&str>,
    ) -> String {
        let mut text = String::new();
        text.push_str(if push {
            "dry-run: sync --push\n"
        } else {
            "dry-run: sync\n"
        });
        self.write_summary(&mut text);
        text.push_str("push: ");
        text.push_str(self.push_action(push));
        text.push('\n');
        if let Some(message) = publish_message {
            text.push_str("\npublish-message:\n");
            text.push_str(message.trim_end_matches(['\n', '\r']));
            text.push('\n');
        }
        text.push_str("\nincoming diff:\n");
        push_diff(&mut text, incoming_diff);
        text.push_str("\noutgoing diff:\n");
        push_diff(&mut text, outgoing_diff);
        finish(text)
    }

    pub(crate) fn would_push(&self) -> bool {
        self.push_action(true) == "would push"
    }

    fn write_summary(&self, text: &mut String) {
        push_line(text, &format!("provider: {}", self.provider));
        push_line(text, &format!("target: {}", self.target));
        push_line(text, &format!("prefix: {}", self.prefix));
        push_line(text, &format!("branch: {}", self.branch));
        push_line(text, &format!("upstream: {}", self.upstream));
        push_line(text, &format!("last-sync: {}", self.last_sync));
        push_line(
            text,
            &format!("incoming-commits: {}", self.incoming_commits),
        );
        push_changes(text, "incoming", &self.incoming);
        push_changes(text, "outgoing", &self.outgoing);
        if self.would_conflict && self.conflict_files.is_empty() {
            push_line(text, "conflicts: yes");
        } else {
            push_paths(text, "conflicts", &self.conflict_files);
        }
        push_line(
            text,
            &format!(
                "would-publish: {}",
                if self.would_publish { "yes" } else { "no" }
            ),
        );
        push_line(
            text,
            &format!(
                "worktree: {}",
                if self.worktree_dirty {
                    "dirty"
                } else {
                    "clean"
                }
            ),
        );
        push_line(
            text,
            &format!(
                "detached-head: {}",
                if self.detached_head { "yes" } else { "no" }
            ),
        );
        push_line(
            text,
            &format!(
                "unfinished: {}",
                self.unfinished.as_deref().unwrap_or("none")
            ),
        );
        push_paths(text, "conflict-markers", &self.conflict_markers);
        push_line(
            text,
            &format!(
                "staged-changes: {}",
                if self.staged_changes { "yes" } else { "no" }
            ),
        );
        push_line(
            text,
            &format!("refusal: {}", self.refusal.as_deref().unwrap_or("none")),
        );
        if let Some(artifacts) = &self.artifacts {
            push_line(
                text,
                &format!("artifacts: {}", counts_line(&artifacts.counts)),
            );
            for issue in &artifacts.issues {
                push_line(text, &format!("  {}\t{}", issue.status, issue.path));
            }
        }
    }

    fn push_action(&self, push: bool) -> &'static str {
        if !push {
            "no"
        } else if self.unfinished.as_deref() == Some("merge") {
            "blocked; a merge is in progress"
        } else if self.unfinished.as_deref() == Some("rebase") {
            "blocked; a rebase is in progress"
        } else if !self.conflict_markers.is_empty() {
            "blocked; the subtree contains conflict markers"
        } else if self.detached_head {
            "blocked; HEAD is detached"
        } else if self.staged_changes {
            "blocked; the index has staged changes"
        } else if self.worktree_dirty {
            "blocked; worktree has uncommitted changes"
        } else if self.would_conflict {
            "blocked; the merge would conflict"
        } else if self.would_publish {
            "would push"
        } else {
            "nothing to publish"
        }
    }
}

pub(crate) fn parse_name_status(raw: &str) -> Result<Vec<FileChange>> {
    let raw = raw.trim_end_matches(['\n', '\r']);
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let mut parts: Vec<&str> = raw.split('\0').collect();
    if parts.last() == Some(&"") {
        parts.pop();
    }
    let mut changes = Vec::new();
    let mut index = 0;
    while index < parts.len() {
        let status = parts[index];
        index += 1;
        if status.is_empty() {
            bail!("incomplete record in diff output");
        }
        if is_rename(status) {
            let (Some(previous), Some(path)) = (parts.get(index), parts.get(index + 1)) else {
                bail!("incomplete rename record in diff output");
            };
            index += 2;
            changes.push(FileChange {
                status: status.to_owned(),
                path: (*path).to_owned(),
                previous_path: Some((*previous).to_owned()),
            });
        } else {
            let Some(path) = parts.get(index) else {
                bail!("incomplete record in diff output");
            };
            index += 1;
            changes.push(FileChange {
                status: status.to_owned(),
                path: (*path).to_owned(),
                previous_path: None,
            });
        }
    }
    Ok(changes)
}

pub(crate) fn parse_merge_tree(raw: &str) -> Result<(String, Vec<String>)> {
    let raw = raw.trim_matches(['\n', '\r', '\0']);
    ensure!(!raw.is_empty(), "could not preview the subtree merge");
    let mut parts = raw.split('\0').filter(|part| !part.is_empty());
    let tree = parts
        .next()
        .context("could not preview the subtree merge")?;
    ensure!(is_oid(tree), "could not preview the subtree merge");
    Ok((tree.to_owned(), parts.map(str::to_owned).collect()))
}

pub(crate) fn relative_to_prefix(directory: &str, path: &str) -> String {
    path.strip_prefix(directory)
        .and_then(|rest| rest.strip_prefix('/'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(path)
        .to_owned()
}

fn push_changes(text: &mut String, label: &str, changes: &[FileChange]) {
    if changes.is_empty() {
        push_line(text, &format!("{label}: none"));
        return;
    }
    push_line(text, &format!("{label}:"));
    for change in changes {
        push_line(text, &change.display());
    }
}

fn push_paths(text: &mut String, label: &str, paths: &[String]) {
    if paths.is_empty() {
        push_line(text, &format!("{label}: none"));
        return;
    }
    push_line(text, &format!("{label}:"));
    for path in paths {
        push_line(text, path);
    }
}

fn push_diff(text: &mut String, diff: &str) {
    if diff.trim().is_empty() {
        text.push_str("(none)\n");
        return;
    }
    text.push_str(diff);
    if !diff.ends_with('\n') {
        text.push('\n');
    }
}

fn push_line(text: &mut String, line: &str) {
    text.push_str(line);
    text.push('\n');
}

fn finish(mut text: String) -> String {
    if text.ends_with('\n') {
        text.pop();
    }
    text
}

fn is_rename(status: &str) -> bool {
    matches!(status.chars().next(), Some('R' | 'C'))
}

fn is_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Preview {
        Preview {
            provider: "git".into(),
            target: "overleaf".into(),
            prefix: "paper".into(),
            branch: "refs/heads/main".into(),
            upstream: "a".repeat(40),
            last_sync: "b".repeat(40),
            incoming_commits: 1,
            incoming: vec![FileChange {
                status: "M".into(),
                path: "main.tex".into(),
                previous_path: None,
            }],
            outgoing: vec![FileChange {
                status: "R100".into(),
                path: "new.tex".into(),
                previous_path: Some("old.tex".into()),
            }],
            would_conflict: true,
            conflict_files: vec!["main.tex".into()],
            would_publish: false,
            worktree_dirty: true,
            detached_head: false,
            unfinished: None,
            conflict_markers: Vec::new(),
            staged_changes: false,
            refusal: None,
            artifacts: None,
        }
    }

    #[test]
    fn parses_name_status_records() {
        let changes = parse_name_status("M\0main.tex\0A\0local.tex\0").unwrap();
        assert_eq!(
            changes,
            vec![
                FileChange {
                    status: "M".into(),
                    path: "main.tex".into(),
                    previous_path: None,
                },
                FileChange {
                    status: "A".into(),
                    path: "local.tex".into(),
                    previous_path: None,
                },
            ]
        );
        assert_eq!(
            parse_name_status("R100\0old.tex\0new.tex\0\n").unwrap(),
            vec![FileChange {
                status: "R100".into(),
                path: "new.tex".into(),
                previous_path: Some("old.tex".into()),
            }]
        );
        assert_eq!(parse_name_status("").unwrap().as_slice(), []);
        assert!(parse_name_status("M\0").is_err());
    }

    #[test]
    fn parses_merge_tree_output() {
        let oid = "a".repeat(40);
        assert_eq!(
            parse_merge_tree(&format!("{oid}\n")).unwrap(),
            (oid.clone(), Vec::new())
        );
        assert_eq!(
            parse_merge_tree(&format!("{oid}\0paper/main.tex\0")).unwrap(),
            (oid, vec!["paper/main.tex".into()])
        );
        assert!(parse_merge_tree("not-a-tree\n").is_err());
    }

    #[test]
    fn strips_only_a_full_prefix_component() {
        assert_eq!(relative_to_prefix("paper", "paper/main.tex"), "main.tex");
        assert_eq!(
            relative_to_prefix("docs/my paper", "docs/my paper/main.tex"),
            "main.tex"
        );
        assert_eq!(relative_to_prefix("paper", "paper-draft"), "paper-draft");
        assert_eq!(
            relative_to_prefix("docs/my paper", "docs/my paper2/file.tex"),
            "docs/my paper2/file.tex"
        );
    }

    #[test]
    fn status_and_dry_run_text_cover_the_preview() {
        let preview = sample();
        assert_eq!(
            preview.status_text(),
            format!(
                "\
provider: git
target: overleaf
prefix: paper
branch: refs/heads/main
upstream: {upstream}
last-sync: {last_sync}
incoming-commits: 1
incoming:
M	main.tex
outgoing:
R100	old.tex -> new.tex
conflicts:
main.tex
would-publish: no
worktree: dirty
detached-head: no
unfinished: none
conflict-markers: none
staged-changes: no
refusal: none",
                upstream = "a".repeat(40),
                last_sync = "b".repeat(40),
            )
        );
        let dry_run = preview.dry_run_text(true, "diff --git a/main.tex b/main.tex\n", "", None);
        assert!(dry_run.starts_with("dry-run: sync --push\n"));
        assert!(dry_run.contains("\npush: blocked; worktree has uncommitted changes\n"));
        assert!(dry_run.contains("\nincoming diff:\ndiff --git a/main.tex b/main.tex\n"));
        assert!(!dry_run.contains("publish-message:"));
        assert!(dry_run.ends_with("\noutgoing diff:\n(none)"));
        let with_message =
            preview.dry_run_text(true, "", "", Some("Subject\n\ntexv-source: abc\n"));
        assert!(
            with_message
                .contains("\npublish-message:\nSubject\n\ntexv-source: abc\n\nincoming diff:\n")
        );
        assert_eq!(preview.push_action(false), "no");
    }

    #[test]
    fn json_uses_subtree_paths_and_omits_empty_rename_sources() {
        let value: serde_json::Value = serde_json::from_str(&sample().to_json().unwrap()).unwrap();
        assert_eq!(value["provider"].as_str(), Some("git"));
        assert_eq!(value["incoming_commits"].as_u64(), Some(1));
        assert_eq!(value["would_conflict"].as_bool(), Some(true));
        assert_eq!(value["would_publish"].as_bool(), Some(false));
        assert_eq!(value["worktree_dirty"].as_bool(), Some(true));
        assert!(value["incoming"][0].get("previous_path").is_none());
        assert_eq!(
            value["outgoing"][0]["previous_path"].as_str(),
            Some("old.tex")
        );
        assert_eq!(value["conflict_files"][0].as_str(), Some("main.tex"));
        assert_eq!(value["detached_head"].as_bool(), Some(false));
        assert!(value["unfinished"].is_null());
        assert_eq!(
            value["conflict_markers"].as_array().unwrap().as_slice(),
            [] as [serde_json::Value; 0]
        );
        assert_eq!(value["staged_changes"].as_bool(), Some(false));
        assert!(value["refusal"].is_null());
    }

    #[test]
    fn push_action_reports_guards_before_the_merge() {
        let mut preview = sample();
        preview.worktree_dirty = false;
        preview.would_conflict = false;
        preview.would_publish = true;
        preview.detached_head = true;
        assert_eq!(preview.push_action(true), "blocked; HEAD is detached");
        assert_eq!(preview.push_action(false), "no");

        preview.conflict_markers = vec!["main.tex".into()];
        assert_eq!(
            preview.push_action(true),
            "blocked; the subtree contains conflict markers"
        );

        preview.unfinished = Some("rebase".into());
        assert_eq!(
            preview.push_action(true),
            "blocked; a rebase is in progress"
        );

        preview.unfinished = Some("merge".into());
        assert_eq!(preview.push_action(true), "blocked; a merge is in progress");

        preview.unfinished = None;
        preview.conflict_markers.clear();
        preview.detached_head = false;
        preview.staged_changes = true;
        assert_eq!(
            preview.push_action(true),
            "blocked; the index has staged changes"
        );
    }
}
