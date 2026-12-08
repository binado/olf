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
    git.run(
        &["check-ref-format", &format!("refs/heads/{}", cli.branch)],
        "invalid branch name",
    )?;
    ensure!(!cli.branch.starts_with('-'), "invalid branch name");
    git.token = config::token(&git.root)?;

    let remote_ref = format!("refs/heads/{}", cli.branch);
    match cli.command {
        Action::Init { directory } => {
            let prefix = subtree_prefix(&directory)?;
            git.run(
                &["subtree", "add", &prefix, "--", &target, &remote_ref],
                "subtree add failed",
            )
        }
        Action::Sync { push, prefix } => {
            let prefix = subtree_prefix(&prefix)?;
            git.run(
                &[
                    "subtree",
                    "pull",
                    &prefix,
                    "-m",
                    "chore: merge Overleaf",
                    "--",
                    &target,
                    &remote_ref,
                ],
                "subtree pull failed",
            )?;
            if push {
                git.run(
                    &[
                        "subtree",
                        "push",
                        &prefix,
                        "--",
                        &target,
                        &format!("HEAD:{}", cli.branch),
                    ],
                    "subtree push failed",
                )?;
            }
            Ok(())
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

fn subtree_prefix(directory: &str) -> Result<String> {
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
    Ok(format!("--prefix={}", parts.join("/")))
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
