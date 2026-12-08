use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use tempfile::TempDir;

struct Repositories {
    _temp: TempDir,
    workspace: PathBuf,
    upstream: PathBuf,
    remote: PathBuf,
}

impl Repositories {
    fn new() -> Self {
        let temp = TempDir::new().unwrap();
        let workspace = temp.path().join("workspace");
        let upstream = temp.path().join("upstream");
        let remote = temp.path().join("remote.git");
        for path in [&workspace, &upstream, &remote] {
            fs::create_dir(path).unwrap();
        }
        git(&workspace, &["init", "-b", "main"]);
        git(&upstream, &["init", "-b", "main"]);
        git(&remote, &["init", "--bare", "-b", "main"]);
        commit(&workspace, "README.md", "workspace only");
        commit(&upstream, "main.tex", "original");
        for (repo, name) in [(&workspace, "overleaf"), (&upstream, "origin")] {
            git(repo, &["remote", "add", name, remote.to_str().unwrap()]);
        }
        git(&upstream, &["push", "origin", "main"]);
        Self {
            _temp: temp,
            workspace,
            upstream,
            remote,
        }
    }

    fn publish_upstream(&self, file: &str, contents: &str) {
        commit(&self.upstream, file, contents);
        git(&self.upstream, &["push", "origin", "main"]);
    }
}

fn git_command(directory: &Path) -> Command {
    let mut command = Command::new("git");
    command
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1");
    command
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = git_command(directory)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .output()
        .unwrap();
    success(&output);
    String::from_utf8(output.stdout).unwrap().trim().into()
}

fn olf(directory: &Path, args: &[&str]) -> Output {
    olf_command(directory).args(args).output().unwrap()
}

fn olf_command(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_olf"));
    command
        .current_dir(directory)
        .env("GIT_ALLOW_PROTOCOL", "file")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .env_remove("OVERLEAF_GIT_TOKEN");
    command
}

fn success(output: &Output) {
    assert!(
        output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn commit(repo: &Path, file: &str, contents: &str) {
    fs::write(repo.join(file), contents).unwrap();
    git(repo, &["add", "--", file]);
    git(repo, &["commit", "-m", file]);
}

fn force_commit(repo: &Path, file: &str, contents: &str) {
    let path = repo.join(file);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
    git(repo, &["add", "-f", "--", file]);
    git(repo, &["commit", "-m", file]);
}

#[test]
fn init_pull_and_push_only_the_subtree_after_pulling() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init", "docs/my paper"]));
    let subtree = workspace.join("docs/my paper");
    assert_eq!(
        fs::read_to_string(subtree.join("main.tex")).unwrap(),
        "original"
    );

    commit(workspace, "docs/my paper/local.tex", "local change");
    repos.publish_upstream("main.tex", "first remote change");
    let remote_before = git(&repos.remote, &["rev-parse", "main"]);
    success(&olf(&subtree, &["sync", "--prefix", "docs/my paper"]));
    assert_eq!(
        fs::read_to_string(subtree.join("main.tex")).unwrap(),
        "first remote change"
    );
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote_before);

    repos.publish_upstream("main.tex", "second remote change");
    success(&olf(
        workspace,
        &["sync", "--push", "--prefix", "docs/my paper"],
    ));
    assert_eq!(
        git(&repos.remote, &["show", "main:main.tex"]),
        "second remote change"
    );
    assert_eq!(
        git(&repos.remote, &["show", "main:local.tex"]),
        "local change"
    );
    assert_eq!(
        git(&repos.remote, &["ls-tree", "--name-only", "main"]),
        "local.tex\nmain.tex"
    );
}

#[test]
fn existing_subtree_conflict_leaves_remote_untouched() {
    let repos = Repositories::new();
    git(
        &repos.workspace,
        &["subtree", "add", "--prefix=paper", "overleaf", "main"],
    );
    commit(&repos.workspace, "paper/main.tex", "local edit");
    repos.publish_upstream("main.tex", "conflicting remote edit");
    let remote_before = git(&repos.remote, &["rev-parse", "main"]);

    let output = olf(&repos.workspace, &["sync", "--push"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("subtree pull failed"));
    assert!(!String::from_utf8_lossy(&output.stdout).contains("git push using"));
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote_before);
    assert_eq!(
        git(
            &repos.workspace,
            &["diff", "--name-only", "--diff-filter=U"]
        ),
        "paper/main.tex"
    );
}

