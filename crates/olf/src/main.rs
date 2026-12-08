mod cli;
mod config;

use std::{
    collections::{HashMap, HashSet},
    path::{Component, Path, PathBuf},
    process::{Command, ExitCode},
};

use anyhow::{Context, Result, ensure};
use clap::Parser;

use cli::{Cli, Command as Action};
use config::TOKEN;

const CREDENTIAL_KEY: &str = "credential.https://git.overleaf.com.helper";
const CREDENTIAL_HELPER: &str = concat!(
    "!f() { if test \"$1\" = get; then ",
    "printf 'username=git\\npassword=%s\\n' \"$OVERLEAF_GIT_TOKEN\"; fi; }; f"
);

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("olf: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    let root = repository_root()?;
    let mut git = Git { root, token: None };
    let target = config::target(&git.root, cli.project_id, cli.remote)?;
    if !target.starts_with("https://git.overleaf.com/") {
        let status = git
            .command()
            .args(["remote", "get-url", "--", &target])
            .stdout(std::process::Stdio::null())
            .status()
            .context("could not check the Git remote")?;
        ensure!(
            status.success(),
            "configure a Git remote or set project_id in olf.toml"
        );
    }
    git.token = config::token(&git.root)?;
    let remote_ref = git.remote_branch(&target, cli.branch.as_deref())?;
    match cli.command {
        Action::Init { directory } => {
            let directory = subtree_directory(&directory)?;
            let prefix = format!("--prefix={directory}");
            git.run(
                &["subtree", "add", &prefix, "--", &target, &remote_ref],
                "subtree add failed",
            )
        }
        Action::Sync { push, prefix } => {
            git.sync(&target, &remote_ref, &subtree_directory(&prefix)?, push)
        }
    }
}

fn repository_root() -> Result<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .context("could not run Git")?;
    ensure!(output.status.success(), "run olf inside a Git worktree");
    let root = String::from_utf8(output.stdout).context("repository path must be UTF-8")?;
    Ok(PathBuf::from(
        root.trim_end_matches('\n').trim_end_matches('\r'),
    ))
}

fn subtree_directory(directory: &str) -> Result<String> {
    let path = Path::new(directory);
    ensure!(
        !directory.contains(['\n', '\r']) && path.components().all(|component| {
            matches!(component, Component::CurDir)
                || matches!(component, Component::Normal(part) if !part.eq_ignore_ascii_case(".git"))
        }),
        "subtree path must be relative to the repository root"
    );
    let parts: Vec<_> = path
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect();
    ensure!(!parts.is_empty(), "subtree path must name a directory");
    Ok(parts.join("/"))
}

struct Git {
    root: PathBuf,
    token: Option<String>,
}

impl Git {
    fn command(&self) -> Command {
        let mut command = Command::new("git");
        command.current_dir(&self.root);
        if let Some(token) = &self.token {
            command
                .env(TOKEN, token)
                .args(["-c", &format!("{CREDENTIAL_KEY}=")])
                .args(["-c", &format!("{CREDENTIAL_KEY}={CREDENTIAL_HELPER}")]);
        }
        command
    }

    fn remote_branch(&self, target: &str, branch: Option<&str>) -> Result<String> {
        let reference = match branch {
            Some(branch) => format!("refs/heads/{branch}"),
            None => {
                let advertised = self.read(
                    &[
                        "ls-remote",
                        "--symref",
                        "--",
                        target,
                        "HEAD",
                        "refs/heads/*",
                    ],
                    "could not inspect the remote default branch",
                )?;
                let default = advertised.lines().find_map(|line| {
                    let (symbolic, name) = line.split_once('\t')?;
                    let reference = symbolic.strip_prefix("ref: ")?;
                    (name == "HEAD" && reference.starts_with("refs/heads/")).then_some(reference)
                });
                let mut branches = advertised.lines().filter_map(|line| {
                    let (_, reference) = line.split_once('\t')?;
                    reference.starts_with("refs/heads/").then_some(reference)
                });
                match (default, branches.next(), branches.next()) {
                    (Some(reference), _, _) | (None, Some(reference), None) => reference.to_owned(),
                    _ => anyhow::bail!("remote has no unambiguous default branch; pass --branch"),
                }
            }
        };
        self.run(&["check-ref-format", &reference], "invalid branch name")?;
        Ok(reference)
    }

