use std::{
    collections::HashSet,
    fs,
    path::{Component, Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use selo::RelPath;

/// A recorded output: a repository-relative path inside the subtree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArtifactPath {
    repo: RelPath,
    local_start: usize,
}

impl ArtifactPath {
    /// The output at `repo`, or `None` if it is not inside `prefix`.
    pub(crate) fn new(prefix: &RelPath, repo: RelPath) -> Option<Self> {
        let local = repo
            .as_str()
            .strip_prefix(prefix.as_str())?
            .strip_prefix('/')?;
        let local_start = repo.as_str().len() - local.len();
        Some(Self { repo, local_start })
    }

    /// The path relative to the repository root, as keyed in the lockfile.
    pub(crate) fn repo(&self) -> &RelPath {
        &self.repo
    }

    /// The path relative to the subtree, as shown to users.
    pub(crate) fn local(&self) -> &str {
        &self.repo.as_str()[self.local_start..]
    }
}

/// Resolves command-line paths against a working directory into
/// repository-relative paths.
pub(super) struct Resolver<'a> {
    root: PathBuf,
    cwd: PathBuf,
    prefix: &'a RelPath,
    lockfile: &'a RelPath,
}

impl<'a> Resolver<'a> {
    pub(super) fn new(
        root: &Path,
        cwd: &Path,
        prefix: &'a RelPath,
        lockfile: &'a RelPath,
    ) -> Result<Self> {
        let root = fs::canonicalize(root)
            .with_context(|| format!("could not resolve '{}'", root.display()))?;
        let cwd = fs::canonicalize(cwd)
            .with_context(|| format!("could not resolve working directory '{}'", cwd.display()))?;
        Ok(Self {
            root,
            cwd,
            prefix,
            lockfile,
        })
    }

    fn absolute(&self, input: &Path) -> PathBuf {
        if input.is_absolute() {
            input.to_path_buf()
        } else {
            self.cwd.join(input)
        }
    }

    fn repo_relative(&self, resolved: &Path) -> Option<RelPath> {
        let rel = resolved.strip_prefix(&self.root).ok()?;
        RelPath::try_from(rel).ok()
    }

    fn inside_prefix(&self, input: &Path, resolved: &Path) -> Result<ArtifactPath> {
        self.repo_relative(resolved)
            .and_then(|repo| ArtifactPath::new(self.prefix, repo))
            .ok_or_else(|| {
                anyhow!(
                    "artifact '{}' must live under subtree '{}'",
                    input.display(),
                    self.prefix
                )
            })
    }

    /// Resolve output paths, dropping repeats. With `must_exist`, each must be
    /// a regular file.
    pub(super) fn outputs(
        &self,
        inputs: &[PathBuf],
        must_exist: bool,
    ) -> Result<Vec<ArtifactPath>> {
        ensure!(!inputs.is_empty(), "at least one output path is required");
        let mut resolved = Vec::with_capacity(inputs.len());
        for input in inputs {
            let output = self.output(input, must_exist)?;
            if !resolved.contains(&output) {
                resolved.push(output);
            }
        }
        Ok(resolved)
    }

    fn output(&self, input: &Path, must_exist: bool) -> Result<ArtifactPath> {
        let candidate = self.absolute(input);
        let resolved = if must_exist {
            let meta = fs::metadata(&candidate)
                .with_context(|| format!("artifact '{}' does not exist", input.display()))?;
            ensure!(
                meta.is_file(),
                "artifact '{}' must be a regular file",
                input.display()
            );
            fs::canonicalize(&candidate)
                .with_context(|| format!("could not resolve artifact '{}'", input.display()))?
        } else {
            normalize_lexical(&candidate)?
        };
        let output = self.inside_prefix(input, &resolved)?;
        ensure!(
            output.repo() != self.lockfile,
            "cannot track '{}' as an artifact",
            self.lockfile
        );
        Ok(output)
    }

    /// Resolve existing source files anywhere in the repository outside
    /// `.git`, dropping repeats.
    pub(super) fn sources(&self, inputs: &[PathBuf]) -> Result<Vec<RelPath>> {
        let mut seen = HashSet::new();
        let mut resolved = Vec::with_capacity(inputs.len());
        for input in inputs {
            let source = self.source(input)?;
            if seen.insert(source.clone()) {
                resolved.push(source);
            }
        }
        Ok(resolved)
    }

    fn source(&self, input: &Path) -> Result<RelPath> {
        let candidate = self.absolute(input);
        let meta = fs::metadata(&candidate)
            .with_context(|| format!("source '{}' does not exist", input.display()))?;
        ensure!(
            meta.is_file(),
            "source '{}' must be a regular file",
            input.display()
        );
        let resolved = fs::canonicalize(&candidate)
            .with_context(|| format!("could not resolve source '{}'", input.display()))?;
        let source = self.repo_relative(&resolved).ok_or_else(|| {
            anyhow!(
                "source '{}' must live inside the repository root",
                input.display()
            )
        })?;
        ensure!(
            !source.as_str().split('/').any(|part| part == ".git"),
            "source '{}' cannot point inside .git",
            input.display()
        );
        ensure!(
            &source != self.lockfile,
            "cannot track '{}' as a source",
            self.lockfile
        );
        Ok(source)
    }

    /// Resolve an output to remove. A relative path that names a recorded
    /// output under the subtree wins, so entries can be removed by their
    /// subtree path from anywhere, even after the file is gone.
    pub(super) fn recorded_output(
        &self,
        input: &Path,
        is_recorded: impl Fn(&RelPath) -> bool,
    ) -> Result<ArtifactPath> {
        if !input.is_absolute() {
            let direct = normalize_lexical(input)
                .ok()
                .and_then(|normalized| RelPath::try_from(normalized.as_path()).ok())
                .and_then(|local| RelPath::new(format!("{}/{local}", self.prefix)).ok())
                .and_then(|repo| ArtifactPath::new(self.prefix, repo));
            if let Some(direct) = direct.filter(|direct| is_recorded(direct.repo())) {
                return Ok(direct);
            }
        }
        let resolved = normalize_lexical(&self.absolute(input))?;
        self.inside_prefix(input, &resolved)
    }
}

fn normalize_lexical(path: &Path) -> Result<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    bail!("path '{}' escapes its root", path.display());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}