#[test]
fn selects_project_from_repo_root_and_accepts_cli_override() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    fs::write(workspace.join("olf.toml"), "project_id = \"configured\"\n").unwrap();
    fs::write(workspace.join(".env"), "OVERLEAF_GIT_TOKEN='test token'\n").unwrap();
    let rewrite = format!("url.{}.insteadOf", repos.remote.display());
    git(
        workspace,
        &["config", &rewrite, "https://git.overleaf.com/configured"],
    );
    let nested = workspace.join("nested");
    fs::create_dir(&nested).unwrap();
    success(&olf(&nested, &["init"]));

    repos.publish_upstream("main.tex", "from override");
    fs::write(
        workspace.join("olf.toml"),
        "project_id = \"wrong/project\"\n",
    )
    .unwrap();
    git(
        workspace,
        &["config", &rewrite, "https://git.overleaf.com/override"],
    );
    success(&olf(&nested, &["sync", "--project-id", "override"]));
    assert_eq!(
        fs::read_to_string(workspace.join("paper/main.tex")).unwrap(),
        "from override"
    );
}

#[cfg(unix)]
#[test]
fn credential_helper_uses_env_or_dotenv_and_is_scoped_to_overleaf() {
    use std::os::unix::fs::PermissionsExt;

    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    fs::write(
        workspace.join(".env"),
        "OVERLEAF_GIT_TOKEN='dotenv token'\n",
    )
    .unwrap();

    let hook = workspace.join(".git/hooks/pre-push");
    fs::write(
        &hook,
        r#"#!/bin/sh
set -eu
actual=$(printf 'protocol=https\nhost=git.overleaf.com\n\n' | git credential fill)
expected=$(printf 'protocol=https\nhost=git.overleaf.com\nusername=git\npassword=%s\n' "$EXPECTED_TOKEN")
test "$actual" = "$expected"
if printf 'protocol=https\nhost=example.invalid\n\n' | git credential fill >/dev/null 2>&1; then
    exit 1
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    for (exported, expected) in [(None, "dotenv token"), (Some("env token"), "env token")] {
        commit(workspace, "paper/local.tex", expected);
        let mut command = olf_command(workspace);
        command
            .env("EXPECTED_TOKEN", expected)
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["sync", "--push"]);
        if let Some(token) = exported {
            command.env("OVERLEAF_GIT_TOKEN", token);
        }
        let output = command.output().unwrap();
        success(&output);
        assert!(!String::from_utf8_lossy(&output.stdout).contains(expected));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}

#[test]
fn detects_master_and_respects_an_explicit_branch() {
    let repos = Repositories::new();
    git(&repos.remote, &["branch", "-m", "main", "master"]);
    success(&olf(&repos.workspace, &["init"]));
    commit(&repos.workspace, "paper/local.tex", "for master");
    success(&olf(&repos.workspace, &["sync", "--push"]));
    assert_eq!(
        git(&repos.remote, &["show", "master:local.tex"]),
        "for master"
    );

    git(&repos.remote, &["branch", "another", "master"]);
    commit(&repos.workspace, "paper/local.tex", "for another");
    success(&olf(
        &repos.workspace,
        &["sync", "--push", "--branch", "another"],
    ));
    assert_eq!(
        git(&repos.remote, &["show", "another:local.tex"]),
        "for another"
    );
    assert_eq!(
        git(&repos.remote, &["show", "master:local.tex"]),
        "for master"
    );
}

#[test]
fn falls_back_to_the_only_branch_when_remote_head_is_unavailable() {
    let repos = Repositories::new();
    git(
        &repos.remote,
        &["symbolic-ref", "HEAD", "refs/heads/unborn"],
    );
    success(&olf(&repos.workspace, &["init"]));
    git(&repos.remote, &["branch", "another", "main"]);
    let output = olf(&repos.workspace, &["sync"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("pass --branch"));
    success(&olf(&repos.workspace, &["sync", "--branch", "main"]));
}

#[cfg(unix)]
#[test]
fn publishes_linear_commits_on_a_remote_that_rejects_merges() {
    use std::os::unix::fs::PermissionsExt;

    let repos = Repositories::new();
    let hook = repos.remote.join("hooks/pre-receive");
    fs::write(
        &hook,
        r#"#!/bin/sh
set -eu
while read -r old new ref; do
    git merge-base --is-ancestor "$old" "$new"
    test -z "$(git rev-list --merges "$old..$new")"
done
"#,
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "first local edit");
    repos.publish_upstream("main.tex", "independent upstream edit");
    let upstream = git(&repos.remote, &["rev-parse", "main"]);

    success(&olf(workspace, &["sync", "--push"]));
    assert_eq!(git(&repos.remote, &["rev-parse", "main^"]), upstream);
    assert_eq!(
        git(&repos.remote, &["show", "main:main.tex"]),
        "independent upstream edit"
    );
    assert_eq!(
        git(&repos.remote, &["show", "main:local.tex"]),
        "first local edit"
    );

    // Editing the same file again should recognize the last publication as the base.
    commit(workspace, "paper/local.tex", "second local edit");
    success(&olf(workspace, &["sync", "--push"]));
    assert_eq!(
        git(&repos.remote, &["show", "main:local.tex"]),
        "second local edit"
    );
    let published = git(&repos.remote, &["rev-parse", "main"]);
    success(&olf(workspace, &["sync", "--push"]));
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), published);
}