    fn sync(&self, target: &str, reference: &str, directory: &str, push: bool) -> Result<()> {
        let local_tree = format!("HEAD:{directory}");
        ensure!(
            self.read(
                &["cat-file", "-t", &local_tree],
                "subtree directory must exist in HEAD",
            )? == "tree",
            "subtree path must name a committed directory"
        );
        let imports = self.subtree_imports(directory)?;
        if push && !target.starts_with("https://git.overleaf.com/") {
            let fetch_url = self.read(
                &["remote", "get-url", "--", target],
                "could not resolve the remote fetch URL",
            )?;
            let push_urls = self.read(
                &["remote", "get-url", "--push", "--all", "--", target],
                "could not resolve the remote push URL",
            )?;
            ensure!(
                fetch_url == push_urls,
                "sync requires the same fetch and push URL for the selected remote"
            );
        }
        let advertised = self.read(
            &[
                "ls-remote",
                "--exit-code",
                "--refs",
                "--",
                target,
                reference,
            ],
            "could not resolve the selected remote branch",
        )?;
        let upstream = advertised
            .lines()
            .find_map(|line| {
                let (oid, name) = line.split_once('\t')?;
                (name == reference
                    && matches!(oid.len(), 40 | 64)
                    && oid.bytes().all(|byte| byte.is_ascii_hexdigit()))
                .then_some(oid)
            })
            .context("remote did not advertise a commit for the selected branch")?;

        // Fetch the advertised object without updating refs or FETCH_HEAD.
        self.run(
            &[
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--no-recurse-submodules",
                "--refmap=",
                "--",
                target,
                upstream,
            ],
            "subtree fetch failed",
        )?;
        let split = self.current_subtree_import(directory, upstream, &imports)?;
        ensure!(
            self.is_ancestor(&split, upstream)?,
            "remote branch does not descend from the current import of subtree '{directory}'"
        );
        self.run(
            &[
                "subtree",
                "merge",
                &format!("--prefix={directory}"),
                "-m",
                "chore: merge Overleaf",
                "--",
                upstream,
            ],
            "subtree pull failed",
        )?;
        if push {
            self.publish(target, reference, upstream, &local_tree)?;
        }
        Ok(())
    }

    fn current_subtree_import(
        &self,
        directory: &str,
        upstream: &str,
        imports: &HashMap<String, String>,
    ) -> Result<String> {
        let mut pending = vec![self.read(&["rev-parse", "HEAD"], "could not resolve HEAD")?];
        let mut visited = HashSet::new();
        let mut origin = None;
        let missing = || {
            anyhow::anyhow!(
                "no verified full-history import for subtree '{directory}'; squash-imported subtrees are unsupported"
            )
        };

        while let Some(commit) = pending.pop() {
            if !visited.insert(commit.clone()) {
                continue;
            }
            if let Some(split) = imports.get(&commit) {
                ensure!(
                    origin.is_none(),
                    "ambiguous import history for subtree '{directory}'"
                );
                origin = Some(split.clone());
                continue;
            }
            let parents = self.read(
                &["show", "-s", "--format=%P", &commit],
                "could not read subtree ancestry",
            )?;
            let mut continued = false;
            let mut parents = parents.split_whitespace();
            let first = parents.next();
            for parent in first.into_iter().chain(parents) {
                let entry = self.read(
                    &[
                        "--literal-pathspecs",
                        "ls-tree",
                        "--format=%(objecttype)",
                        parent,
                        "--",
                        directory,
                    ],
                    "could not inspect subtree ancestry",
                )?;
                if entry != "tree" {
                    continue;
                }
                // A subtree merge can have an upstream parent whose root
                // also contains a directory with the workspace prefix.
                if let Some(first) = first.filter(|first| *first != parent) {
                    if self.is_ancestor(parent, upstream)?
                        || self
                            .is_publication_parent(&commit, first, parent, directory, upstream)?
                    {
                        continue;
                    }
                }
                pending.push(parent.to_owned());
                continued = true;
            }
            // Crossing a parent without this directory would allow an older,
            // deleted import to authorize publishing the current directory.
            if !continued {
                return Err(missing());
            }
        }
        origin.ok_or_else(missing)
    }

    fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool> {
        let status = self
            .command()
            .args(["merge-base", "--is-ancestor", ancestor, descendant])
            .status()
            .context("could not compare subtree and upstream history")?;
        match status.code() {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => anyhow::bail!("could not compare subtree and upstream history ({status})"),
        }
    }

