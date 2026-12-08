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