#[test]
fn reports_squash_import_limitation_before_publishing() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    git(
        workspace,
        &[
            "subtree",
            "add",
            "--squash",
            "--prefix=paper",
            "overleaf",
            "main",
        ],
    );
    let local = git(workspace, &["rev-parse", "HEAD"]);
    let upstream = git(&repos.remote, &["rev-parse", "main"]);
    let output = olf(workspace, &["sync", "--push"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("squash-imported subtrees are unsupported")
    );
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), upstream);
}

#[test]
fn refuses_to_publish_an_unrelated_directory() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    fs::create_dir(workspace.join("docs")).unwrap();
    commit(workspace, "docs/internal.txt", "workspace only");
    let local = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let output = olf(workspace, &["sync", "--push", "--prefix", "docs"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("no verified full-history import for subtree 'docs'")
    );
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(workspace, &["status", "--porcelain"]), "");
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);
    assert_eq!(
        git(&repos.remote, &["ls-tree", "--name-only", "main"]),
        "main.tex"
    );
}

#[test]
fn refuses_a_remote_imported_at_a_different_prefix() {
    let repos = Repositories::new();
    let other = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    git(&other.upstream, &["checkout", "--orphan", "independent"]);
    commit(&other.upstream, "main.tex", "different project");
    git(&other.upstream, &["push", "origin", "independent"]);
    git(
        &other.remote,
        &["symbolic-ref", "HEAD", "refs/heads/independent"],
    );
    git(
        workspace,
        &["remote", "add", "other", other.remote.to_str().unwrap()],
    );
    success(&olf(workspace, &["init", "docs", "--remote", "other"]));
    let local = git(workspace, &["rev-parse", "HEAD"]);
    let upstream = git(&other.remote, &["rev-parse", "independent"]);
    let refs_before = git(workspace, &["show-ref"]);
    let fetch_head = fs::read(workspace.join(".git/FETCH_HEAD")).unwrap();

    let output = olf(workspace, &["sync", "--push", "--remote", "other"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("does not descend from the current import of subtree 'paper'")
    );
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(workspace, &["show-ref"]), refs_before);
    assert_eq!(
        fs::read(workspace.join(".git/FETCH_HEAD")).unwrap(),
        fetch_head
    );
    assert_eq!(git(workspace, &["status", "--porcelain"]), "");
    assert_eq!(git(&other.remote, &["rev-parse", "independent"]), upstream);
}

#[test]
fn refuses_to_push_to_a_different_url_than_the_verified_remote() {
    let repos = Repositories::new();
    let other = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "only for Overleaf");
    git(
        workspace,
        &[
            "remote",
            "set-url",
            "--push",
            "overleaf",
            other.remote.to_str().unwrap(),
        ],
    );
    let local = git(workspace, &["rev-parse", "HEAD"]);
    let other_tip = git(&other.remote, &["rev-parse", "main"]);

    let output = olf(workspace, &["sync", "--push"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("same fetch and push URL"));
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(&other.remote, &["rev-parse", "main"]), other_tip);
}

