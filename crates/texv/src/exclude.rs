//! Managed block in `.git/info/exclude`, replaced in place on each update.

pub const BLOCK_START: &str = "# >>> texv (managed by texv; edits inside are overwritten)";
pub const BLOCK_END: &str = "# <<< texv";

/// Patterns texv owns inside the managed block. `.env` can hold provider tokens.
/// The rest are LaTeX build artifacts that should not show up in `git status`
/// or be published back to the upstream repository.
pub const PATTERNS: &[&str] = &[
    ".env",
    "*.aux",
    "*.log",
    "*.out",
    "*.toc",
    "*.lof",
    "*.lot",
    "*.fls",
    "*.fdb_latexmk",
    "*.synctex.gz",
    "*.bbl",
    "*.blg",
    "*.bcf",
    "*.run.xml",
    "*.xdv",
    "*.nav",
    "*.snm",
    "*.vrb",
];

pub fn is_latex_artifact(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    PATTERNS.iter().any(|pattern| {
        let Some(suffix) = pattern.strip_prefix('*') else {
            return false;
        };
        !suffix.is_empty() && name.ends_with(suffix)
    })
}

/// Replace texv's block with `lines`, preserving every other line.
pub fn replace_block(existing: &str, lines: &[&str]) -> String {
    let mut block = String::new();
    block.push_str(BLOCK_START);
    block.push('\n');
    for line in lines {
        block.push_str(line);
        block.push('\n');
    }
    block.push_str(BLOCK_END);
    block.push('\n');

    if let Some(start) = existing.find(BLOCK_START) {
        if let Some(end_rel) = existing[start..].find(BLOCK_END) {
            let end = start + end_rel + BLOCK_END.len();
            let rest = existing[end..]
                .strip_prefix('\n')
                .unwrap_or(&existing[end..]);
            let mut updated = String::with_capacity(start + block.len() + rest.len());
            updated.push_str(&existing[..start]);
            updated.push_str(&block);
            updated.push_str(rest);
            return updated;
        }
    }

    let mut updated = String::with_capacity(existing.len() + block.len() + 1);
    updated.push_str(existing);
    if !existing.is_empty() && !existing.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(&block);
    updated
}
