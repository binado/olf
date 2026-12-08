mod cli;
mod config;

use std::{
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
        self.run(
            &["fetch", "--no-tags", "--", target, reference],
            "subtree fetch failed",
        )?;
        let upstream = self.read(
            &["rev-parse", "--verify", "FETCH_HEAD^{commit}"],
            "could not resolve fetched commit",
        )?;
        self.read(
            &["merge-base", "HEAD", &upstream],
            "no shared history with the remote; squash-imported subtrees are unsupported",
        )?;
        self.run(
            &[
                "subtree",
                "merge",
                &format!("--prefix={directory}"),
                "-m",
                "chore: merge Overleaf",
                "--",
                &upstream,
            ],
            "subtree pull failed",
        )?;
        if push {
            self.publish(target, reference, &upstream, &local_tree)?;
        }
        Ok(())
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
