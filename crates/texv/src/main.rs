mod artifact;
mod cli;
mod config;
mod exclude;
mod message;
mod preview;
mod provider;

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    env, fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
};

use std::fmt::Write as _;

use anyhow::{Context, Result, anyhow, bail, ensure};
use clap::Parser;

use artifact::{
    ArtifactEntry, ArtifactReport, Lockfile, RerecordAction, SourceEntry, check_artifacts,
    check_rerecord_guard, hash_file_sha256, load_lockfile, lockfile_repo_path, now_utc,
    resolve_artifact_path, resolve_remove_key, resolve_source_path, save_lockfile, upsert_entries,
    validate_proposed_dependencies,
};
use cli::{ArtifactCommand, Cli, Command as Action};
use config::ConfigFormat;
use message::Authorship;
use preview::{Preview, parse_merge_tree, parse_name_status, relative_to_prefix};
use provider::{GitCredential, Provider};

const EXIT_DETACHED: u8 = 3;
const EXIT_IN_PROGRESS: u8 = 4;
const EXIT_CONFLICT_MARKERS: u8 = 5;

const CONFLICT_START: &str = r"^<{7,}( |$)";
const CONFLICT_MID: &str = r"^={7,}[[:space:]]*$";
const CONFLICT_END: &str = r"^>{7,}( |$)";

struct ExitError {
    code: u8,
    message: String,
}