    fn is_publication_parent(
        &self,
        merge: &str,
        workspace: &str,
        side: &str,
        directory: &str,
        upstream: &str,
    ) -> Result<bool> {
        // A recorded publication may still be local after a failed push.
        // Its sole parent is upstream and its root mirrors the workspace subtree.
        let base = self.read(
            &["show", "-s", "--format=%P", side],
            "could not inspect publication ancestry",
        )?;
        if base.is_empty() || base.contains(' ') || !self.is_ancestor(&base, upstream)? {
            return Ok(false);
        }

        let trees = self.read(
            &[
                "rev-parse",
                &format!("{merge}^{{tree}}"),
                &format!("{workspace}^{{tree}}"),
                &format!("{workspace}:{directory}"),
                &format!("{side}^{{tree}}"),
            ],
            "could not verify the recorded publication trees",
        )?;
        let trees: Vec<_> = trees.lines().collect();
        Ok(matches!(trees.as_slice(), [merge, workspace, subtree, side]
            if merge == workspace && subtree == side))
    }

    fn subtree_imports(&self, directory: &str) -> Result<HashMap<String, String>> {
        let marker = format!("git-subtree-dir: {directory}");
        let candidates = self.read(
            &[
                "log",
                "--merges",
                "--format=%H",
                "--fixed-strings",
                &format!("--grep={marker}"),
                "HEAD",
            ],
            "could not inspect subtree import history",
        )?;
        let mut imports = HashMap::new();
        for commit in candidates.lines() {
            let metadata = self.read(
                &[
                    "show", "-s",
                    "--format=%P%n%(trailers:key=git-subtree-dir,valueonly)%(trailers:key=git-subtree-mainline,valueonly)%(trailers:key=git-subtree-split,valueonly)",
                    commit,
                ],
                "could not read subtree import metadata",
            )?;
            let mut fields = metadata.lines();
            let Some((first, second)) = fields.next().and_then(|parents| parents.split_once(' '))
            else {
                continue;
            };
            if fields.next() != Some(directory)
                || fields.next() != Some(first)
                || fields.next() != Some(second)
                || fields.next().is_some()
            {
                continue;
            }

            // A rejoin can also carry subtree trailers. A full import adds the
            // prefix to its first parent and takes its tree from its second parent.
            let previous = self.read(
                &["--literal-pathspecs", "ls-tree", first, "--", directory],
                "could not inspect the parent of the subtree import",
            )?;
            if !previous.is_empty() {
                continue;
            }
            let trees = self.read(
                &[
                    "rev-parse",
                    &format!("{commit}:{directory}"),
                    &format!("{second}^{{tree}}"),
                ],
                "could not verify the subtree import tree",
            )?;
            if let Some((imported, source)) = trees.split_once('\n') {
                if imported == source {
                    imports.insert(commit.to_owned(), second.to_owned());
                }
            }
        }
        ensure!(
            !imports.is_empty(),
            "no verified full-history import for subtree '{directory}'; squash-imported subtrees are unsupported"
        );
        Ok(imports)
    }

    fn publish(
        &self,
        target: &str,
        reference: &str,
        upstream: &str,
        local_tree: &str,
    ) -> Result<()> {
        let tree = self.read(
            &["rev-parse", "--verify", local_tree],
            "could not resolve the merged subtree tree",
        )?;
        let upstream_tree = self.read(
            &["rev-parse", "--verify", &format!("{upstream}^{{tree}}")],
            "could not resolve the remote tree",
        )?;
        if tree == upstream_tree {
            return Ok(());
        }
        let publication = self.read(
            &[
                "commit-tree",
                &tree,
                "-p",
                upstream,
                "-m",
                "chore: sync from workspace",
            ],
            "could not create the Overleaf commit",
        )?;
        // Record the new upstream ancestry before pushing so the next pull has a
        // common base even if the push succeeds and the process is interrupted.
        self.run(
            &[
                "merge",
                "--no-ff",
                "-s",
                "ours",
                "-m",
                "chore: record Overleaf sync",
                &publication,
            ],
            "could not record the Overleaf commit in the workspace",
        )?;
        self.run(
            &[
                "push",
                "--no-follow-tags",
                "--",
                target,
                &format!("{publication}:{reference}"),
            ],
            "Overleaf push failed",
        )
    }

    fn read(&self, args: &[&str], failure: &str) -> Result<String> {
        let output = self
            .command()
            .args(args)
            .stderr(std::process::Stdio::inherit())
            .output()
            .context("could not run Git")?;
        ensure!(output.status.success(), "{failure} ({})", output.status);
        Ok(String::from_utf8(output.stdout)
            .context("Git output must be UTF-8")?
            .trim()
            .to_owned())
    }

    fn run(&self, args: &[&str], failure: &str) -> Result<()> {
        let status = self
            .command()
            .args(args)
            .status()
            .context("could not run Git")?;
        ensure!(status.success(), "{failure} ({status})");
        Ok(())
    }
}