#[test]
fn rejects_a_stale_remote_after_reimport_at_the_same_path() {
    let repos = Repositories::new();
    let other = Repositories::new();
    let workspace = &repos.workspace;
    git(&other.upstream, &["checkout", "--orphan", "independent"]);
    commit(&other.upstream, "main.tex", "replacement project");
    git(&other.upstream, &["push", "origin", "independent"]);
    git(
        &other.remote,
        &["symbolic-ref", "HEAD", "refs/heads/independent"],
    );
    git(
        workspace,
        &["remote", "add", "other", other.remote.to_str().unwrap()],
    );

    success(&olf(workspace, &["init"]));
    git(workspace, &["rm", "-r", "paper"]);
    git(workspace, &["commit", "-m", "Remove first import"]);
    success(&olf(workspace, &["init", "--remote", "other"]));
    commit(
        workspace,
        "paper/local.tex",
        "only for the replacement project",
    );
    let local = git(workspace, &["rev-parse", "HEAD"]);
    let remote_a = git(&repos.remote, &["rev-parse", "main"]);
    let remote_b = git(&other.remote, &["rev-parse", "independent"]);

    let output = olf(workspace, &["sync", "--push"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("does not descend from the current import")
    );
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(workspace, &["status", "--porcelain"]), "");
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote_a);
    assert_eq!(git(&other.remote, &["rev-parse", "independent"]), remote_b);

    success(&olf(workspace, &["sync", "--push", "--remote", "other"]));
    assert_eq!(
        git(&other.remote, &["show", "independent:local.tex"]),
        "only for the replacement project"
    );
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote_a);
}

#[test]
fn rejects_a_merge_of_distinct_imports_at_the_same_path() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    let base = git(workspace, &["rev-parse", "HEAD"]);
    success(&olf(workspace, &["init"]));
    repos.publish_upstream("main.tex", "upstream moved");

    git(workspace, &["checkout", "-b", "other-import", &base]);
    success(&olf(workspace, &["init"]));
    git(workspace, &["checkout", "main"]);
    git(
        workspace,
        &[
            "merge",
            "--no-ff",
            "-s",
            "ours",
            "-m",
            "Merge competing import",
            "other-import",
        ],
    );
    let local = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let output = olf(workspace, &["sync", "--push"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("ambiguous import history"));
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);
}

#[test]
fn repeatedly_pulls_and_pushes_with_a_same_name_upstream_directory() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    fs::create_dir(repos.upstream.join("paper")).unwrap();
    repos.publish_upstream("paper/appendix.tex", "initial appendix");
    success(&olf(workspace, &["init"]));

    for contents in ["first remote edit", "second remote edit"] {
        repos.publish_upstream("paper/appendix.tex", contents);
        success(&olf(workspace, &["sync"]));
        assert_eq!(
            fs::read_to_string(workspace.join("paper/paper/appendix.tex")).unwrap(),
            contents
        );
    }

    for contents in ["first local edit", "second local edit"] {
        commit(workspace, "paper/paper/appendix.tex", contents);
        success(&olf(workspace, &["sync", "--push"]));
        assert_eq!(
            git(&repos.remote, &["show", "main:paper/appendix.tex"]),
            contents
        );
    }
    success(&olf(workspace, &["sync"]));
}

#[cfg(unix)]
#[test]
fn retries_a_rejected_push_with_a_same_name_upstream_directory() {
    use std::os::unix::fs::PermissionsExt;

    let repos = Repositories::new();
    let workspace = &repos.workspace;
    fs::create_dir(repos.upstream.join("paper")).unwrap();
    repos.publish_upstream("paper/appendix.tex", "remote appendix");
    success(&olf(workspace, &["init"]));
    commit(workspace, "paper/paper/appendix.tex", "local appendix");
    let upstream = git(&repos.remote, &["rev-parse", "main"]);

    let hook = repos.remote.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let output = olf(workspace, &["sync", "--push"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("Overleaf push failed"));
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), upstream);

    fs::remove_file(hook).unwrap();
    success(&olf(workspace, &["sync", "--push"]));
    assert_eq!(
        git(&repos.remote, &["show", "main:paper/appendix.tex"]),
        "local appendix"
    );
    success(&olf(workspace, &["sync"]));
}

