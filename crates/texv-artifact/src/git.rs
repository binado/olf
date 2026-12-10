use std::{
    collections::HashSet,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result, ensure};

pub(super) fn head_oid(root: &Path) -> Result<String> {
    let output = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "--verify", "HEAD"])
        .stderr(Stdio::inherit())
        .output()
        .context("could not run Git")?;
    ensure!(
        output.status.success(),
        "repository must have at least one commit before recording artifacts ({})",
        output.status
    );
    Ok(String::from_utf8(output.stdout)
        .context("Git output must be UTF-8")?
        .trim()
        .to_owned())
}

pub(super) fn workspace_dirty(
    root: &Path,
    excluded_repo_paths: &HashSet<String>,
    source_repo_paths: &[String],
) -> Result<bool> {
    let output = Command::new("git")
        .current_dir(root)
        .args([
            "-c",
            "core.quotepath=false",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
        ])
        .output()
        .context("could not inspect workspace status")?;
    ensure!(
        output.status.success(),
        "could not inspect workspace status ({})",
        output.status
    );
    let source_set: HashSet<&str> = source_repo_paths.iter().map(String::as_str).collect();
    let mut fields = output.stdout.split(|byte| *byte == 0);
    while let Some(chunk) = fields.next() {
        if chunk.is_empty() {
            continue;
        }
        let entry = String::from_utf8(chunk.to_vec()).context("Git output must be UTF-8")?;
        if entry.len() < 4 {
            continue;
        }
        let status = &entry[..2];
        let path = &entry[3..];
        let is_rename_or_copy = matches!(
            (status.as_bytes()[0], status.as_bytes()[1]),
            (b'R' | b'C', _) | (_, b'R' | b'C')
        );
        let orig_path = if is_rename_or_copy {
            fields
                .next()
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
        } else {
            None
        };

        if excluded_repo_paths.contains(path)
            && orig_path.is_none_or(|orig| excluded_repo_paths.contains(orig))
        {
            continue;
        }
        if status == "??" {
            if source_set.contains(path) {
                return Ok(true);
            }
        } else if status != "!!" {
            return Ok(true);
        }
    }
    Ok(false)
}