impl ExitError {
    fn new(code: u8, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for ExitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<anyhow::Error> for ExitError {
    fn from(error: anyhow::Error) -> Self {
        Self {
            code: 1,
            message: format!("{error:#}"),
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("texv: {error}");
            ExitCode::from(error.code)
        }
    }
}

#[allow(clippy::too_many_lines)]
fn run(cli: Cli) -> Result<(), ExitError> {
    let root = repository_root()?;
    let mut git = Git {
        root,
        credential: None,
    };
    if matches!(cli.command, Action::Artifact { .. }) {
        reject_upstream_flags(&cli)?;
    }
    if let Action::Artifact { command } = cli.command {
        let prefix = config::resolve_prefix(
            &git.root,
            cli.project.as_deref(),
            artifact_prefix(&command).as_deref(),
        )?;
        return run_artifact(&git, cli.project.as_deref(), &prefix, command);
    }
    let prefix = command_prefix(&cli.command);
    let write_config = command_write_config(&cli.command);
    let resolved = config::resolve(
        &git.root,
        config::Overrides {
            provider: cli.provider,
            project: cli.project.as_deref(),
            project_id: cli.project_id.as_deref(),
            remote: cli.remote.as_deref(),
            url: cli.url.as_deref(),
            branch: cli.branch.as_deref(),
            prefix: prefix.as_deref(),
        },
    )?;
    let prepared = match write_config {
        Some(format) => Some(config::prepare_write(&git.root, format, &resolved)?),
        None => None,
    };
    if let Some(remote) = resolved.provider.target().remote_name() {
        let status = git
            .command()
            .args(["remote", "get-url", "--", remote])
            .stdout(std::process::Stdio::null())
            .status()
            .context("could not check the Git remote")?;
        if !status.success() {
            return Err(anyhow!(
                "no Git remote named '{remote}'; add the remote or configure project_id/url"
            )
            .into());
        }
    }
    git.credential = resolved.provider.load_credential(&git.root)?;
    match cli.command {
        Action::Init { .. } => {
            git.ensure_excludes()?;
            git.warn_tracked_artifacts(&resolved.prefix)?;
            let remote_ref =
                git.remote_branch(resolved.provider.target_str(), resolved.branch.as_deref())?;
            let prefix = format!("--prefix={}", resolved.prefix);
            git.run(
                &[
                    "subtree",
                    "add",
                    &prefix,
                    "--",
                    resolved.provider.target_str(),
                    &remote_ref,
                ],
                "subtree add failed",
            )?;
            if let Some(prepared) = &prepared {
                config::commit_prepared(prepared)?;
            }
            Ok(())
        }
        Action::Sync {
            push,
            dry_run,
            message,
            ..
        } => {
            // Reject an empty message before any remote contact.
            let message = match message.as_deref() {
                Some(message) => Some(message::normalize_explicit(message)?),
                None => None,
            };
            // Local repairs and refusals happen before `remote_branch`, which
            // may contact the upstream to resolve the default branch. Status and
            // dry-run report the same conditions without writing excludes or
            // refusing.
            if !dry_run {
                git.ensure_excludes()?;
            }
            git.require_committed_directory(&resolved.prefix)?;
            git.warn_tracked_artifacts(&resolved.prefix)?;
            if !dry_run {
                git.refuse_unsafe_sync(&resolved.prefix, push)?;
            }
            let remote_ref =
                git.remote_branch(resolved.provider.target_str(), resolved.branch.as_deref())?;
            git.sync(
                &resolved.provider,
                &remote_ref,
                &resolved.prefix,
                push,
                dry_run,
                message.as_deref(),
            )?;
            Ok(())
        }
        Action::Status { json, .. } => {
            git.require_committed_directory(&resolved.prefix)?;
            git.warn_tracked_artifacts(&resolved.prefix)?;
            let remote_ref =
                git.remote_branch(resolved.provider.target_str(), resolved.branch.as_deref())?;
            git.status(&resolved.provider, &remote_ref, &resolved.prefix, json)?;
            Ok(())
        }
        Action::Artifact { .. } => unreachable!("handled above"),
    }
}

fn command_prefix(command: &Action) -> Option<String> {
    match command {
        Action::Init {
            prefix, directory, ..
        }
        | Action::Sync {
            prefix, directory, ..
        }
        | Action::Status {
            prefix, directory, ..
        } => prefix.clone().or_else(|| directory.clone()),
        Action::Artifact { command } => artifact_prefix(command),
    }
}

fn artifact_prefix(command: &ArtifactCommand) -> Option<String> {
    match command {
        ArtifactCommand::Record { prefix, .. }
        | ArtifactCommand::Run { prefix, .. }
        | ArtifactCommand::Check { prefix, .. }
        | ArtifactCommand::Remove { prefix, .. } => prefix.clone(),
    }
}

fn reject_upstream_flags(cli: &Cli) -> Result<()> {
    ensure!(
        cli.provider.is_none()
            && cli.project_id.is_none()
            && cli.remote.is_none()
            && cli.url.is_none()
            && cli.branch.is_none(),
        "upstream flags (--provider, --project-id, --remote, --url, --branch) cannot be used with `texv artifact`"
    );
    Ok(())
}

fn command_write_config(command: &Action) -> Option<ConfigFormat> {
    match command {
        Action::Init { write_config, .. } => write_config.map(ConfigFormat::from),
        Action::Sync { .. } | Action::Status { .. } | Action::Artifact { .. } => None,
    }
}

fn run_artifact(
    git: &Git,
    project: Option<&str>,
    prefix: &str,
    command: ArtifactCommand,
) -> Result<(), ExitError> {
    let cwd = env::current_dir().context("could not determine current working directory")?;
    match command {
        ArtifactCommand::Record {
            paths,
            sources,
            command,
            note,
            force,
            ..
        } => {
            record_artifacts(
                git,
                &cwd,
                project,
                prefix,
                &paths,
                &sources,
                command.as_deref(),
                note.as_deref(),
                force,
            )?;
            Ok(())
        }
        ArtifactCommand::Run {
            outs,
            sources,
            note,
            force,
            cmd: run_command,
            ..
        } => {
            run_and_record_artifacts(
                git,
                &cwd,
                project,
                prefix,
                &outs,
                &sources,
                note.as_deref(),
                force,
                &run_command,
            )?;
            Ok(())
        }
        ArtifactCommand::Check { json, strict, .. } => {
            let report = check_artifacts(&git.root, prefix)?;
            match report {
                None => {
                    if json {
                        println!("{}", ArtifactReport::empty(prefix).to_json()?);
                    } else {
                        println!("no artifacts recorded in {}", lockfile_repo_path(prefix));
                    }
                    Ok(())
                }
                Some(report) => {
                    if json {
                        println!("{}", report.to_json()?);
                    } else {
                        println!("{}", report.to_text());
                    }
                    if strict && report.has_issues() {
                        return Err(ExitError::new(
                            1,
                            format!("artifact check failed ({})", report.issue_summary()),
                        ));
                    }
                    Ok(())
                }
            }
        }
        ArtifactCommand::Remove { paths, prune, .. } => {
            remove_artifacts(git, &cwd, prefix, &paths, prune)?;
            Ok(())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn record_artifacts(
    git: &Git,
    cwd: &Path,
    project: Option<&str>,
    prefix: &str,
    paths: &[PathBuf],
    sources: &[PathBuf],
    command: Option<&str>,
    note: Option<&str>,
    force: bool,
) -> Result<()> {
    if let Some(text) = command {
        ensure!(!text.trim().is_empty(), "--command must not be empty");
    }
    if let Some(text) = note {
        ensure!(!text.trim().is_empty(), "--note must not be empty");
    }
    let mut resolved_artifacts = Vec::with_capacity(paths.len());
    let mut seen_artifacts = HashSet::new();
    for path in paths {
        let (rel, full) = resolve_artifact_path(&git.root, cwd, prefix, path, true)?;
        if seen_artifacts.insert(rel.clone()) {
            resolved_artifacts.push((rel, full));
        }
    }
    let resolved_sources = resolve_unique_sources(&git.root, cwd, sources)?;
    let mut lockfile = load_lockfile(&git.root, prefix)?.unwrap_or_else(Lockfile::empty);
    let artifact_keys: Vec<String> = resolved_artifacts
        .iter()
        .map(|(rel, _)| rel.clone())
        .collect();
    let source_keys: Vec<String> = resolved_sources
        .iter()
        .map(|(rel, _)| rel.clone())
        .collect();
    check_rerecord_guard(
        Some(&lockfile),
        &artifact_keys,
        !resolved_sources.is_empty(),
        force,
        project,
        prefix,
        &RerecordAction::Record { command, note },
    )?;
    validate_proposed_dependencies(prefix, &lockfile, &artifact_keys, &source_keys)?;
    let entries = stamp_artifacts(
        git,
        prefix,
        &resolved_artifacts,
        &resolved_sources,
        command,
        note,
    )?;
    upsert_entries(&mut lockfile, entries);
    save_lockfile(&git.root, prefix, &lockfile)?;
    for key in artifact_keys {
        println!("recorded {prefix}/{key}");
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn run_and_record_artifacts(
    git: &Git,
    cwd: &Path,
    project: Option<&str>,
    prefix: &str,
    outs: &[PathBuf],
    sources: &[PathBuf],
    note: Option<&str>,
    force: bool,
    command: &[String],
) -> Result<()> {
    if let Some(text) = note {
        ensure!(!text.trim().is_empty(), "--note must not be empty");
    }
    let mut resolved_outs = Vec::with_capacity(outs.len());
    let mut seen_outs = HashSet::new();
    for out in outs {
        let (rel, full) = resolve_artifact_path(&git.root, cwd, prefix, out, false)?;
        if seen_outs.insert(rel.clone()) {
            resolved_outs.push((rel, full));
        }
    }
    let resolved_sources = resolve_unique_sources(&git.root, cwd, sources)?;
    let mut lockfile = load_lockfile(&git.root, prefix)?.unwrap_or_else(Lockfile::empty);
    let out_keys: Vec<String> = resolved_outs.iter().map(|(rel, _)| rel.clone()).collect();
    let source_keys: Vec<String> = resolved_sources
        .iter()
        .map(|(rel, _)| rel.clone())
        .collect();
    check_rerecord_guard(
        Some(&lockfile),
        &out_keys,
        !resolved_sources.is_empty(),
        force,
        project,
        prefix,
        &RerecordAction::Run { note, cmd: command },
    )?;
    validate_proposed_dependencies(prefix, &lockfile, &out_keys, &source_keys)?;

    let (program, args) = command.split_first().context("command must not be empty")?;
    let status = Command::new(program)
        .args(args)
        .current_dir(cwd)
        .status()
        .with_context(|| format!("could not run '{program}'"))?;
    ensure!(status.success(), "command '{program}' failed ({status})");

    let mut verified_outs = Vec::with_capacity(outs.len());
    let mut seen_verified = HashSet::new();
    for out in outs {
        let (rel, full) = resolve_artifact_path(&git.root, cwd, prefix, out, true)?;
        if seen_verified.insert(rel.clone()) {
            verified_outs.push((rel, full));
        }
    }
    let formatted_cmd = command
        .iter()
        .map(|part| shell_word(part))
        .collect::<Vec<_>>()
        .join(" ");
    let entries = stamp_artifacts(
        git,
        prefix,
        &verified_outs,
        &resolved_sources,
        Some(&formatted_cmd),
        note,
    )?;
    upsert_entries(&mut lockfile, entries);
    save_lockfile(&git.root, prefix, &lockfile)?;
    for key in out_keys {
        println!("recorded {prefix}/{key}");
    }
    Ok(())
}

fn remove_artifacts(
    git: &Git,
    cwd: &Path,
    prefix: &str,
    paths: &[PathBuf],
    prune: bool,
) -> Result<()> {
    ensure!(
        !paths.is_empty() || prune,
        "pass at least one artifact path or --prune"
    );
    let Some(mut lockfile) = load_lockfile(&git.root, prefix)? else {
        if paths.is_empty() && prune {
            println!("no artifacts recorded in {}", lockfile_repo_path(prefix));
            return Ok(());
        }
        bail!("no lockfile found at {}", lockfile_repo_path(prefix));
    };
    let mut removed = Vec::new();
    for path in paths {
        let key = resolve_remove_key(&git.root, cwd, prefix, path, &lockfile)?;
        let before = lockfile.artifact.len();
        lockfile.artifact.retain(|entry| entry.path != key);
        ensure!(
            lockfile.artifact.len() < before,
            "artifact '{key}' is not recorded in {}",
            lockfile_repo_path(prefix)
        );
        removed.push(key);
    }
    if prune {
        let mut pruned = Vec::new();
        lockfile.artifact.retain(|entry| {
            let exists = git.root.join(prefix).join(&entry.path).is_file();
            if !exists {
                pruned.push(entry.path.clone());
            }
            exists
        });
        removed.extend(pruned);
    }
    save_lockfile(&git.root, prefix, &lockfile)?;
    for key in removed {
        println!("removed {prefix}/{key}");
    }
    Ok(())
}

fn resolve_unique_sources(
    root: &Path,
    cwd: &Path,
    sources: &[PathBuf],
) -> Result<Vec<(String, PathBuf)>> {
    let mut resolved = Vec::with_capacity(sources.len());
    let mut seen = HashSet::new();
    for source in sources {
        let (rel, full) = resolve_source_path(root, cwd, source)?;
        if seen.insert(rel.clone()) {
            resolved.push((rel, full));
        }
    }
    Ok(resolved)
}

fn stamp_artifacts(
    git: &Git,
    prefix: &str,
    artifacts: &[(String, PathBuf)],
    sources: &[(String, PathBuf)],
    command: Option<&str>,
    note: Option<&str>,
) -> Result<Vec<ArtifactEntry>> {
    let git_rev = git.head_oid()?;
    let generated_at = now_utc()?;
    let mut excluded_repo_paths: HashSet<String> = artifacts
        .iter()
        .map(|(rel, _)| format!("{prefix}/{rel}"))
        .collect();
    excluded_repo_paths.insert(lockfile_repo_path(prefix));
    let source_repo_paths: Vec<String> = sources.iter().map(|(rel, _)| rel.clone()).collect();
    let dirty = git.workspace_dirty_for_artifacts(&excluded_repo_paths, &source_repo_paths)?;

    let mut source_entries = Vec::with_capacity(sources.len());
    for (rel, full) in sources {
        source_entries.push(SourceEntry {
            path: rel.clone(),
            sha256: hash_file_sha256(full)?,
        });
    }

    let mut entries = Vec::with_capacity(artifacts.len());
    for (rel, full) in artifacts {
        entries.push(ArtifactEntry {
            path: rel.clone(),
            sha256: hash_file_sha256(full)?,
            git_rev: git_rev.clone(),
            dirty,
            generated_at,
            command: command.map(str::to_owned),
            note: note.map(str::to_owned),
            sources: source_entries.clone(),
        });
    }
    Ok(entries)
}

fn repository_root() -> Result<PathBuf> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .context("could not run Git")?;
    ensure!(output.status.success(), "run texv inside a Git worktree");
    let root = String::from_utf8(output.stdout).context("repository path must be UTF-8")?;
    Ok(PathBuf::from(
        root.trim_end_matches('\n').trim_end_matches('\r'),
    ))
}

struct Publication<'a> {
    upstream: &'a str,
    directory: &'a str,
    head: &'a str,
    message: Option<&'a str>,
    imports: &'a HashMap<String, String>,
}

struct Git {
    root: PathBuf,
    credential: Option<GitCredential>,
}

impl Git {
    fn command(&self) -> Command {
        let mut command = Command::new("git");
        command.current_dir(&self.root);
        if let Some(credential) = &self.credential {
            credential.apply(&mut command);
        }
        command
    }

    #[allow(clippy::single_match_else)]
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

    fn sync(
        &self,
        provider: &Provider,
        reference: &str,
        directory: &str,
        push: bool,
        dry_run: bool,
        message: Option<&str>,
    ) -> Result<()> {
        let upstream = self.fetched_upstream(provider, reference, directory, push)?;
        if dry_run {
            return self.print_dry_run(provider, reference, directory, &upstream, push, message);
        }
        // Subjects are taken from this commit, before the pull merge advances HEAD.
        let head = push
            .then(|| self.read(&["rev-parse", "HEAD"], "could not resolve HEAD"))
            .transpose()?;
        let imports = push.then(|| self.subtree_imports(directory)).transpose()?;
        let label = provider.display_label();
        self.run(
            &[
                "subtree",
                "merge",
                &format!("--prefix={directory}"),
                "-m",
                &message::pull_message(directory, &label),
                "--",
                &upstream,
            ],
            "subtree pull failed",
        )?;
        if let (Some(head), Some(imports)) = (head, imports) {
            let local_tree = format!("HEAD:{directory}");
            self.publish(
                provider,
                reference,
                &local_tree,
                &Publication {
                    upstream: &upstream,
                    directory,
                    head: &head,
                    message,
                    imports: &imports,
                },
            )?;
        }
        Ok(())
    }

    fn status(
        &self,
        provider: &Provider,
        reference: &str,
        directory: &str,
        json: bool,
    ) -> Result<()> {
        let upstream = self.fetched_upstream(provider, reference, directory, false)?;
        let preview = self.preview(provider, reference, directory, &upstream)?;
        if json {
            println!("{}", preview.to_json()?);
        } else {
            println!("{}", preview.status_text());
        }
        Ok(())
    }

    fn print_dry_run(
        &self,
        provider: &Provider,
        reference: &str,
        directory: &str,
        upstream: &str,
        push: bool,
        message: Option<&str>,
    ) -> Result<()> {
        let preview = self.preview(provider, reference, directory, upstream)?;
        let head_tree = format!("HEAD:{directory}");
        let incoming_diff = self.read_display(
            &["diff", "--find-renames", &preview.last_sync, upstream],
            "could not diff incoming changes",
        )?;
        let outgoing_diff = self.read_display(
            &["diff", "--find-renames", &preview.last_sync, &head_tree],
            "could not diff outgoing changes",
        )?;
        let publish_message = if push && preview.would_push() {
            let head = self.read(&["rev-parse", "HEAD"], "could not resolve HEAD")?;
            let imports = self.subtree_imports(directory)?;
            // A pull that is already contained in HEAD does not create a commit,
            // so the trailer names HEAD. A pull that merges cannot name that
            // commit yet.
            let source = if self.is_ancestor(upstream, &head)? {
                head.clone()
            } else {
                "<workspace commit after the pull>".to_owned()
            };
            Some(self.publication_message(
                &Publication {
                    upstream,
                    directory,
                    head: &head,
                    message,
                    imports: &imports,
                },
                &source,
            )?)
        } else {
            None
        };
        println!(
            "{}",
            preview.dry_run_text(
                push,
                &incoming_diff,
                &outgoing_diff,
                publish_message.as_deref(),
            )
        );
        Ok(())
    }

    /// Resolve the remote commit after the subtree provenance checks.
    /// The fetch stores the commit object and does not update refs or `FETCH_HEAD`.
    fn fetched_upstream(
        &self,
        provider: &Provider,
        reference: &str,
        directory: &str,
        push: bool,
    ) -> Result<String> {
        let target = provider.target_str();
        self.require_committed_directory(directory)?;
        let imports = self.subtree_imports(directory)?;
        if push {
            if let Some(remote) = provider.target().remote_name() {
                let fetch_url = self.read(
                    &["remote", "get-url", "--", remote],
                    "could not resolve the remote fetch URL",
                )?;
                let push_urls = self.read(
                    &["remote", "get-url", "--push", "--all", "--", remote],
                    "could not resolve the remote push URL",
                )?;
                ensure!(
                    fetch_url == push_urls,
                    "sync requires the same fetch and push URL for the selected remote"
                );
            }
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
            .context("remote did not advertise a commit for the selected branch")?
            .to_owned();

        // Fetch the advertised object without updating refs or FETCH_HEAD.
        let status = self
            .command()
            .args([
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-auto-maintenance",
                "--no-recurse-submodules",
                "--refmap=",
                "--",
                target,
                &upstream,
            ])
            .stdout(std::process::Stdio::null())
            .status()
            .context("could not run Git")?;
        ensure!(status.success(), "subtree fetch failed ({status})");
        let split = self.current_subtree_import(directory, &upstream, &imports)?;
        ensure!(
            self.is_ancestor(&split, &upstream)?,
            "remote branch does not descend from the current import of subtree '{directory}'"
        );
        Ok(upstream)
    }

    fn preview(
        &self,
        provider: &Provider,
        reference: &str,
        directory: &str,
        upstream: &str,
    ) -> Result<Preview> {
        // Newest upstream commit reachable from HEAD. A subtree merge records
        // the fetched tip as a parent, and a successful push records the
        // published commit the same way.
        let last_sync = self.read(
            &["merge-base", "HEAD", upstream],
            "could not find the last synced upstream commit",
        )?;
        let head_tree = format!("HEAD:{directory}");
        let incoming = parse_name_status(&self.read_exact(
            &[
                "diff",
                "--find-renames",
                "--name-status",
                "-z",
                &last_sync,
                upstream,
            ],
            "could not list incoming changes",
        )?)?;
        let outgoing = parse_name_status(&self.read_exact(
            &[
                "diff",
                "--find-renames",
                "--name-status",
                "-z",
                &last_sync,
                &head_tree,
            ],
            "could not list outgoing changes",
        )?)?;
        let incoming_commits = if last_sync == upstream {
            0
        } else {
            let range = format!("{last_sync}..{upstream}");
            self.read(
                &["rev-list", "--count", &range],
                "could not count incoming commits",
            )?
            .parse()
            .context("could not count incoming commits")?
        };
        let (would_conflict, conflict_files, merged_tree) =
            self.predict_merge(directory, upstream)?;
        let would_publish = if would_conflict {
            false
        } else {
            self.merged_subtree_differs(&merged_tree, directory, upstream)?
        };
        let detached_head = self.head_is_detached()?;
        let unfinished = match self.unfinished_operation()? {
            Some(Unfinished::Merge) => Some("merge".to_owned()),
            Some(Unfinished::Rebase) => Some("rebase".to_owned()),
            None => None,
        };
        let conflict_markers = self.conflicted_files(directory)?;
        let staged_changes = self.diff_index_changed(true)?;
        let refusal =
            preview::sync_refusal(detached_head, unfinished.as_deref(), &conflict_markers);
        let artifacts = check_artifacts(&self.root, directory)?.map(|report| report.summary());
        Ok(Preview {
            provider: provider.kind().as_str().to_owned(),
            target: provider.target_str().to_owned(),
            prefix: directory.to_owned(),
            branch: reference.to_owned(),
            upstream: upstream.to_owned(),
            last_sync,
            incoming_commits,
            incoming,
            outgoing,
            would_conflict,
            conflict_files,
            would_publish,
            worktree_dirty: self.worktree_dirty()?,
            detached_head,
            unfinished,
            conflict_markers,
            staged_changes,
            refusal,
            artifacts,
        })
    }

    fn predict_merge(
        &self,
        directory: &str,
        upstream: &str,
    ) -> Result<(bool, Vec<String>, String)> {
        // `git subtree merge` is `git merge -Xsubtree=<prefix>`. merge-tree
        // applies that merge and writes a result tree, without updating refs,
        // HEAD, the index, or the worktree.
        let strategy = format!("subtree={directory}");
        let output = self
            .command()
            .args([
                "merge-tree",
                "--write-tree",
                "--name-only",
                "--no-messages",
                "-z",
                "-X",
                &strategy,
                "HEAD",
                upstream,
            ])
            .output()
            .context("could not run Git")?;
        let code = output
            .status
            .code()
            .context("could not preview the subtree merge")?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        ensure!(
            matches!(code, 0 | 1),
            "could not preview the subtree merge ({}): {}",
            output.status,
            stderr.trim()
        );
        let stdout = String::from_utf8(output.stdout).context("Git output must be UTF-8")?;
        let (tree, files) = parse_merge_tree(&stdout)?;
        let conflict_files = files
            .iter()
            .map(|path| relative_to_prefix(directory, path))
            .collect::<Vec<_>>();
        Ok((
            code == 1 || !conflict_files.is_empty(),
            conflict_files,
            tree,
        ))
    }

    fn merged_subtree_differs(
        &self,
        merged_tree: &str,
        directory: &str,
        upstream: &str,
    ) -> Result<bool> {
        let merged_prefix = self.read(
            &[
                "rev-parse",
                "--verify",
                &format!("{merged_tree}:{directory}"),
            ],
            "could not read the merged subtree",
        )?;
        let upstream_tree = self.read(
            &["rev-parse", "--verify", &format!("{upstream}^{{tree}}")],
            "could not resolve the remote tree",
        )?;
        Ok(merged_prefix != upstream_tree)
    }

    /// Match `git subtree merge`, which refuses tracked worktree or index
    /// changes via diff-index and does not refresh the index.
    fn worktree_dirty(&self) -> Result<bool> {
        Ok(self.diff_index_changed(false)? || self.diff_index_changed(true)?)
    }

    fn diff_index_changed(&self, cached: bool) -> Result<bool> {
        let mut command = self.command();
        command.arg("diff-index");
        if cached {
            command.arg("--cached");
        }
        command
            .args(["--exit-code", "--quiet", "HEAD"])
            .stdout(std::process::Stdio::null());
        let status = command.status().context("could not inspect the worktree")?;
        match status.code() {
            Some(0) => Ok(false),
            Some(1) => Ok(true),
            _ => anyhow::bail!("could not inspect the worktree ({status})"),
        }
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
        provider: &Provider,
        reference: &str,
        local_tree: &str,
        request: &Publication<'_>,
    ) -> Result<()> {
        let target = provider.target_str();
        let tree = self.read(
            &["rev-parse", "--verify", local_tree],
            "could not resolve the merged subtree tree",
        )?;
        let upstream_tree = self.read(
            &[
                "rev-parse",
                "--verify",
                &format!("{}^{{tree}}", request.upstream),
            ],
            "could not resolve the remote tree",
        )?;
        if tree == upstream_tree {
            return Ok(());
        }
        self.warn_artifact_provenance(request.directory)?;
        let source = self.read(&["rev-parse", "HEAD"], "could not resolve HEAD")?;
        let (body, author) = self.publication_text(request, &source)?;
        let publication =
            self.commit_publication(&tree, request.upstream, &body, author.as_ref())?;
        // Record the new upstream ancestry before pushing so the next pull has a
        // common base even if the push succeeds and the process is interrupted.
        // `commit-tree` plus `update-ref` builds the same ours-merge `git merge`
        // would, without a MERGE_HEAD window. A commit-msg hook or commit signing
        // failure used to abort `git merge` after that file was written, and every
        // later sync then failed until `git merge --abort`.
        self.record_publication(
            &publication,
            &message::record_message(request.directory, &provider.display_label()),
        )?;
        self.run(
            &[
                "push",
                "--no-follow-tags",
                "--",
                target,
                &format!("{publication}:{reference}"),
            ],
            "subtree push failed",
        )
    }

    fn publication_text(
        &self,
        request: &Publication<'_>,
        source: &str,
    ) -> Result<(String, Option<Authorship>)> {
        ensure!(
            message::is_oid(source) || source == "<workspace commit after the pull>",
            "could not resolve the workspace commit"
        );
        let commits = self.changes_since_sync(
            request.directory,
            request.head,
            request.upstream,
            request.imports,
        )?;
        let text = match request.message {
            Some(message) => message.to_owned(),
            None => message::generated_message(&commits, request.directory),
        };
        Ok((
            message::append_source_trailer(&text, source),
            message::select_author(&commits),
        ))
    }

    fn publication_message(&self, request: &Publication<'_>, source: &str) -> Result<String> {
        Ok(self.publication_text(request, source)?.0)
    }

    /// Latest workspace merge that already published this prefix, or the import.
    ///
    /// A recording merge counts only when its publication commit is contained in
    /// the fetched remote tip. A rejected push stays in the workspace and the
    /// commits it describes are still available for the retry.
    fn sync_base(
        &self,
        directory: &str,
        head: &str,
        upstream: &str,
        imports: &HashMap<String, String>,
    ) -> Result<Option<String>> {
        let log = self.read(
            &[
                "-c",
                "i18n.logOutputEncoding=UTF-8",
                "log",
                "--first-parent",
                "--merges",
                "--no-show-signature",
                "--no-notes",
                "--format=%H%x1f%P",
                head,
            ],
            "could not read workspace history",
        )?;
        for line in log.lines() {
            let Some((commit, parents)) = line.split_once('\u{1f}') else {
                anyhow::bail!("could not read workspace history");
            };
            if imports.contains_key(commit) {
                return Ok(Some(commit.to_owned()));
            }
            let parents: Vec<&str> = parents.split_whitespace().collect();
            if let [first, second] = parents.as_slice() {
                if self.is_ancestor(second, upstream)?
                    && self.is_publication_parent(commit, first, second, directory, upstream)?
                {
                    return Ok(Some(commit.to_owned()));
                }
            }
        }
        Ok(None)
    }

    /// Local commits that changed `directory` after the previous successful sync.
    ///
    /// Merges are omitted: pull and recording merges are bookkeeping, and a
    /// merged topic branch is represented by the commits on that branch. Commits
    /// whose only parent is already on the remote are publications, not workspace
    /// work, including when the Overleaf project itself contains this prefix.
    fn changes_since_sync(
        &self,
        directory: &str,
        head: &str,
        upstream: &str,
        imports: &HashMap<String, String>,
    ) -> Result<Vec<message::HistoryCommit>> {
        let Some(base) = self.sync_base(directory, head, upstream, imports)? else {
            return Ok(Vec::new());
        };
        // `%x1e` and `%x1f` match the separators `message::parse_commit_log` expects.
        let raw = self.read_exact(
            &[
                "-c",
                "i18n.logOutputEncoding=UTF-8",
                "--literal-pathspecs",
                "log",
                "--full-history",
                "--reverse",
                "--no-show-signature",
                "--no-notes",
                "-z",
                "--format=%x1e%H%x1f%P%x1f%s%x1f%an%x1f%ae%x1f%aI",
                &format!("{base}..{head}"),
                "--not",
                upstream,
                "--",
                directory,
            ],
            "could not read commits for the subtree",
        )?;
        let commits = message::parse_commit_log(&raw)?;
        let upstream_commits = if commits.iter().any(|commit| commit.parents.len() == 1) {
            self.upstream_commits(upstream)?
        } else {
            HashSet::new()
        };
        Ok(commits
            .into_iter()
            .filter(|commit| match commit.parents.as_slice() {
                [parent] => !upstream_commits.contains(parent),
                [] => true,
                _ => false,
            })
            .collect())
    }

    fn upstream_commits(&self, upstream: &str) -> Result<HashSet<String>> {
        let list = self.read(&["rev-list", upstream], "could not read the remote history")?;
        Ok(list.lines().map(str::to_owned).collect())
    }

    fn commit_publication(
        &self,
        tree: &str,
        parent: &str,
        message: &str,
        author: Option<&Authorship>,
    ) -> Result<String> {
        let mut command = self.command();
        command.args(["commit-tree", tree, "-p", parent, "-F", "-"]);
        if let Some(author) = author {
            command
                .env("GIT_AUTHOR_NAME", &author.name)
                .env("GIT_AUTHOR_EMAIL", &author.email);
            if let Some(date) = &author.date {
                command.env("GIT_AUTHOR_DATE", date);
            } else {
                // One shared author date does not apply. Ignore an ambient
                // GIT_AUTHOR_DATE so the publication is dated now.
                command.env_remove("GIT_AUTHOR_DATE");
            }
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        let mut child = command.spawn().context("could not run Git")?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(message.as_bytes());
        }
        let output = child.wait_with_output().context("could not run Git")?;
        ensure!(
            output.status.success(),
            "could not create the publication commit ({})",
            output.status
        );
        let oid = String::from_utf8(output.stdout)
            .context("Git output must be UTF-8")?
            .trim()
            .to_owned();
        ensure!(
            message::is_oid(&oid),
            "could not create the publication commit"
        );
        Ok(oid)
    }

    fn record_publication(&self, publication: &str, message: &str) -> Result<()> {
        let head = self.read(&["rev-parse", "--verify", "HEAD"], "could not resolve HEAD")?;
        let tree = self.read(
            &["rev-parse", "--verify", &format!("{head}^{{tree}}")],
            "could not resolve the workspace tree",
        )?;
        let commit = self.read(
            &[
                "commit-tree",
                &tree,
                "-p",
                &head,
                "-p",
                publication,
                "-m",
                message,
            ],
            "could not record the publication commit in the workspace",
        )?;
        self.run(
            &["update-ref", "-m", message, "HEAD", &commit, &head],
            "could not record the publication commit in the workspace",
        )
    }

    fn ensure_no_staged_changes(&self, directory: &str) -> Result<()> {
        let status = self
            .command()
            .args(["diff-index", "--quiet", "--cached", "HEAD", "--"])
            .status()
            .context("could not run Git")?;
        match status.code() {
            Some(0) => Ok(()),
            Some(1) => anyhow::bail!(
                "commit staged changes before syncing, or unstage them with `git restore --staged :/`\n  {}",
                sync_invocation(directory, true)
            ),
            _ => anyhow::bail!("could not compare the index to HEAD ({status})"),
        }
    }

    fn require_committed_directory(&self, directory: &str) -> Result<()> {
        ensure!(
            self.read(
                &["cat-file", "-t", &format!("HEAD:{directory}")],
                "subtree directory must exist in HEAD",
            )? == "tree",
            "subtree path must name a committed directory"
        );
        Ok(())
    }

    fn ensure_excludes(&self) -> Result<()> {
        let path = self.git_path("info/exclude")?;
        let existing = match fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error).context("could not read .git/info/exclude"),
        };
        let updated = exclude::replace_block(&existing, exclude::PATTERNS);
        if updated == existing {
            return Ok(());
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).context("could not create the Git info directory")?;
        }
        fs::write(&path, updated).context("could not write .git/info/exclude")
    }

    fn warn_tracked_artifacts(&self, directory: &str) -> Result<()> {
        let output = self
            .command()
            .args([
                "--literal-pathspecs",
                "-c",
                "core.quotepath=false",
                "ls-files",
                "-z",
                "--cached",
                "--",
                directory,
            ])
            .output()
            .context("could not run Git")?;
        ensure!(
            output.status.success(),
            "could not list tracked files in subtree '{directory}' ({})",
            output.status
        );
        let mut artifacts = Vec::new();
        for chunk in output.stdout.split(|byte| *byte == 0) {
            if chunk.is_empty() {
                continue;
            }
            let path = String::from_utf8(chunk.to_vec()).context("Git output must be UTF-8")?;
            if is_under_prefix(&path, directory) && exclude::is_latex_artifact(&path) {
                artifacts.push(path);
            }
        }
        if artifacts.is_empty() {
            return Ok(());
        }
        let shown = artifacts.len().min(20);
        eprintln!(
            "texv: warning: LaTeX build artifacts are already tracked under '{directory}' and can still be published"
        );
        for path in artifacts.iter().take(shown) {
            eprintln!("  {path}");
        }
        if artifacts.len() > shown {
            eprintln!("  and {} more", artifacts.len() - shown);
        }
        eprintln!(
            "hint: stop tracking them with `git rm --cached -- <path>`, then commit. .git/info/exclude does not untrack files"
        );
        Ok(())
    }

    fn refuse_unsafe_sync(&self, directory: &str, push: bool) -> Result<(), ExitError> {
        if let Some(operation) = self.unfinished_operation()? {
            let retry = sync_invocation(directory, push);
            let message = match operation {
                Unfinished::Merge => format!(
                    "refusing to sync while a merge is in progress\n\
                     hint: resolve the conflicts and commit, or run `git merge --abort`, then retry. Do not commit conflict markers\n  \
                     git diff --name-only --diff-filter=U\n  \
                     {retry}"
                ),
                Unfinished::Rebase => format!(
                    "refusing to sync while a rebase is in progress\n\
                     hint: finish it with `git rebase --continue`, or run `git rebase --abort`, then retry\n  \
                     {retry}"
                ),
            };
            return Err(ExitError::new(EXIT_IN_PROGRESS, message));
        }

        let conflicts = self.conflicted_files(directory)?;
        if !conflicts.is_empty() {
            return Err(ExitError::new(
                EXIT_CONFLICT_MARKERS,
                format_conflicts(directory, push, &conflicts),
            ));
        }

        if self.head_is_detached()? {
            return Err(ExitError::new(
                EXIT_DETACHED,
                format!(
                    "refusing to sync because HEAD is detached\n\
                     hint: check out the branch that should record the sync, then retry\n  \
                     git switch <branch>\n  \
                     {}",
                    sync_invocation(directory, push)
                ),
            ));
        }

        // A staged change used to make `git merge -s ours` fail before MERGE_HEAD
        // existed. Refuse it up front so `sync --push` does not publish, and does
        // not start a subtree merge, while the index still holds unpublished work.
        if push {
            self.ensure_no_staged_changes(directory)?;
        }
        Ok(())
    }

    fn unfinished_operation(&self) -> Result<Option<Unfinished>> {
        if self.path_exists("rebase-merge")? || self.path_exists("rebase-apply")? {
            return Ok(Some(Unfinished::Rebase));
        }
        if self.path_exists("MERGE_HEAD")? {
            return Ok(Some(Unfinished::Merge));
        }
        Ok(None)
    }

    fn conflicted_files(&self, directory: &str) -> Result<Vec<String>> {
        let mut found = BTreeSet::new();
        for source in [GrepSource::Head, GrepSource::Index, GrepSource::Worktree] {
            for path in self.grep_conflicts(directory, source)? {
                if is_under_prefix(&path, directory) {
                    found.insert(path);
                }
            }
        }
        Ok(found.into_iter().collect())
    }

    fn grep_conflicts(&self, directory: &str, source: GrepSource) -> Result<Vec<String>> {
        let mut args = vec![
            "--literal-pathspecs",
            "-c",
            "color.ui=never",
            "grep",
            "-I",
            "-l",
            "-z",
            "--full-name",
            "--all-match",
            "-E",
            "-e",
            CONFLICT_START,
            "-e",
            CONFLICT_MID,
            "-e",
            CONFLICT_END,
        ];
        match source {
            GrepSource::Head => args.extend(["HEAD", "--", directory]),
            GrepSource::Index => args.extend(["--cached", "--", directory]),
            GrepSource::Worktree => args.extend(["--", directory]),
        }
        let output = self
            .command()
            .args(&args)
            .output()
            .context("could not run Git")?;
        match output.status.code() {
            Some(0) => parse_grep_paths(&output.stdout, source == GrepSource::Head),
            Some(1) => Ok(Vec::new()),
            _ => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                anyhow::bail!(
                    "could not scan subtree '{directory}' for conflict markers ({}): {}",
                    output.status,
                    stderr.trim()
                )
            }
        }
    }

    fn head_oid(&self) -> Result<String> {
        self.read(
            &["rev-parse", "--verify", "HEAD"],
            "repository must have at least one commit before recording artifacts",
        )
    }

    fn workspace_dirty_for_artifacts(
        &self,
        excluded_repo_paths: &HashSet<String>,
        source_repo_paths: &[String],
    ) -> Result<bool> {
        let output = self
            .command()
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

    fn warn_artifact_provenance(&self, directory: &str) -> Result<()> {
        let Some(report) = check_artifacts(&self.root, directory)? else {
            return Ok(());
        };
        let summary = report.summary();
        if summary.issues.is_empty() {
            return Ok(());
        }
        let shown = summary.issues.len().min(20);
        eprintln!(
            "texv: warning: {} has non-fresh artifacts ({})",
            report.lockfile,
            report.issue_summary()
        );
        for issue in summary.issues.iter().take(shown) {
            eprintln!("  {}\t{directory}/{}", issue.status, issue.path);
        }
        if summary.issues.len() > shown {
            eprintln!("  and {} more", summary.issues.len() - shown);
        }
        eprintln!("hint: run `texv artifact check` to inspect provenance details");
        Ok(())
    }

    fn head_is_detached(&self) -> Result<bool> {
        let output = self
            .command()
            .args(["symbolic-ref", "--quiet", "HEAD"])
            .output()
            .context("could not run Git")?;
        match output.status.code() {
            Some(0) => Ok(false),
            Some(1) => Ok(true),
            _ => anyhow::bail!("could not resolve HEAD ({})", output.status),
        }
    }

    fn path_exists(&self, name: &str) -> Result<bool> {
        Ok(self.git_path(name)?.exists())
    }

    fn git_path(&self, name: &str) -> Result<PathBuf> {
        let value = self.read(
            &["rev-parse", "--git-path", name],
            "could not resolve a Git path",
        )?;
        let path = PathBuf::from(value);
        if path.is_absolute() {
            Ok(path)
        } else {
            Ok(self.root.join(path))
        }
    }

    fn read(&self, args: &[&str], failure: &str) -> Result<String> {
        Ok(self.read_exact(args, failure)?.trim().to_owned())
    }

    fn read_exact(&self, args: &[&str], failure: &str) -> Result<String> {
        String::from_utf8(self.captured(args, failure)?).context("Git output must be UTF-8")
    }

    /// Diffs may contain Latin-1 TeX bytes. Show them rather than aborting a preview.
    fn read_display(&self, args: &[&str], failure: &str) -> Result<String> {
        Ok(String::from_utf8_lossy(&self.captured(args, failure)?).into_owned())
    }

    fn captured(&self, args: &[&str], failure: &str) -> Result<Vec<u8>> {
        let output = self
            .command()
            .args(args)
            .stderr(std::process::Stdio::inherit())
            .output()
            .context("could not run Git")?;
        ensure!(output.status.success(), "{failure} ({})", output.status);
        Ok(output.stdout)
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

enum Unfinished {
    Merge,
    Rebase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GrepSource {
    Head,
    Index,
    Worktree,
}

fn is_under_prefix(path: &str, directory: &str) -> bool {
    path.strip_prefix(directory)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn sync_invocation(directory: &str, push: bool) -> String {
    let mut command = String::from("texv sync");
    if push {
        command.push_str(" --push");
    }
    if directory != "paper" {
        command.push_str(" --prefix ");
        command.push_str(&shell_word(directory));
    }
    command
}

pub(crate) fn shell_word(value: &str) -> String {
    if value.bytes().all(|byte| {
        byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'/' | b',')
    }) {
        value.to_owned()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn format_conflicts(directory: &str, push: bool, paths: &[String]) -> String {
    let mut message =
        format!("refusing to sync because subtree '{directory}' contains conflict markers");
    let shown = paths.len().min(20);
    for path in paths.iter().take(shown) {
        message.push_str("\n  ");
        message.push_str(path);
    }
    if paths.len() > shown {
        let _ = write!(message, "\n  and {} more", paths.len() - shown);
    }
    message
        .push_str("\nhint: remove the <<<<<<<, =======, and >>>>>>> lines, commit, then retry\n  ");
    message.push_str(&sync_invocation(directory, push));
    message
}

fn parse_grep_paths(stdout: &[u8], prefixed_with_head: bool) -> Result<Vec<String>> {
    let mut paths = Vec::new();
    for chunk in stdout.split(|byte| *byte == 0) {
        if chunk.is_empty() {
            continue;
        }
        let text = String::from_utf8(chunk.to_vec()).context("Git output must be UTF-8")?;
        let path = if prefixed_with_head {
            text.strip_prefix("HEAD:")
                .context("could not read conflict-marker paths")?
                .to_owned()
        } else {
            text
        };
        if !path.is_empty() {
            paths.push(path);
        }
    }
    Ok(paths)
}