fn stderr(output: &Output) -> String {
    String::from_utf8(output.stderr.clone()).unwrap()
}

fn break_remote(workspace: &Path) {
    git(
        workspace,
        &["remote", "set-url", "overleaf", "/nonexistent/overleaf.git"],
    );
}

#[test]
fn help_lists_sync_examples_and_exit_codes() {
    let output = Command::new(env!("CARGO_BIN_EXE_olf"))
        .args(["sync", "--help"])
        .output()
        .unwrap();
    success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("olf sync --push"), "{stdout}");
    assert!(stdout.contains("detached"), "{stdout}");
    assert!(stdout.contains("conflict markers"), "{stdout}");
}

#[test]
fn usage_errors_exit_with_code_two() {
    let output = Command::new(env!("CARGO_BIN_EXE_olf"))
        .arg("--not-a-flag")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn refuses_to_sync_from_a_detached_head() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "local only");
    let branch = git(workspace, &["rev-parse", "main"]);
    git(workspace, &["checkout", "--detach"]);
    break_remote(workspace);

    for args in [vec!["sync"], vec!["sync", "--push"]] {
        let output = olf(workspace, &args);
        assert_eq!(
            output.status.code(),
            Some(3),
            "{args:?}\n{}",
            stderr(&output)
        );
        let message = stderr(&output);
        assert!(message.contains("HEAD is detached"), "{message}");
        assert!(message.contains("git switch <branch>"), "{message}");
        assert!(
            message.contains("olf sync") && !message.contains("could not"),
            "{message}"
        );
        assert_eq!(git(workspace, &["rev-parse", "HEAD"]), branch);
        assert_eq!(git(workspace, &["rev-parse", "main"]), branch);
        assert_eq!(git(workspace, &["status", "--porcelain"]), "");
    }
    assert_eq!(
        git(&repos.remote, &["ls-tree", "--name-only", "main"]),
        "main.tex"
    );
    assert_eq!(git(&repos.remote, &["show", "main:main.tex"]), "original");
}

#[test]
fn refuses_to_sync_while_a_merge_is_in_progress() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    commit(workspace, "paper/main.tex", "local edit");
    repos.publish_upstream("main.tex", "conflicting remote edit");
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let output = olf(workspace, &["sync", "--push"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains("subtree pull failed"));
    assert!(workspace.join(".git/MERGE_HEAD").exists());
    let head = git(workspace, &["rev-parse", "HEAD"]);

    break_remote(workspace);
    let output = olf(workspace, &["sync", "--push"]);
    assert_eq!(output.status.code(), Some(4), "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("merge is in progress"), "{message}");
    assert!(message.contains("git merge --abort"), "{message}");
    assert!(message.contains("conflict markers"), "{message}");
    assert!(!message.contains("could not"), "{message}");
    assert!(workspace.join(".git/MERGE_HEAD").exists());
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(workspace, &["diff", "--name-only", "--diff-filter=U"]),
        "paper/main.tex"
    );
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);
}

#[test]
fn refuses_to_sync_while_a_rebase_is_in_progress() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    git(workspace, &["checkout", "-b", "feature"]);
    commit(workspace, "paper/main.tex", "feature edit");
    git(workspace, &["checkout", "main"]);
    commit(workspace, "paper/main.tex", "main edit");
    let output = git_command(workspace)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["rebase", "main", "feature"])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(workspace.join(".git/rebase-merge").exists());
    let head = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);
    break_remote(workspace);

    let output = olf(workspace, &["sync", "--push"]);
    assert_eq!(output.status.code(), Some(4), "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("rebase is in progress"), "{message}");
    assert!(message.contains("git rebase --abort"), "{message}");
    assert!(!message.contains("detached"), "{message}");
    assert!(!message.contains("could not"), "{message}");
    assert!(workspace.join(".git/rebase-merge").exists());
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);
}

const CONFLICT_MARKERS: &str = "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> other\n";

#[test]
fn refuses_to_publish_committed_conflict_markers() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    commit(workspace, "paper/main.tex", "local edit");
    repos.publish_upstream("main.tex", "conflicting remote edit");
    let conflict = olf(workspace, &["sync"]);
    assert!(!conflict.status.success(), "{}", stderr(&conflict));
    git(workspace, &["add", "--", "paper/main.tex"]);
    git(workspace, &["commit", "-m", "commit unresolved conflict"]);
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
    let marked = git(workspace, &["show", "HEAD:paper/main.tex"]);
    assert!(marked.contains("<<<<<<<"), "{marked}");
    let head = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);
    break_remote(workspace);

    let output = olf(workspace, &["sync", "--push", "--prefix", "paper"]);
    assert_eq!(output.status.code(), Some(5), "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("conflict markers"), "{message}");
    assert!(message.contains("paper/main.tex"), "{message}");
    assert!(message.contains("olf sync --push"), "{message}");
    assert!(!message.contains("could not"), "{message}");
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);
    assert!(!git(&repos.remote, &["show", "main:main.tex"]).contains("<<<<<<<"));
}

#[test]
fn refuses_uncommitted_conflict_markers_under_the_subtree() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    fs::write(workspace.join("paper/main.tex"), CONFLICT_MARKERS).unwrap();
    break_remote(workspace);
    let head = git(workspace, &["rev-parse", "HEAD"]);

    let unstaged = olf(workspace, &["sync"]);
    assert_eq!(unstaged.status.code(), Some(5), "{}", stderr(&unstaged));
    assert!(
        stderr(&unstaged).contains("paper/main.tex"),
        "{}",
        stderr(&unstaged)
    );

    git(workspace, &["add", "--", "paper/main.tex"]);
    fs::write(workspace.join("paper/main.tex"), "original").unwrap();
    let staged = olf(workspace, &["sync", "--push"]);
    assert_eq!(staged.status.code(), Some(5), "{}", stderr(&staged));
    assert!(stderr(&staged).contains("paper/main.tex"));
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repos.remote, &["show", "main:main.tex"]), "original");
}

#[test]
fn pushes_markers_outside_the_subtree_and_plain_equals_lines() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    commit(workspace, "README.md", CONFLICT_MARKERS);
    commit(workspace, "paper/separator.tex", "=======\n");
    success(&olf(workspace, &["sync", "--push"]));
    assert_eq!(
        git(&repos.remote, &["show", "main:separator.tex"]),
        "======="
    );
    assert_eq!(
        git(&repos.remote, &["ls-tree", "--name-only", "main"]),
        "main.tex\nseparator.tex"
    );
}

#[test]
fn does_not_push_staged_changes_or_start_a_merge() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "committed");
    fs::write(workspace.join("paper/staged.tex"), "staged").unwrap();
    git(workspace, &["add", "--", "paper/staged.tex"]);
    let head = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let output = olf(workspace, &["sync", "--push"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("staged"), "{message}");
    assert!(message.contains("git restore --staged"), "{message}");
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);
    assert_eq!(
        git(workspace, &["diff", "--cached", "--name-only"]),
        "paper/staged.tex"
    );
}

#[cfg(unix)]
#[test]
fn records_publication_without_leaving_a_merge_when_hooks_or_signing_would_fail() {
    use std::os::unix::fs::PermissionsExt;

    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "local");
    let before = git(workspace, &["rev-parse", "HEAD"]);

    let hook = workspace.join(".git/hooks/commit-msg");
    fs::write(
        &hook,
        "#!/bin/sh\nif grep -q 'record Overleaf sync' \"$1\"; then\n  echo rejected recording commit >&2\n  exit 1\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    git(workspace, &["config", "commit.gpgsign", "true"]);
    git(workspace, &["config", "gpg.format", "ssh"]);
    git(
        workspace,
        &["config", "user.signingkey", "/nonexistent/key"],
    );

    success(&olf(workspace, &["sync", "--push"]));
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
    assert!(!workspace.join(".git/MERGE_MSG").exists());
    assert_eq!(git(workspace, &["rev-parse", "HEAD^1"]), before);
    assert_eq!(
        git(workspace, &["log", "-1", "--format=%s"]),
        "chore: record Overleaf sync"
    );
    assert_eq!(
        git(workspace, &["rev-parse", "HEAD^{tree}"]),
        git(workspace, &["rev-parse", &format!("{before}^{{tree}}")])
    );
    assert_eq!(
        git(&repos.remote, &["rev-parse", "main"]),
        git(workspace, &["rev-parse", "HEAD^2"])
    );
    assert_eq!(git(&repos.remote, &["show", "main:local.tex"]), "local");
    assert_eq!(
        git(&repos.remote, &["ls-tree", "--name-only", "main"]),
        "local.tex\nmain.tex"
    );

    let published = git(&repos.remote, &["rev-parse", "main"]);
    success(&olf(workspace, &["sync", "--push"]));
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), published);
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
    assert_eq!(git(workspace, &["status", "--porcelain"]), "");
}

#[test]
fn excludes_latex_artifacts_and_dotenv_on_init_and_sync() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    let exclude = workspace.join(".git/info/exclude");
    let before = fs::read_to_string(&exclude).unwrap();
    let nested = workspace.join("nested");
    fs::create_dir(&nested).unwrap();
    success(&olf(&nested, &["init"]));

    let after_init = fs::read_to_string(&exclude).unwrap();
    assert!(after_init.starts_with(&before), "{after_init}");
    assert!(after_init.contains("# >>> olf (managed by olf; edits inside are overwritten)\n"));
    for pattern in [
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
    ] {
        assert!(
            after_init.contains(&format!("{pattern}\n")),
            "{pattern} missing from {after_init}"
        );
    }
    assert_eq!(after_init.matches("# >>> olf").count(), 1);
    assert_eq!(after_init.matches("# <<< olf").count(), 1);

    success(&olf(&nested, &["sync"]));
    assert_eq!(fs::read_to_string(&exclude).unwrap(), after_init);

    fs::write(
        &exclude,
        "# user\n*.bak\n# >>> olf (managed by olf; edits inside are overwritten)\n*.aux\n# <<< olf\n*.tmp\n",
    )
    .unwrap();
    success(&olf(workspace, &["sync"]));
    let refreshed = fs::read_to_string(&exclude).unwrap();
    assert!(refreshed.starts_with("# user\n*.bak\n"), "{refreshed}");
    assert!(refreshed.contains("# <<< olf\n*.tmp\n"), "{refreshed}");
    assert!(
        refreshed.contains(".env\n") && refreshed.contains("*.bbl\n"),
        "{refreshed}"
    );
    assert_eq!(refreshed.matches("# >>> olf").count(), 1);
    assert_eq!(refreshed.matches("# <<< olf").count(), 1);

    fs::write(workspace.join("paper/main.aux"), "aux").unwrap();
    fs::write(workspace.join("paper/main.fdb_latexmk"), "fdb").unwrap();
    fs::write(workspace.join("paper/main.synctex.gz"), "z").unwrap();
    fs::write(workspace.join("paper/main.bbl"), "bbl").unwrap();
    fs::write(workspace.join(".env"), "OVERLEAF_GIT_TOKEN=secret\n").unwrap();
    fs::write(workspace.join("notes.bak"), "bak").unwrap();
    fs::write(workspace.join("notes.tmp"), "tmp").unwrap();
    assert_eq!(git(workspace, &["status", "--porcelain"]), "");
}

#[test]
fn warns_when_latex_artifacts_are_already_tracked() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&olf(workspace, &["init"]));
    force_commit(workspace, "paper/main.aux", "tracked aux");
    force_commit(workspace, "paper/build/main.log", "tracked log");
    force_commit(workspace, "notes.aux", "outside the subtree");
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let output = olf(workspace, &["sync"]);
    success(&output);
    let message = stderr(&output);
    assert!(message.contains("warning"), "{message}");
    assert!(message.contains("paper/main.aux"), "{message}");
    assert!(message.contains("paper/build/main.log"), "{message}");
    assert!(!message.contains("notes.aux"), "{message}");
    assert!(message.contains("git rm --cached"), "{message}");
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);
    assert_eq!(
        git(
            workspace,
            &[
                "ls-files",
                "paper/main.aux",
                "paper/build/main.log",
                "notes.aux"
            ]
        ),
        "notes.aux\npaper/build/main.log\npaper/main.aux"
    );

    let again = olf(workspace, &["sync"]);
    success(&again);
    assert!(stderr(&again).contains("paper/main.aux"));
}
