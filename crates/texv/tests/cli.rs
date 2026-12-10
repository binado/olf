use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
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
        let repos = Self::without_config();
        commit(
            &repos.workspace,
            "texv.toml",
            "provider = \"git\"\nremote = \"overleaf\"\n",
        );
        repos
    }

    fn without_config() -> Self {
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

fn texv(directory: &Path, args: &[&str]) -> Output {
    texv_command(directory).args(args).output().unwrap()
}

fn texv_command(directory: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_texv"));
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

fn stdout(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

struct RepoState {
    head: String,
    refs: String,
    porcelain: String,
    fetch_head: Option<Vec<u8>>,
    remote: String,
}

fn repo_state(workspace: &Path, remote: &Path) -> RepoState {
    RepoState {
        head: git(workspace, &["rev-parse", "HEAD"]),
        refs: git(workspace, &["show-ref"]),
        porcelain: git(workspace, &["status", "--porcelain"]),
        fetch_head: fs::read(workspace.join(".git/FETCH_HEAD")).ok(),
        remote: git(remote, &["rev-parse", "main"]),
    }
}

fn assert_repo_unchanged(workspace: &Path, remote: &Path, before: &RepoState) {
    let after = repo_state(workspace, remote);
    assert_eq!(after.head, before.head, "HEAD changed");
    assert_eq!(after.refs, before.refs, "refs changed");
    assert_eq!(after.porcelain, before.porcelain, "worktree changed");
    assert_eq!(after.fetch_head, before.fetch_head, "FETCH_HEAD changed");
    assert_eq!(after.remote, before.remote, "remote changed");
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
}

fn commit(repo: &Path, file: &str, contents: &str) {
    commit_bytes(repo, file, contents.as_bytes());
}

fn commit_bytes(repo: &Path, file: &str, contents: &[u8]) {
    let path = repo.join(file);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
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
fn init_and_sync_accept_prefix_as_a_flag_or_a_positional() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    let conflicting = texv(workspace, &["init", "paper", "--prefix", "notes"]);
    assert!(!conflicting.status.success());
    assert!(String::from_utf8_lossy(&conflicting.stderr).contains("prefix"));

    success(&texv(workspace, &["init", "--prefix", "docs/my paper"]));
    assert_eq!(
        fs::read_to_string(workspace.join("docs/my paper/main.tex")).unwrap(),
        "original"
    );
    repos.publish_upstream("main.tex", "remote edit");
    success(&texv(workspace, &["sync", "docs/my paper"]));
    assert_eq!(
        fs::read_to_string(workspace.join("docs/my paper/main.tex")).unwrap(),
        "remote edit"
    );
}

#[test]
fn config_prefix_and_branch_apply_when_flags_are_omitted() {
    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    git(
        &repos.remote,
        &["symbolic-ref", "HEAD", "refs/heads/unborn"],
    );
    fs::write(
        workspace.join("texv.toml"),
        "remote = \"overleaf\"\nprefix = \"docs/my paper\"\nbranch = \"main\"\n",
    )
    .unwrap();
    success(&texv(workspace, &["init"]));
    git(&repos.remote, &["branch", "another", "main"]);
    repos.publish_upstream("main.tex", "from main");
    success(&texv(workspace, &["sync"]));
    assert_eq!(
        fs::read_to_string(workspace.join("docs/my paper/main.tex")).unwrap(),
        "from main"
    );
}

#[test]
fn pyproject_project_id_is_used_when_texv_toml_is_absent() {
    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    fs::write(
        workspace.join("pyproject.toml"),
        "\
[project]
name = \"paper\"
dependencies = [\"numpy\"]

[tool.ruff]
line-length = 100

[tool.texv]
project_id = \"configured\"
prefix = \"notes\"
",
    )
    .unwrap();
    let rewrite = format!("url.{}.insteadOf", repos.remote.display());
    git(
        workspace,
        &["config", &rewrite, "https://git.overleaf.com/configured"],
    );
    success(&texv(workspace, &["init"]));
    assert_eq!(
        fs::read_to_string(workspace.join("notes/main.tex")).unwrap(),
        "original"
    );
}

#[test]
fn named_projects_keep_separate_prefixes_and_remotes() {
    let repos = Repositories::without_config();
    let other = Repositories::without_config();
    let workspace = &repos.workspace;
    git(
        workspace,
        &["remote", "add", "other", other.remote.to_str().unwrap()],
    );
    fs::write(
        workspace.join("texv.toml"),
        "\
[projects.notes]
remote = \"other\"
prefix = \"notes\"

[projects.paper]
remote = \"overleaf\"
prefix = \"paper\"
",
    )
    .unwrap();

    let output = texv(workspace, &["sync"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("pass --project NAME"));
    assert!(stderr.contains("'notes'"));
    assert!(stderr.contains("'paper'"));

    success(&texv(workspace, &["init", "--project", "paper"]));
    success(&texv(workspace, &["init", "--project", "notes"]));
    repos.publish_upstream("main.tex", "paper remote");
    other.publish_upstream("main.tex", "notes remote");
    success(&texv(workspace, &["sync", "--project", "paper"]));
    success(&texv(workspace, &["sync", "--project", "notes"]));
    assert_eq!(
        fs::read_to_string(workspace.join("paper/main.tex")).unwrap(),
        "paper remote"
    );
    assert_eq!(
        fs::read_to_string(workspace.join("notes/main.tex")).unwrap(),
        "notes remote"
    );
}

#[test]
fn rejects_a_url_project_id_and_names_a_missing_remote() {
    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    let output = texv(
        workspace,
        &[
            "init",
            "--project-id",
            "https://git.overleaf.com/abc123def.git",
        ],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("not a URL"));
    assert!(stderr.contains("abc123def"));
    assert!(!workspace.join("paper").exists());

    git(workspace, &["remote", "remove", "overleaf"]);
    let output = texv(workspace, &["sync", "--remote", "missing"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("no Git remote named 'missing'"));

    let output = texv(workspace, &["init"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no upstream configured"));
}

#[test]
fn refuses_when_texv_toml_and_pyproject_both_define_config() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    fs::write(workspace.join("texv.toml"), "prefix = \"paper\"\n").unwrap();
    fs::write(
        workspace.join("pyproject.toml"),
        "[project]\nname = \"paper\"\n\n[tool.texv]\nprefix = \"notes\"\n",
    )
    .unwrap();
    let output = texv(workspace, &["sync"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("texv.toml"));
    assert!(stderr.contains("pyproject.toml"));
    assert!(stderr.contains("both define configuration"));
}

#[test]
fn write_config_rejects_an_inline_projects_table_before_import() {
    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    let head = git(workspace, &["rev-parse", "HEAD"]);
    fs::write(
        workspace.join("pyproject.toml"),
        "[tool.texv]\nprojects = { paper = { remote = \"overleaf\" } }\n",
    )
    .unwrap();
    let output = texv(workspace, &["init", "--write-config", "pyproject"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("inline table"));
    assert!(!workspace.join("paper").exists());
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        git(workspace, &["status", "--porcelain"]),
        "?? pyproject.toml"
    );
}

#[test]
fn write_config_preserves_pyproject_and_later_commands_use_it() {
    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    fs::write(
        workspace.join("texv.toml"),
        "remote = \"overleaf\"\nprefix = \"paper\"\n",
    )
    .unwrap();
    let blocked = texv(workspace, &["init", "other", "--write-config", "pyproject"]);
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("--write-config texv"));
    assert!(!workspace.join("other").exists());
    fs::remove_file(workspace.join("texv.toml")).unwrap();

    let original = "\
[project]
name = \"paper\"
version = \"0.1.0\"

# linting
[tool.ruff]
line-length = 100
";
    fs::write(workspace.join("pyproject.toml"), original).unwrap();
    success(&texv(
        workspace,
        &[
            "init",
            "--remote",
            "overleaf",
            "--prefix",
            "notes",
            "--write-config",
            "pyproject",
        ],
    ));
    let text = fs::read_to_string(workspace.join("pyproject.toml")).unwrap();
    assert!(text.starts_with(original), "{text}");
    assert!(text.contains("[tool.texv]\n"));
    assert!(text.contains("provider = \"git\"\n"));
    assert!(text.contains("remote = \"overleaf\"\n"));
    assert!(text.contains("prefix = \"notes\"\n"));
    assert!(text.contains("# linting\n"));
    assert!(text.contains("line-length = 100\n"));
    success(&texv(workspace, &["sync"]));
    assert!(workspace.join("notes/main.tex").is_file());
}

#[test]
fn init_pull_and_push_only_the_subtree_after_pulling() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init", "docs/my paper"]));
    let subtree = workspace.join("docs/my paper");
    assert_eq!(
        fs::read_to_string(subtree.join("main.tex")).unwrap(),
        "original"
    );

    commit(workspace, "docs/my paper/local.tex", "local change");
    repos.publish_upstream("main.tex", "first remote change");
    let remote_before = git(&repos.remote, &["rev-parse", "main"]);
    success(&texv(&subtree, &["sync", "--prefix", "docs/my paper"]));
    assert_eq!(
        fs::read_to_string(subtree.join("main.tex")).unwrap(),
        "first remote change"
    );
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote_before);

    repos.publish_upstream("main.tex", "second remote change");
    success(&texv(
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

    let output = texv(&repos.workspace, &["sync", "--push"]);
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
    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    fs::write(workspace.join("texv.toml"), "project_id = \"configured\"\n").unwrap();
    fs::write(workspace.join(".env"), "OVERLEAF_GIT_TOKEN='test token'\n").unwrap();
    let rewrite = format!("url.{}.insteadOf", repos.remote.display());
    git(
        workspace,
        &["config", &rewrite, "https://git.overleaf.com/configured"],
    );
    let nested = workspace.join("nested");
    fs::create_dir(&nested).unwrap();
    success(&texv(&nested, &["init"]));

    repos.publish_upstream("main.tex", "from override");
    fs::write(
        workspace.join("texv.toml"),
        "project_id = \"wrong/project\"\n",
    )
    .unwrap();
    git(
        workspace,
        &["config", &rewrite, "https://git.overleaf.com/override"],
    );
    success(&texv(&nested, &["sync", "--project-id", "override"]));
    assert_eq!(
        fs::read_to_string(workspace.join("paper/main.tex")).unwrap(),
        "from override"
    );
}

#[cfg(unix)]
#[test]
fn credential_helper_uses_env_or_dotenv_and_is_scoped_to_overleaf() {
    use std::os::unix::fs::PermissionsExt;

    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    commit(
        workspace,
        "texv.toml",
        "provider = \"overleaf\"\nproject_id = \"configured\"\n",
    );
    let rewrite = format!("url.{}.insteadOf", repos.remote.display());
    git(
        workspace,
        &["config", &rewrite, "https://git.overleaf.com/configured"],
    );
    success(&texv(workspace, &["init"]));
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
        let mut command = texv_command(workspace);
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
    success(&texv(&repos.workspace, &["init"]));
    commit(&repos.workspace, "paper/local.tex", "for master");
    success(&texv(&repos.workspace, &["sync", "--push"]));
    assert_eq!(
        git(&repos.remote, &["show", "master:local.tex"]),
        "for master"
    );

    git(&repos.remote, &["branch", "another", "master"]);
    commit(&repos.workspace, "paper/local.tex", "for another");
    success(&texv(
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
    success(&texv(&repos.workspace, &["init"]));
    git(&repos.remote, &["branch", "another", "main"]);
    let output = texv(&repos.workspace, &["sync"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("pass --branch"));
    success(&texv(&repos.workspace, &["sync", "--branch", "main"]));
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
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "first local edit");
    repos.publish_upstream("main.tex", "independent upstream edit");
    let upstream = git(&repos.remote, &["rev-parse", "main"]);

    success(&texv(workspace, &["sync", "--push"]));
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
    success(&texv(workspace, &["sync", "--push"]));
    assert_eq!(
        git(&repos.remote, &["show", "main:local.tex"]),
        "second local edit"
    );
    let published = git(&repos.remote, &["rev-parse", "main"]);
    success(&texv(workspace, &["sync", "--push"]));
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
    let output = texv(workspace, &["sync", "--push"]);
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
    success(&texv(workspace, &["init"]));
    fs::create_dir(workspace.join("docs")).unwrap();
    commit(workspace, "docs/internal.txt", "workspace only");
    let local = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let output = texv(workspace, &["sync", "--push", "--prefix", "docs"]);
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
    success(&texv(workspace, &["init"]));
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
    success(&texv(workspace, &["init", "docs", "--remote", "other"]));
    let local = git(workspace, &["rev-parse", "HEAD"]);
    let upstream = git(&other.remote, &["rev-parse", "independent"]);
    let refs_before = git(workspace, &["show-ref"]);
    let fetch_head = fs::read(workspace.join(".git/FETCH_HEAD")).unwrap();

    let output = texv(workspace, &["sync", "--push", "--remote", "other"]);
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
    success(&texv(workspace, &["init"]));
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

    let output = texv(workspace, &["sync", "--push"]);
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

    success(&texv(workspace, &["init"]));
    git(workspace, &["rm", "-r", "paper"]);
    git(workspace, &["commit", "-m", "Remove first import"]);
    success(&texv(workspace, &["init", "--remote", "other"]));
    commit(
        workspace,
        "paper/local.tex",
        "only for the replacement project",
    );
    let local = git(workspace, &["rev-parse", "HEAD"]);
    let remote_a = git(&repos.remote, &["rev-parse", "main"]);
    let remote_b = git(&other.remote, &["rev-parse", "independent"]);

    let output = texv(workspace, &["sync", "--push"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("does not descend from the current import")
    );
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), local);
    assert_eq!(git(workspace, &["status", "--porcelain"]), "");
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote_a);
    assert_eq!(git(&other.remote, &["rev-parse", "independent"]), remote_b);

    success(&texv(workspace, &["sync", "--push", "--remote", "other"]));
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
    success(&texv(workspace, &["init"]));
    repos.publish_upstream("main.tex", "upstream moved");

    git(workspace, &["checkout", "-b", "other-import", &base]);
    success(&texv(workspace, &["init"]));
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

    let output = texv(workspace, &["sync", "--push"]);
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
    success(&texv(workspace, &["init"]));

    for contents in ["first remote edit", "second remote edit"] {
        repos.publish_upstream("paper/appendix.tex", contents);
        success(&texv(workspace, &["sync"]));
        assert_eq!(
            fs::read_to_string(workspace.join("paper/paper/appendix.tex")).unwrap(),
            contents
        );
    }

    for contents in ["first local edit", "second local edit"] {
        commit(workspace, "paper/paper/appendix.tex", contents);
        success(&texv(workspace, &["sync", "--push"]));
        assert_eq!(
            git(&repos.remote, &["show", "main:paper/appendix.tex"]),
            contents
        );
    }
    success(&texv(workspace, &["sync"]));
}

#[cfg(unix)]
#[test]
fn retries_a_rejected_push_with_a_same_name_upstream_directory() {
    use std::os::unix::fs::PermissionsExt;

    let repos = Repositories::new();
    let workspace = &repos.workspace;
    fs::create_dir(repos.upstream.join("paper")).unwrap();
    repos.publish_upstream("paper/appendix.tex", "remote appendix");
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/paper/appendix.tex", "local appendix");
    let upstream = git(&repos.remote, &["rev-parse", "main"]);

    let hook = repos.remote.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let output = texv(workspace, &["sync", "--push"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("subtree push failed"));
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), upstream);

    fs::remove_file(hook).unwrap();
    success(&texv(workspace, &["sync", "--push"]));
    assert_eq!(
        git(&repos.remote, &["show", "main:paper/appendix.tex"]),
        "local appendix"
    );
    success(&texv(workspace, &["sync"]));
}

fn break_remote(workspace: &Path) {
    git(
        workspace,
        &["remote", "set-url", "overleaf", "/nonexistent/overleaf.git"],
    );
}

#[test]
fn help_lists_sync_examples_and_exit_codes() {
    let output = Command::new(env!("CARGO_BIN_EXE_texv"))
        .args(["sync", "--help"])
        .output()
        .unwrap();
    success(&output);
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("texv sync --push"), "{stdout}");
    assert!(stdout.contains("detached"), "{stdout}");
    assert!(stdout.contains("conflict markers"), "{stdout}");
}

#[test]
fn usage_errors_exit_with_code_two() {
    let output = Command::new(env!("CARGO_BIN_EXE_texv"))
        .arg("--not-a-flag")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn refuses_to_sync_from_a_detached_head() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "local only");
    let branch = git(workspace, &["rev-parse", "main"]);
    git(workspace, &["checkout", "--detach"]);
    break_remote(workspace);

    for args in [vec!["sync"], vec!["sync", "--push"]] {
        let output = texv(workspace, &args);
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
            message.contains("texv sync") && !message.contains("could not"),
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
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/main.tex", "local edit");
    repos.publish_upstream("main.tex", "conflicting remote edit");
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let output = texv(workspace, &["sync", "--push"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(stderr(&output).contains("subtree pull failed"));
    assert!(workspace.join(".git/MERGE_HEAD").exists());
    let head = git(workspace, &["rev-parse", "HEAD"]);

    break_remote(workspace);
    let output = texv(workspace, &["sync", "--push"]);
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
    success(&texv(workspace, &["init"]));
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

    let output = texv(workspace, &["sync", "--push"]);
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
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/main.tex", "local edit");
    repos.publish_upstream("main.tex", "conflicting remote edit");
    let conflict = texv(workspace, &["sync"]);
    assert!(!conflict.status.success(), "{}", stderr(&conflict));
    git(workspace, &["add", "--", "paper/main.tex"]);
    git(workspace, &["commit", "-m", "commit unresolved conflict"]);
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
    let marked = git(workspace, &["show", "HEAD:paper/main.tex"]);
    assert!(marked.contains("<<<<<<<"), "{marked}");
    let head = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);
    break_remote(workspace);

    let output = texv(workspace, &["sync", "--push", "--prefix", "paper"]);
    assert_eq!(output.status.code(), Some(5), "{}", stderr(&output));
    let message = stderr(&output);
    assert!(message.contains("conflict markers"), "{message}");
    assert!(message.contains("paper/main.tex"), "{message}");
    assert!(message.contains("texv sync --push"), "{message}");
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
    success(&texv(workspace, &["init"]));
    fs::write(workspace.join("paper/main.tex"), CONFLICT_MARKERS).unwrap();
    break_remote(workspace);
    let head = git(workspace, &["rev-parse", "HEAD"]);

    let unstaged = texv(workspace, &["sync"]);
    assert_eq!(unstaged.status.code(), Some(5), "{}", stderr(&unstaged));
    assert!(
        stderr(&unstaged).contains("paper/main.tex"),
        "{}",
        stderr(&unstaged)
    );

    git(workspace, &["add", "--", "paper/main.tex"]);
    fs::write(workspace.join("paper/main.tex"), "original").unwrap();
    let staged = texv(workspace, &["sync", "--push"]);
    assert_eq!(staged.status.code(), Some(5), "{}", stderr(&staged));
    assert!(stderr(&staged).contains("paper/main.tex"));
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repos.remote, &["show", "main:main.tex"]), "original");
}

#[test]
fn pushes_markers_outside_the_subtree_and_plain_equals_lines() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit(workspace, "README.md", CONFLICT_MARKERS);
    commit(workspace, "paper/separator.tex", "=======\n");
    success(&texv(workspace, &["sync", "--push"]));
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
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "committed");
    fs::write(workspace.join("paper/staged.tex"), "staged").unwrap();
    git(workspace, &["add", "--", "paper/staged.tex"]);
    let head = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let output = texv(workspace, &["sync", "--push"]);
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
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "local");
    let before = git(workspace, &["rev-parse", "HEAD"]);

    let hook = workspace.join(".git/hooks/commit-msg");
    fs::write(
        &hook,
        "#!/bin/sh\nif grep -q 'record sync of paper' \"$1\"; then\n  echo rejected recording commit >&2\n  exit 1\nfi\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    git(workspace, &["config", "commit.gpgsign", "true"]);
    git(workspace, &["config", "gpg.format", "ssh"]);
    git(
        workspace,
        &["config", "user.signingkey", "/nonexistent/key"],
    );

    success(&texv(workspace, &["sync", "--push"]));
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
    assert!(!workspace.join(".git/MERGE_MSG").exists());
    assert_eq!(git(workspace, &["rev-parse", "HEAD^1"]), before);
    assert_eq!(
        git(workspace, &["log", "-1", "--format=%s"]),
        "chore: record sync of paper to overleaf"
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
    success(&texv(workspace, &["sync", "--push"]));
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
    success(&texv(&nested, &["init"]));

    let after_init = fs::read_to_string(&exclude).unwrap();
    assert!(after_init.starts_with(&before), "{after_init}");
    assert!(after_init.contains("# >>> texv (managed by texv; edits inside are overwritten)\n"));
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
    assert_eq!(after_init.matches("# >>> texv").count(), 1);
    assert_eq!(after_init.matches("# <<< texv").count(), 1);

    success(&texv(&nested, &["sync"]));
    assert_eq!(fs::read_to_string(&exclude).unwrap(), after_init);

    fs::write(
        &exclude,
        "# user\n*.bak\n# >>> texv (managed by texv; edits inside are overwritten)\n*.aux\n# <<< texv\n*.tmp\n",
    )
    .unwrap();
    success(&texv(workspace, &["sync"]));
    let refreshed = fs::read_to_string(&exclude).unwrap();
    assert!(refreshed.starts_with("# user\n*.bak\n"), "{refreshed}");
    assert!(refreshed.contains("# <<< texv\n*.tmp\n"), "{refreshed}");
    assert!(
        refreshed.contains(".env\n") && refreshed.contains("*.bbl\n"),
        "{refreshed}"
    );
    assert_eq!(refreshed.matches("# >>> texv").count(), 1);
    assert_eq!(refreshed.matches("# <<< texv").count(), 1);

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
    success(&texv(workspace, &["init"]));
    force_commit(workspace, "paper/main.aux", "tracked aux");
    force_commit(workspace, "paper/build/main.log", "tracked log");
    force_commit(workspace, "notes.aux", "outside the subtree");
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let output = texv(workspace, &["sync"]);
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

    let again = texv(workspace, &["sync"]);
    success(&again);
    assert!(stderr(&again).contains("paper/main.aux"));
}

#[test]
#[allow(clippy::too_many_lines)]
fn status_and_dry_run_report_changes_without_writing() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    let nested = workspace.join("nested");
    fs::create_dir(&nested).unwrap();
    success(&texv(&nested, &["init", "docs/my paper"]));
    fs::write(workspace.join("untracked.tmp"), "ignored").unwrap();

    let clean = texv(&nested, &["status", "--json", "--prefix", "docs/my paper"]);
    success(&clean);
    let clean_json: serde_json::Value = serde_json::from_slice(&clean.stdout).unwrap();
    assert_eq!(clean_json["provider"].as_str(), Some("git"));
    assert_eq!(clean_json["target"].as_str(), Some("overleaf"));
    assert_eq!(clean_json["prefix"].as_str(), Some("docs/my paper"));
    assert_eq!(clean_json["branch"].as_str(), Some("refs/heads/main"));
    assert_eq!(clean_json["incoming_commits"].as_u64(), Some(0));
    assert_eq!(
        clean_json["incoming"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(
        clean_json["outgoing"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(clean_json["would_conflict"].as_bool(), Some(false));
    assert_eq!(clean_json["would_publish"].as_bool(), Some(false));
    assert_eq!(clean_json["worktree_dirty"].as_bool(), Some(false));
    assert_eq!(clean_json["detached_head"].as_bool(), Some(false));
    assert!(clean_json["unfinished"].is_null());
    assert_eq!(
        clean_json["conflict_markers"]
            .as_array()
            .unwrap()
            .as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(clean_json["staged_changes"].as_bool(), Some(false));
    assert!(clean_json["refusal"].is_null());
    assert_eq!(
        clean_json["upstream"].as_str(),
        clean_json["last_sync"].as_str()
    );
    fs::remove_file(workspace.join("untracked.tmp")).unwrap();

    fs::write(workspace.join("README.md"), "dirty readme").unwrap();
    let dirty = texv(workspace, &["status", "--prefix", "docs/my paper"]);
    success(&dirty);
    let dirty_text = stdout(&dirty);
    assert!(dirty_text.contains("worktree: dirty"));
    assert!(dirty_text.contains("outgoing: none"));
    git(workspace, &["checkout", "--", "README.md"]);

    let imported = git(&repos.remote, &["rev-parse", "main"]);
    commit(
        workspace,
        "docs/my paper/notes.tex",
        "notes from the workspace",
    );
    repos.publish_upstream("main.tex", "first remote change");
    repos.publish_upstream("main.tex", "second remote change");
    let upstream = git(&repos.remote, &["rev-parse", "main"]);
    let before = repo_state(workspace, &repos.remote);

    let status = texv(&nested, &["status", "--prefix", "docs/my paper"]);
    success(&status);
    let text = stdout(&status);
    assert!(text.contains("incoming-commits: 2"));
    assert!(text.contains("incoming:\nM\tmain.tex"));
    assert!(text.contains("outgoing:\nA\tnotes.tex"));
    assert!(text.contains("conflicts: none"));
    assert!(text.contains("would-publish: yes"));
    assert!(text.contains("worktree: clean"));
    assert_repo_unchanged(workspace, &repos.remote, &before);

    let json_output = texv(
        workspace,
        &["status", "--json", "--prefix", "docs/my paper"],
    );
    success(&json_output);
    let value: serde_json::Value = serde_json::from_slice(&json_output.stdout).unwrap();
    assert_eq!(value["last_sync"].as_str(), Some(imported.as_str()));
    assert_eq!(value["upstream"].as_str(), Some(upstream.as_str()));
    assert_eq!(value["incoming_commits"].as_u64(), Some(2));
    assert_eq!(value["incoming"][0]["status"].as_str(), Some("M"));
    assert_eq!(value["incoming"][0]["path"].as_str(), Some("main.tex"));
    assert!(value["incoming"][0].get("previous_path").is_none());
    assert_eq!(value["outgoing"][0]["status"].as_str(), Some("A"));
    assert_eq!(value["outgoing"][0]["path"].as_str(), Some("notes.tex"));
    assert_eq!(value["would_conflict"].as_bool(), Some(false));
    assert_eq!(value["would_publish"].as_bool(), Some(true));
    assert_eq!(
        value["conflict_files"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_repo_unchanged(workspace, &repos.remote, &before);

    let dry_run = texv(
        workspace,
        &["sync", "--dry-run", "--prefix", "docs/my paper"],
    );
    success(&dry_run);
    let dry_text = stdout(&dry_run);
    assert!(dry_text.starts_with("dry-run: sync\n"));
    assert!(dry_text.contains("\npush: no\n"));
    assert!(dry_text.contains("incoming diff:\n"));
    assert!(dry_text.contains("+second remote change"));
    assert!(dry_text.contains("outgoing diff:\n"));
    assert!(dry_text.contains("+notes from the workspace"));
    assert!(!dry_text.contains("push: would push"));
    assert_repo_unchanged(workspace, &repos.remote, &before);

    let dry_push = texv(
        &nested,
        &["sync", "--push", "--dry-run", "--prefix", "docs/my paper"],
    );
    success(&dry_push);
    let push_text = stdout(&dry_push);
    assert!(push_text.starts_with("dry-run: sync --push\n"));
    assert!(push_text.contains("\npush: would push\n"));
    assert_repo_unchanged(workspace, &repos.remote, &before);

    success(&texv(
        workspace,
        &["sync", "--push", "--prefix", "docs/my paper"],
    ));
    assert_eq!(
        git(&repos.remote, &["show", "main:main.tex"]),
        "second remote change"
    );
    assert_eq!(
        git(&repos.remote, &["show", "main:notes.tex"]),
        "notes from the workspace"
    );
}

#[test]
fn dry_run_prints_diffs_that_contain_non_utf8_bytes() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit_bytes(workspace, "paper/refs.bib", b"author = {Caf\xe9}\n");
    commit_bytes(&repos.upstream, "notes.tex", b"Section \\'{\xe9}\n");
    git(&repos.upstream, &["push", "origin", "main"]);
    let before = repo_state(workspace, &repos.remote);

    for args in [
        &["sync", "--dry-run"][..],
        &["sync", "--push", "--dry-run"][..],
    ] {
        let output = texv(workspace, args);
        success(&output);
        let text = stdout(&output);
        assert!(text.contains("diff --git a/refs.bib"));
        assert!(text.contains("author = {Caf"));
        assert!(text.contains("diff --git a/notes.tex"));
        assert!(text.contains("Section"));
        assert!(!stderr(&output).contains("Git output must be UTF-8"));
        assert_repo_unchanged(workspace, &repos.remote, &before);
    }
}

#[test]
fn status_reports_a_merge_conflict_without_writing() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/main.tex", "local main");
    repos.publish_upstream("main.tex", "remote main");
    let before = repo_state(workspace, &repos.remote);

    let output = texv(workspace, &["status", "--json"]);
    success(&output);
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["would_conflict"].as_bool(), Some(true));
    assert_eq!(value["would_publish"].as_bool(), Some(false));
    assert_eq!(value["conflict_files"][0].as_str(), Some("main.tex"));
    assert_eq!(value["incoming"][0]["path"].as_str(), Some("main.tex"));
    assert_eq!(value["outgoing"][0]["path"].as_str(), Some("main.tex"));
    assert_eq!(
        fs::read_to_string(workspace.join("paper/main.tex")).unwrap(),
        "local main"
    );
    assert_repo_unchanged(workspace, &repos.remote, &before);

    let dry_run = texv(workspace, &["sync", "--push", "--dry-run"]);
    success(&dry_run);
    assert!(stdout(&dry_run).contains("push: blocked; the merge would conflict"));
    assert!(!stdout(&dry_run).contains("<<<<<<<"));
    assert_eq!(
        fs::read_to_string(workspace.join("paper/main.tex")).unwrap(),
        "local main"
    );
    assert_repo_unchanged(workspace, &repos.remote, &before);
}

#[test]
fn dry_run_push_skips_publish_when_both_sides_match() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/main.tex", "same text");
    repos.publish_upstream("main.tex", "same text");
    let before = repo_state(workspace, &repos.remote);

    let dry_run = texv(workspace, &["sync", "--push", "--dry-run"]);
    success(&dry_run);
    let text = stdout(&dry_run);
    assert!(text.contains("incoming:\nM\tmain.tex"));
    assert!(text.contains("outgoing:\nM\tmain.tex"));
    assert!(text.contains("would-publish: no"));
    assert!(text.contains("push: nothing to publish"));
    assert!(!text.contains("publish-message:"));
    assert!(text.contains("conflicts: none"));
    assert_repo_unchanged(workspace, &repos.remote, &before);

    success(&texv(workspace, &["sync", "--push"]));
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), before.remote);
    assert_eq!(git(&repos.remote, &["show", "main:main.tex"]), "same text");
}

#[test]
fn status_uses_the_published_commit_as_the_last_sync() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/local.tex", "local");
    success(&texv(workspace, &["sync", "--push"]));
    let published = git(&repos.remote, &["rev-parse", "main"]);

    git(&repos.upstream, &["fetch", "origin"]);
    git(&repos.upstream, &["reset", "--hard", "origin/main"]);
    repos.publish_upstream("main.tex", "edited on overleaf");
    let upstream = git(&repos.remote, &["rev-parse", "main"]);
    let before = repo_state(workspace, &repos.remote);

    let output = texv(workspace, &["status", "--json"]);
    success(&output);
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["last_sync"].as_str(), Some(published.as_str()));
    assert_eq!(value["upstream"].as_str(), Some(upstream.as_str()));
    assert_eq!(value["incoming_commits"].as_u64(), Some(1));
    assert_eq!(value["incoming"][0]["path"].as_str(), Some("main.tex"));
    assert_eq!(
        value["outgoing"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(value["would_publish"].as_bool(), Some(false));
    assert_eq!(value["would_conflict"].as_bool(), Some(false));
    assert_repo_unchanged(workspace, &repos.remote, &before);

    commit(workspace, "paper/local.tex", "more local");
    let again = texv(workspace, &["status", "--json"]);
    success(&again);
    let again: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(again["incoming"][0]["path"].as_str(), Some("main.tex"));
    assert_eq!(again["outgoing"][0]["path"].as_str(), Some("local.tex"));
    assert_eq!(again["would_publish"].as_bool(), Some(true));
    assert_eq!(again["would_conflict"].as_bool(), Some(false));
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), upstream);
}

#[test]
fn status_fails_before_fetch_when_the_subtree_is_missing() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    let head = git(workspace, &["rev-parse", "HEAD"]);
    assert!(!workspace.join(".git/FETCH_HEAD").exists());

    let output = texv(workspace, &["status"]);
    assert!(!output.status.success());
    assert!(stderr(&output).contains("subtree directory must exist in HEAD"));
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert!(!workspace.join(".git/FETCH_HEAD").exists());
    assert_eq!(git(workspace, &["status", "--porcelain"]), "");
}

#[test]
fn dry_run_reuses_provenance_checks_without_writing() {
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
    let before = repo_state(workspace, &repos.remote);
    for args in [
        &["status"][..],
        &["sync", "--dry-run"][..],
        &["sync", "--push", "--dry-run"][..],
    ] {
        let output = texv(workspace, args);
        assert!(!output.status.success(), "{}", stdout(&output));
        assert!(stderr(&output).contains("squash-imported subtrees are unsupported"));
        assert_repo_unchanged(workspace, &repos.remote, &before);
    }

    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    fs::create_dir(workspace.join("docs")).unwrap();
    commit(workspace, "docs/internal.txt", "workspace only");
    let before = repo_state(workspace, &repos.remote);
    for args in [
        &["status", "--prefix", "docs"][..],
        &["sync", "--dry-run", "--prefix", "docs"][..],
    ] {
        let output = texv(workspace, args);
        assert!(!output.status.success(), "{}", stdout(&output));
        assert!(stderr(&output).contains("no verified full-history import for subtree 'docs'"));
        assert_repo_unchanged(workspace, &repos.remote, &before);
    }

    let other = Repositories::new();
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
    commit(workspace, "paper/local.tex", "only for Overleaf");
    let before = repo_state(workspace, &repos.remote);
    let other_tip = git(&other.remote, &["rev-parse", "main"]);
    let preview = texv(workspace, &["sync", "--dry-run"]);
    success(&preview);
    assert!(stdout(&preview).contains("outgoing:\nA\tlocal.tex"));
    assert!(stdout(&preview).contains("\npush: no\n"));
    assert_repo_unchanged(workspace, &repos.remote, &before);
    assert_eq!(git(&other.remote, &["rev-parse", "main"]), other_tip);

    let output = texv(workspace, &["sync", "--push", "--dry-run"]);
    assert!(!output.status.success(), "{}", stdout(&output));
    assert!(stderr(&output).contains("same fetch and push URL"));
    assert_repo_unchanged(workspace, &repos.remote, &before);
    assert_eq!(git(&other.remote, &["rev-parse", "main"]), other_tip);
    assert!(!stdout(&output).contains("local.tex"));
}

#[test]
fn status_and_dry_run_report_a_detached_head_without_refusing() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    git(workspace, &["checkout", "--detach"]);
    let before = repo_state(workspace, &repos.remote);

    let status = texv(workspace, &["status", "--json"]);
    success(&status);
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["detached_head"].as_bool(), Some(true));
    assert!(value["unfinished"].is_null());
    assert_eq!(value["refusal"].as_str(), Some("detached HEAD"));
    assert_eq!(value["staged_changes"].as_bool(), Some(false));

    let dry_run = texv(workspace, &["sync", "--push", "--dry-run"]);
    success(&dry_run);
    let text = stdout(&dry_run);
    assert!(text.contains("detached-head: yes"), "{text}");
    assert!(text.contains("refusal: detached HEAD"), "{text}");
    assert!(
        text.contains("\npush: blocked; HEAD is detached\n"),
        "{text}"
    );
    assert_repo_unchanged(workspace, &repos.remote, &before);

    let refused = texv(workspace, &["sync"]);
    assert_eq!(refused.status.code(), Some(3), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("HEAD is detached"));
    assert_repo_unchanged(workspace, &repos.remote, &before);
}

#[test]
fn status_and_dry_run_report_a_merge_in_progress() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit(workspace, "paper/main.tex", "local edit");
    repos.publish_upstream("main.tex", "conflicting remote edit");

    let output = texv(workspace, &["sync"]);
    assert_eq!(output.status.code(), Some(1), "{}", stderr(&output));
    assert!(workspace.join(".git/MERGE_HEAD").exists());
    let head = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let status = texv(workspace, &["status", "--json"]);
    success(&status);
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["unfinished"].as_str(), Some("merge"));
    assert_eq!(value["refusal"].as_str(), Some("merge in progress"));
    let markers = value["conflict_markers"].as_array().unwrap();
    assert!(
        markers
            .iter()
            .any(|path| path.as_str() == Some("paper/main.tex")),
        "{value}"
    );

    let dry_run = texv(workspace, &["sync", "--push", "--dry-run"]);
    success(&dry_run);
    let text = stdout(&dry_run);
    assert!(text.contains("unfinished: merge"), "{text}");
    assert!(
        text.contains("\npush: blocked; a merge is in progress\n"),
        "{text}"
    );
    assert!(workspace.join(".git/MERGE_HEAD").exists());
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);

    let refused = texv(workspace, &["sync", "--push"]);
    assert_eq!(refused.status.code(), Some(4), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("merge is in progress"));
    assert!(workspace.join(".git/MERGE_HEAD").exists());
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);
}

#[test]
fn status_reports_a_rebase_ahead_of_a_detached_head() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    git(workspace, &["checkout", "-b", "feature"]);
    commit(workspace, "paper/main.tex", "feature edit");
    git(workspace, &["checkout", "main"]);
    commit(workspace, "paper/main.tex", "main edit");
    let output = git_command(workspace)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["rebase", "main", "feature"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{}", stderr(&output));
    assert!(workspace.join(".git/rebase-merge").exists());
    let head = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let status = texv(workspace, &["status", "--json"]);
    success(&status);
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["unfinished"].as_str(), Some("rebase"));
    assert_eq!(value["detached_head"].as_bool(), Some(true));
    assert_eq!(value["refusal"].as_str(), Some("rebase in progress"));

    let dry_run = texv(workspace, &["sync", "--push", "--dry-run"]);
    success(&dry_run);
    let text = stdout(&dry_run);
    assert!(text.contains("unfinished: rebase"), "{text}");
    assert!(
        text.contains("\npush: blocked; a rebase is in progress\n"),
        "{text}"
    );
    assert!(workspace.join(".git/rebase-merge").exists());
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);

    let refused = texv(workspace, &["sync"]);
    assert_eq!(refused.status.code(), Some(4), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("rebase is in progress"));
    assert!(!stderr(&refused).contains("detached"));
    assert!(workspace.join(".git/rebase-merge").exists());
}

#[test]
fn status_and_dry_run_report_conflict_markers() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit(
        workspace,
        "paper/main.tex",
        "<<<<<<< HEAD\nours\n=======\ntheirs\n>>>>>>> other\n",
    );
    let before = repo_state(workspace, &repos.remote);

    let status = texv(workspace, &["status", "--json"]);
    success(&status);
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["refusal"].as_str(), Some("conflict markers"));
    assert_eq!(value["detached_head"].as_bool(), Some(false));
    let markers = value["conflict_markers"].as_array().unwrap();
    assert!(
        markers
            .iter()
            .any(|path| path.as_str() == Some("paper/main.tex")),
        "{value}"
    );

    let dry_run = texv(workspace, &["sync", "--dry-run"]);
    success(&dry_run);
    let text = stdout(&dry_run);
    assert!(text.contains("conflict-markers:\npaper/main.tex"), "{text}");
    assert!(text.contains("refusal: conflict markers"), "{text}");
    assert!(text.contains("\npush: no\n"), "{text}");
    assert_repo_unchanged(workspace, &repos.remote, &before);

    let refused = texv(workspace, &["sync", "--push"]);
    assert_eq!(refused.status.code(), Some(5), "{}", stderr(&refused));
    assert!(stderr(&refused).contains("paper/main.tex"));
    assert_repo_unchanged(workspace, &repos.remote, &before);
}

#[test]
fn dry_run_push_reports_staged_changes_without_merging() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    fs::write(workspace.join("paper/staged.tex"), "staged").unwrap();
    git(workspace, &["add", "--", "paper/staged.tex"]);
    let before = repo_state(workspace, &repos.remote);

    let dry_run = texv(workspace, &["sync", "--push", "--dry-run"]);
    success(&dry_run);
    let text = stdout(&dry_run);
    assert!(text.contains("staged-changes: yes"), "{text}");
    assert!(text.contains("refusal: none"), "{text}");
    assert!(
        text.contains("\npush: blocked; the index has staged changes\n"),
        "{text}"
    );
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
    assert_repo_unchanged(workspace, &repos.remote, &before);

    let refused = texv(workspace, &["sync", "--push"]);
    assert_eq!(refused.status.code(), Some(1), "{}", stderr(&refused));
    let message = stderr(&refused);
    assert!(message.contains("staged"), "{message}");
    assert!(message.contains("git restore --staged"), "{message}");
    assert!(!workspace.join(".git/MERGE_HEAD").exists());
    assert_eq!(
        git(workspace, &["diff", "--cached", "--name-only"]),
        "paper/staged.tex"
    );
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), before.remote);
}

#[test]
fn dry_run_does_not_rewrite_the_exclude_file() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    let exclude = workspace.join(".git/info/exclude");
    let stub = "# user\n*.bak\n# >>> texv (managed by texv; edits inside are overwritten)\n*.aux\n# <<< texv\n*.tmp\n";
    fs::write(&exclude, stub).unwrap();
    let before = repo_state(workspace, &repos.remote);

    success(&texv(workspace, &["sync", "--dry-run"]));
    success(&texv(workspace, &["status"]));
    assert_eq!(fs::read_to_string(&exclude).unwrap(), stub);
    assert_repo_unchanged(workspace, &repos.remote, &before);

    success(&texv(workspace, &["sync"]));
    let refreshed = fs::read_to_string(&exclude).unwrap();
    assert!(refreshed.contains(".env\n"), "{refreshed}");
    assert!(refreshed.contains("*.bbl\n"), "{refreshed}");
    assert!(refreshed.contains("# <<< texv\n*.tmp\n"), "{refreshed}");
}

#[test]
fn status_and_dry_run_follow_configured_prefix_project_and_remote() {
    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    fs::write(
        workspace.join("texv.toml"),
        "remote = \"overleaf\"\nprefix = \"docs/my paper\"\n",
    )
    .unwrap();
    success(&texv(workspace, &["init"]));

    let status = texv(workspace, &["status", "--json"]);
    success(&status);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(json["provider"].as_str(), Some("git"));
    assert_eq!(json["prefix"].as_str(), Some("docs/my paper"));
    assert_eq!(json["target"].as_str(), Some("overleaf"));

    let positional = texv(workspace, &["status", "--json", "docs/my paper"]);
    success(&positional);
    let positional_json: serde_json::Value = serde_json::from_slice(&positional.stdout).unwrap();
    assert_eq!(positional_json["prefix"].as_str(), Some("docs/my paper"));

    let dry_run = texv(workspace, &["sync", "--dry-run"]);
    success(&dry_run);
    let text = stdout(&dry_run);
    assert!(text.contains("provider: git"), "{text}");
    assert!(text.contains("target: overleaf"), "{text}");
    assert!(text.contains("prefix: docs/my paper"), "{text}");

    let other = Repositories::without_config();
    let workspace = &other.workspace;
    git(
        workspace,
        &["remote", "add", "notes", repos.remote.to_str().unwrap()],
    );
    fs::write(
        workspace.join("texv.toml"),
        "\
[projects.paper]
remote = \"overleaf\"
prefix = \"paper\"

[projects.notes]
remote = \"notes\"
prefix = \"notes\"
",
    )
    .unwrap();
    for command in [&["status"][..], &["sync", "--dry-run"][..]] {
        let output = texv(workspace, command);
        assert!(!output.status.success(), "{command:?}");
        let message = stderr(&output);
        assert!(message.contains("--project"), "{command:?}\n{message}");
    }
    success(&texv(workspace, &["init", "--project", "paper"]));
    success(&texv(workspace, &["init", "--project", "notes"]));

    let paper = texv(workspace, &["status", "--json", "--project", "paper"]);
    success(&paper);
    let paper_json: serde_json::Value = serde_json::from_slice(&paper.stdout).unwrap();
    assert_eq!(paper_json["target"].as_str(), Some("overleaf"));
    assert_eq!(paper_json["prefix"].as_str(), Some("paper"));

    let notes = texv(
        workspace,
        &["sync", "--dry-run", "--project", "notes", "notes"],
    );
    success(&notes);
    let notes_text = stdout(&notes);
    assert!(notes_text.contains("target: notes"), "{notes_text}");
    assert!(notes_text.contains("prefix: notes"), "{notes_text}");
}

fn parsed_trailers(message: &str) -> String {
    let mut child = Command::new("git")
        .args(["interpret-trailers", "--parse"])
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(message.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    success(&output);
    String::from_utf8(output.stdout).unwrap().trim().into()
}

fn commit_file(
    repo: &Path,
    file: &str,
    contents: &str,
    message: &str,
    author: Option<(&str, &str, &str)>,
) {
    let path = repo.join(file);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, contents).unwrap();
    git(repo, &["add", "--", file]);
    let mut command = git_command(repo);
    command.args(["-c", "user.name=Test", "-c", "user.email=test@example.com"]);
    if let Some((name, email, date)) = author {
        command
            .env("GIT_AUTHOR_NAME", name)
            .env("GIT_AUTHOR_EMAIL", email)
            .env("GIT_AUTHOR_DATE", date);
    }
    success(&command.args(["commit", "-m", message]).output().unwrap());
}

#[test]
fn push_describes_local_prefix_commits_and_keeps_their_author() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init", "docs/my paper"]));
    commit_file(workspace, "README.md", "notes", "Workspace note", None);
    commit_file(
        workspace,
        "docs/my paper/methods.tex",
        "methods",
        "Add the methods section",
        Some(("Ada", "ada@example.com", "2020-01-02T03:04:05Z")),
    );
    let upstream = git(&repos.remote, &["rev-parse", "main"]);
    success(&texv(
        workspace,
        &["sync", "--push", "--prefix", "docs/my paper"],
    ));

    assert_eq!(git(&repos.remote, &["rev-parse", "main^"]), upstream);
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%s", "main"]),
        "Add the methods section"
    );
    let body = git(&repos.remote, &["log", "-1", "--format=%B", "main"]);
    assert!(!body.contains("Workspace note"));
    let source = git(
        &repos.remote,
        &[
            "log",
            "-1",
            "--format=%(trailers:key=texv-source,valueonly)",
            "main",
        ],
    );
    assert_eq!(source, git(workspace, &["rev-parse", "HEAD^1"]));
    assert_eq!(parsed_trailers(&body), format!("texv-source: {source}"));
    assert_eq!(
        git(&repos.remote, &["rev-parse", "main^{tree}"]),
        git(
            workspace,
            &["rev-parse", &format!("{source}:docs/my paper")]
        )
    );
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%an <%ae>", "main"]),
        "Ada <ada@example.com>"
    );
    // `%at` is the author instant. `%aI` spells UTC as `Z` or `+00:00` depending on Git.
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%at", "main"]),
        git(workspace, &["log", "-1", "--format=%at", "HEAD^1"])
    );
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%cn <%ce>", "main"]),
        "Test <test@example.com>"
    );
    assert_ne!(
        git(&repos.remote, &["log", "-1", "--format=%ct", "main"]),
        git(&repos.remote, &["log", "-1", "--format=%at", "main"])
    );
    assert_eq!(
        git(workspace, &["log", "-1", "--format=%s"]),
        "chore: record sync of docs/my paper to overleaf"
    );
    assert_eq!(git(workspace, &["log", "-1", "--format=%an"]), "Test");

    commit_file(
        workspace,
        "docs/my paper/methods.tex",
        "methods revised",
        "Revise the methods section",
        Some(("Ada", "ada@example.com", "2020-03-04T05:06:07Z")),
    );
    commit_file(
        workspace,
        "docs/my paper/refs.tex",
        "refs",
        "Update the bibliography",
        Some(("Grace", "grace@example.com", "2020-04-05T06:07:08Z")),
    );
    let published = git(&repos.remote, &["rev-parse", "main"]);
    success(&texv(
        workspace,
        &["sync", "--push", "--prefix", "docs/my paper"],
    ));
    assert_eq!(git(&repos.remote, &["rev-parse", "main^"]), published);
    let body = git(&repos.remote, &["log", "-1", "--format=%B", "main"]);
    assert_eq!(
        body,
        format!(
            "chore: sync docs/my paper (2 commits)\n\n- Revise the methods section\n- Update the bibliography\n\ntexv-source: {}",
            git(workspace, &["rev-parse", "HEAD^1"])
        )
    );
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%an <%ae>", "main"]),
        "Test <test@example.com>"
    );
}

#[test]
fn explicit_push_message_requires_push_and_keeps_authorship() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit_file(
        workspace,
        "paper/local.tex",
        "local",
        "Add the methods section",
        Some(("Ada", "ada@example.com", "2020-01-02T03:04:05Z")),
    );
    let head = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);

    let missing_push = texv(workspace, &["sync", "--message", "Publish the notes"]);
    assert!(!missing_push.status.success());
    assert!(
        String::from_utf8_lossy(&missing_push.stderr).contains("--push"),
        "stderr: {}",
        String::from_utf8_lossy(&missing_push.stderr)
    );

    let empty = texv(workspace, &["sync", "--push", "-m", " \n"]);
    assert!(!empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stderr).contains("commit message must not be empty"));
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);

    success(&texv(
        workspace,
        &[
            "sync",
            "--push",
            "--message",
            "Publish the notes\n\nReviewed-by: Grace <grace@example.com>",
        ],
    ));
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%B", "main"]),
        format!(
            "Publish the notes\n\nReviewed-by: Grace <grace@example.com>\ntexv-source: {}",
            git(workspace, &["rev-parse", "HEAD^1"])
        )
    );
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%an <%ae>", "main"]),
        "Ada <ada@example.com>"
    );
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%at", "main"]),
        git(workspace, &["log", "-1", "--format=%at", "HEAD^1"])
    );
    assert_eq!(git(&repos.remote, &["rev-parse", "main^"]), remote);
}

#[test]
fn push_message_does_not_publish_when_the_subtree_matches() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    let head = git(workspace, &["rev-parse", "HEAD"]);
    let remote = git(&repos.remote, &["rev-parse", "main"]);
    success(&texv(
        workspace,
        &["sync", "--push", "-m", "Nothing to publish"],
    ));
    assert_eq!(git(workspace, &["rev-parse", "HEAD"]), head);
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), remote);
}

#[test]
fn shared_author_is_kept_without_an_old_or_ambient_date() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    for (file, message, date) in [
        (
            "paper/methods.tex",
            "Add the methods section",
            "2020-01-02T03:04:05Z",
        ),
        (
            "paper/results.tex",
            "Add the results section",
            "2020-06-01T00:00:00Z",
        ),
    ] {
        commit_file(
            workspace,
            file,
            message,
            message,
            Some(("Ada", "ada@example.com", date)),
        );
    }
    let mut command = texv_command(workspace);
    command
        .env("GIT_AUTHOR_DATE", "1999-01-01T00:00:00Z")
        .args(["sync", "--push"]);
    success(&command.output().unwrap());
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%an <%ae>", "main"]),
        "Ada <ada@example.com>"
    );
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%cn <%ce>", "main"]),
        "Test <test@example.com>"
    );
    let author_time = git(&repos.remote, &["log", "-1", "--format=%at", "main"]);
    // 1999-01-01T00:00:00Z, the ambient GIT_AUTHOR_DATE passed to texv.
    assert_ne!(author_time, "915148800");
    assert_ne!(
        author_time,
        git(workspace, &["log", "-1", "--format=%at", "HEAD^1"])
    );
    assert_ne!(
        author_time,
        git(workspace, &["log", "-1", "--format=%at", "HEAD^1^"])
    );
    let body = git(&repos.remote, &["log", "-1", "--format=%B", "main"]);
    assert!(body.starts_with("chore: sync paper (2 commits)\n"));
    assert!(body.contains("\n- Add the methods section\n- Add the results section\n"));
}

#[test]
fn push_message_includes_commits_from_before_a_pull_and_from_merged_branches() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    git(workspace, &["checkout", "-b", "feature"]);
    commit_file(
        workspace,
        "paper/feature.tex",
        "feature",
        "Add the feature section",
        None,
    );
    git(workspace, &["checkout", "main"]);
    commit_file(
        workspace,
        "paper/mainline.tex",
        "mainline",
        "Add the mainline note",
        None,
    );
    git(
        workspace,
        &["merge", "--no-ff", "-m", "Merge branch feature", "feature"],
    );
    repos.publish_upstream("main.tex", "remote wording");
    let upstream = git(&repos.remote, &["rev-parse", "main"]);
    success(&texv(workspace, &["sync", "--push"]));

    assert_eq!(git(&repos.remote, &["rev-parse", "main^"]), upstream);
    let body = git(&repos.remote, &["log", "-1", "--format=%B", "main"]);
    assert!(body.starts_with("chore: sync paper (2 commits)\n"));
    assert!(body.contains("\n- Add the feature section\n"));
    assert!(body.contains("\n- Add the mainline note\n"));
    assert!(!body.contains("Merge branch feature"));
    assert!(!body.contains("chore: merge"));
    assert!(!body.contains("remote wording"));
    assert!(!body.contains("main.tex"));
    assert_eq!(
        git(workspace, &["log", "-1", "--format=%s", "HEAD^1"]),
        "chore: merge paper from overleaf"
    );
}

#[test]
fn push_message_is_bounded_to_one_linear_commit() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    let long = "A".repeat(180);
    for index in 0..25 {
        commit_file(
            workspace,
            "paper/local.tex",
            &format!("edit {index}"),
            &format!("{long} {index:02}"),
            None,
        );
    }
    let upstream = git(&repos.remote, &["rev-parse", "main"]);
    success(&texv(workspace, &["sync", "--push"]));
    assert_eq!(git(&repos.remote, &["rev-parse", "main^"]), upstream);
    assert_eq!(
        git(
            &repos.remote,
            &[
                "rev-list",
                "--count",
                "--merges",
                &format!("{upstream}..main")
            ]
        ),
        "0"
    );
    let body = git(&repos.remote, &["log", "-1", "--format=%B", "main"]);
    assert!(body.starts_with("chore: sync paper (25 commits)\n"));
    assert!(body.contains("\n- ... and 5 more\n"));
    assert!(!body.contains(&long));
    assert!(body.lines().all(|line| line.chars().count() <= 100));
    assert_eq!(git(&repos.remote, &["show", "main:local.tex"]), "edit 24");
}

#[test]
fn sync_messages_name_the_prefix_and_project() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    let project = "abcdef1234567890";
    let rewrite = format!("url.{}.insteadOf", repos.remote.display());
    git(
        workspace,
        &[
            "config",
            &rewrite,
            &format!("https://git.overleaf.com/{project}"),
        ],
    );
    success(&texv(workspace, &["init", "--project-id", project]));
    repos.publish_upstream("main.tex", "remote edit");
    success(&texv(workspace, &["sync", "--project-id", project]));
    assert_eq!(
        git(workspace, &["log", "-1", "--format=%s"]),
        format!("chore: merge paper from Overleaf {project}")
    );
    commit_file(
        workspace,
        "paper/local.tex",
        "local",
        "Add a local note",
        None,
    );
    success(&texv(
        workspace,
        &["sync", "--push", "--project-id", project],
    ));
    assert_eq!(
        git(workspace, &["log", "-1", "--format=%s"]),
        format!("chore: record sync of paper to Overleaf {project}")
    );
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%s", "main"]),
        "Add a local note"
    );
}

#[test]
fn push_message_ignores_upstream_history_nested_under_the_same_name() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    fs::create_dir(repos.upstream.join("paper")).unwrap();
    repos.publish_upstream("paper/appendix.tex", "initial appendix");
    success(&texv(workspace, &["init"]));
    commit_file(
        workspace,
        "paper/paper/appendix.tex",
        "local appendix",
        "Edit the appendix",
        None,
    );
    success(&texv(workspace, &["sync", "--push"]));
    let body = git(&repos.remote, &["log", "-1", "--format=%B", "main"]);
    assert!(body.starts_with("Edit the appendix\n"));
    assert!(!body.contains("paper/appendix.tex"));
    assert!(!body.contains("initial appendix"));
    assert_eq!(
        git(&repos.remote, &["show", "main:paper/appendix.tex"]),
        "local appendix"
    );
}

#[cfg(unix)]
#[test]
fn rejected_push_retry_keeps_unpublished_subjects() {
    use std::os::unix::fs::PermissionsExt;

    let repos = Repositories::new();
    let workspace = &repos.workspace;
    let hook = repos.remote.join("hooks/pre-receive");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    success(&texv(workspace, &["init"]));
    commit_file(
        workspace,
        "paper/methods.tex",
        "methods",
        "Add the methods section",
        None,
    );
    let upstream = git(&repos.remote, &["rev-parse", "main"]);
    let output = texv(workspace, &["sync", "--push"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("subtree push failed"));
    assert_eq!(git(&repos.remote, &["rev-parse", "main"]), upstream);

    commit_file(
        workspace,
        "paper/results.tex",
        "results",
        "Add the results section",
        None,
    );
    fs::remove_file(hook).unwrap();
    success(&texv(workspace, &["sync", "--push"]));
    assert_eq!(git(&repos.remote, &["rev-parse", "main^"]), upstream);
    let body = git(&repos.remote, &["log", "-1", "--format=%B", "main"]);
    assert_eq!(body.matches("Add the methods section").count(), 1);
    assert!(body.contains("\n- Add the methods section\n"));
    assert!(body.contains("\n- Add the results section\n"));
    assert!(body.starts_with("chore: sync paper (2 commits)\n"));
}

#[test]
fn dry_run_push_shows_the_publication_message() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    commit_file(
        workspace,
        "paper/methods.tex",
        "methods",
        "Add the methods section",
        Some(("Ada", "ada@example.com", "2020-01-02T03:04:05Z")),
    );
    let before = repo_state(workspace, &repos.remote);
    let head = git(workspace, &["rev-parse", "HEAD"]);

    let dry_run = texv(workspace, &["sync", "--push", "--dry-run"]);
    success(&dry_run);
    let text = stdout(&dry_run);
    let preview = text
        .split_once("\npublish-message:\n")
        .expect("publish-message")
        .1
        .split_once("\n\nincoming diff:\n")
        .expect("incoming diff")
        .0;
    assert_eq!(
        preview,
        format!("Add the methods section\n\ntexv-source: {head}")
    );
    assert_repo_unchanged(workspace, &repos.remote, &before);

    let explicit = texv(
        workspace,
        &[
            "sync",
            "--push",
            "--dry-run",
            "-m",
            "Publish the notes\n\nReviewed-by: Grace <grace@example.com>",
        ],
    );
    success(&explicit);
    let explicit_text = stdout(&explicit);
    assert!(
        explicit_text.contains(&format!(
            "\npublish-message:\nPublish the notes\n\nReviewed-by: Grace <grace@example.com>\ntexv-source: {head}\n"
        )),
        "{explicit_text}"
    );
    assert_repo_unchanged(workspace, &repos.remote, &before);

    success(&texv(workspace, &["sync", "--push"]));
    assert_eq!(
        git(&repos.remote, &["log", "-1", "--format=%B", "main"]),
        preview
    );

    git(&repos.upstream, &["pull", "--ff-only", "origin", "main"]);
    repos.publish_upstream("main.tex", "remote wording");
    commit_file(
        workspace,
        "paper/results.tex",
        "results",
        "Add the results section",
        None,
    );
    let incoming = texv(workspace, &["sync", "--push", "--dry-run"]);
    success(&incoming);
    let incoming_text = stdout(&incoming);
    assert!(
        incoming_text.contains(
            "\npublish-message:\nAdd the results section\n\ntexv-source: <workspace commit after the pull>\n"
        ),
        "{incoming_text}"
    );
    assert!(!incoming_text.contains(&format!("texv-source: {head}")));
}

#[test]
fn git_provider_syncs_directly_with_a_url_and_relative_local_path() {
    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    git(workspace, &["remote", "remove", "overleaf"]);
    commit(
        workspace,
        "texv.toml",
        "provider = \"git\"\nurl = \"../remote.git\"\nprefix = \"paper\"\n",
    );
    let nested = workspace.join("nested");
    fs::create_dir(&nested).unwrap();

    success(&texv(&nested, &["init"]));
    assert_eq!(
        fs::read_to_string(workspace.join("paper/main.tex")).unwrap(),
        "original"
    );

    repos.publish_upstream("main.tex", "upstream edit");
    commit(workspace, "paper/local.tex", "local edit");

    let status = texv(&nested, &["status", "--json"]);
    success(&status);
    let value: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(value["provider"].as_str(), Some("git"));
    assert_eq!(value["target"].as_str(), Some("../remote.git"));
    assert_eq!(value["would_publish"].as_bool(), Some(true));

    success(&texv(&nested, &["sync", "--push"]));
    assert_eq!(
        git(&repos.remote, &["show", "main:main.tex"]),
        "upstream edit"
    );
    assert_eq!(
        git(&repos.remote, &["show", "main:local.tex"]),
        "local edit"
    );
}

#[cfg(unix)]
#[test]
fn git_provider_does_not_inject_overleaf_credentials() {
    use std::os::unix::fs::PermissionsExt;

    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));
    fs::write(workspace.join(".env"), "OVERLEAF_GIT_TOKEN=secret\n").unwrap();

    let hook = workspace.join(".git/hooks/pre-push");
    fs::write(
        &hook,
        r"#!/bin/sh
set -eu
if printf 'protocol=https\nhost=git.overleaf.com\n\n' | git credential fill >/dev/null 2>&1; then
    exit 1
fi
",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    commit(workspace, "paper/local.tex", "local");
    let mut command = texv_command(workspace);
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(["sync", "--push"]);
    success(&command.output().unwrap());
}

#[cfg(unix)]
#[test]
fn overleaf_provider_supports_custom_base_url_with_path_and_token_env() {
    use std::os::unix::fs::PermissionsExt;

    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    commit(
        workspace,
        "texv.toml",
        "\
provider = \"overleaf\"
project_id = \"abc123\"

[providers.overleaf]
base_url = \"https://overleaf.example.edu/git/\"
token_env = \"UNI_OVERLEAF_TOKEN\"
",
    );
    let rewrite = format!("url.{}.insteadOf", repos.remote.display());
    git(
        workspace,
        &[
            "config",
            &rewrite,
            "https://overleaf.example.edu/git/abc123",
        ],
    );
    success(&texv(workspace, &["init"]));

    fs::write(workspace.join(".env"), "UNI_OVERLEAF_TOKEN='uni dotenv'\n").unwrap();
    let hook = workspace.join(".git/hooks/pre-push");
    fs::write(
        &hook,
        r#"#!/bin/sh
set -eu
actual=$(printf 'protocol=https\nhost=overleaf.example.edu\npath=git/abc123\n\n' | git credential fill)
expected=$(printf 'protocol=https\nhost=overleaf.example.edu\npath=git/abc123\nusername=git\npassword=%s\n' "$EXPECTED_TOKEN")
test "$actual" = "$expected"
if printf 'protocol=https\nhost=overleaf.example.edu\npath=other/repo\n\n' | git credential fill >/dev/null 2>&1; then
    exit 1
fi
if printf 'protocol=https\nhost=example.invalid\n\n' | git credential fill >/dev/null 2>&1; then
    exit 1
fi
"#,
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

    for (exported, expected) in [(None, "uni dotenv"), (Some("uni env"), "uni env")] {
        commit(workspace, "paper/local.tex", expected);
        let mut command = texv_command(workspace);
        command
            .env("EXPECTED_TOKEN", expected)
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["sync", "--push"]);
        if let Some(token) = exported {
            command.env("UNI_OVERLEAF_TOKEN", token);
        }
        let output = command.output().unwrap();
        success(&output);
        assert!(!String::from_utf8_lossy(&output.stdout).contains(expected));
        assert!(!String::from_utf8_lossy(&output.stderr).contains(expected));
    }
}

#[test]
fn named_projects_mix_overleaf_and_git_providers_with_shared_provider_settings() {
    let paper = Repositories::without_config();
    let notes = Repositories::without_config();
    let workspace = &paper.workspace;

    let rewrite = format!("url.{}.insteadOf", paper.remote.display());
    git(
        workspace,
        &["config", &rewrite, "https://overleaf.myuni.edu/git/abc123"],
    );
    commit(
        workspace,
        "texv.toml",
        &format!(
            "\
[providers.overleaf]
base_url = \"https://overleaf.myuni.edu/git\"

[projects.paper]
provider = \"overleaf\"
project_id = \"abc123\"
prefix = \"paper\"

[projects.notes]
provider = \"git\"
url = \"{}\"
prefix = \"notes\"
",
            notes.remote.display()
        ),
    );

    success(&texv(workspace, &["init", "--project", "paper"]));
    success(&texv(workspace, &["init", "--project", "notes"]));

    let paper_status = texv(workspace, &["status", "--json", "--project", "paper"]);
    success(&paper_status);
    let paper_json: serde_json::Value = serde_json::from_slice(&paper_status.stdout).unwrap();
    assert_eq!(paper_json["provider"].as_str(), Some("overleaf"));
    assert_eq!(
        paper_json["target"].as_str(),
        Some("https://overleaf.myuni.edu/git/abc123")
    );

    let notes_status = texv(workspace, &["status", "--json", "--project", "notes"]);
    success(&notes_status);
    let notes_json: serde_json::Value = serde_json::from_slice(&notes_status.stdout).unwrap();
    assert_eq!(notes_json["provider"].as_str(), Some("git"));

    paper.publish_upstream("main.tex", "paper upstream");
    notes.publish_upstream("main.tex", "notes upstream");
    commit(workspace, "paper/local.tex", "paper local");
    commit(workspace, "notes/local.tex", "notes local");

    success(&texv(workspace, &["sync", "--push", "--project", "paper"]));
    success(&texv(workspace, &["sync", "--push", "--project", "notes"]));
    assert_eq!(
        git(&paper.remote, &["show", "main:local.tex"]),
        "paper local"
    );
    assert_eq!(
        git(&notes.remote, &["show", "main:local.tex"]),
        "notes local"
    );
}

#[test]
fn write_config_persists_provider_and_preserves_providers_table() {
    let repos = Repositories::without_config();
    let workspace = &repos.workspace;
    let rewrite = format!("url.{}.insteadOf", repos.remote.display());
    git(
        workspace,
        &["config", &rewrite, "https://overleaf.myuni.edu/abc123"],
    );
    fs::write(
        workspace.join("texv.toml"),
        "\
# shared settings
[providers.overleaf]
base_url = \"https://overleaf.myuni.edu\"
",
    )
    .unwrap();
    success(&texv(
        workspace,
        &[
            "init",
            "--project-id",
            "abc123",
            "--prefix",
            "thesis",
            "--write-config",
            "texv",
        ],
    ));
    let written = fs::read_to_string(workspace.join("texv.toml")).unwrap();
    assert!(written.contains("# shared settings\n"), "{written}");
    assert!(written.contains("[providers.overleaf]\n"), "{written}");
    assert!(written.contains("provider = \"overleaf\"\n"), "{written}");
    assert!(written.contains("project_id = \"abc123\"\n"), "{written}");
    assert!(written.contains("prefix = \"thesis\"\n"), "{written}");

    let status = texv(workspace, &["status", "--json"]);
    success(&status);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(json["provider"].as_str(), Some("overleaf"));
    assert_eq!(
        json["target"].as_str(),
        Some("https://overleaf.myuni.edu/abc123")
    );
}

#[test]
fn artifact_record_check_strict_and_remove_in_standalone_repo() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    git(workspace, &["init", "-b", "main"]);
    fs::create_dir_all(workspace.join("paper/figures")).unwrap();
    fs::create_dir_all(workspace.join("scripts")).unwrap();
    commit(workspace, "scripts/plot.py", "print('v1')");
    commit(workspace, "paper/figures/loss.pdf", "pdf-v1");

    // Works without texv.toml.
    let empty_check = texv(workspace, &["artifact", "check", "--strict"]);
    success(&empty_check);
    assert!(stdout(&empty_check).contains("no artifacts recorded in paper/texv.lock"));

    success(&texv(
        workspace,
        &[
            "artifact",
            "record",
            "paper/figures/loss.pdf",
            "--source",
            "scripts/plot.py",
            "--note",
            "main figure",
        ],
    ));
    let lock = fs::read_to_string(workspace.join("paper/texv.lock")).unwrap();
    assert!(
        lock.starts_with("# Managed by texv; do not edit by hand.\nversion = 1\n"),
        "{lock}"
    );
    assert!(
        lock.contains("[outputs.\"paper/figures/loss.pdf\"]\n"),
        "{lock}"
    );
    assert!(lock.contains("digest = \"sha256:"), "{lock}");
    assert!(
        lock.contains(
            "[outputs.\"paper/figures/loss.pdf\".sources]\n\"scripts/plot.py\" = \"sha256:"
        ),
        "{lock}"
    );
    assert!(
        lock.contains("[outputs.\"paper/figures/loss.pdf\".meta]\n"),
        "{lock}"
    );
    assert!(lock.contains("note = \"main figure\""), "{lock}");

    let check = texv(workspace, &["artifact", "check", "--strict", "--json"]);
    success(&check);
    let report: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(report["total"].as_u64(), Some(1));
    assert_eq!(report["fresh"].as_u64(), Some(1));
    assert_eq!(report["tainted"].as_u64(), Some(0));
    assert_eq!(report["rebuild_dependencies"].as_bool(), Some(false));
    assert_eq!(
        report["entries"][0]["path"].as_str(),
        Some("figures/loss.pdf")
    );
    assert_eq!(report["entries"][0]["status"].as_str(), Some("fresh"));
    assert!(
        report["entries"][0]["digest"]
            .as_str()
            .unwrap()
            .starts_with("sha256:")
    );
    assert_eq!(report["entries"][0]["dirty"].as_bool(), Some(false));
    assert_eq!(report["entries"][0]["note"].as_str(), Some("main figure"));

    // Modify source -> stale, --strict exits 1.
    fs::write(workspace.join("scripts/plot.py"), "print('v2')").unwrap();
    let stale = texv(workspace, &["artifact", "check", "--strict", "--json"]);
    assert!(!stale.status.success());
    let stale_json: serde_json::Value = serde_json::from_slice(&stale.stdout).unwrap();
    assert_eq!(stale_json["stale"].as_u64(), Some(1));
    assert_eq!(stale_json["entries"][0]["status"].as_str(), Some("stale"));
    assert_eq!(
        stale_json["entries"][0]["reasons"],
        serde_json::json!([{"reason": "source_modified", "path": "scripts/plot.py"}])
    );
    let stale_text = texv(workspace, &["artifact", "check"]);
    success(&stale_text);
    assert!(
        stdout(&stale_text).contains("[sources: scripts/plot.py (modified)]"),
        "{}",
        stdout(&stale_text)
    );

    // Modify artifact -> drifted.
    fs::write(workspace.join("paper/figures/loss.pdf"), "pdf-v2").unwrap();
    let drifted = texv(workspace, &["artifact", "check", "--json"]);
    success(&drifted);
    let drifted_json: serde_json::Value = serde_json::from_slice(&drifted.stdout).unwrap();
    assert_eq!(drifted_json["drifted"].as_u64(), Some(1));

    // Delete artifact -> missing, then prune removes it.
    fs::remove_file(workspace.join("paper/figures/loss.pdf")).unwrap();
    let missing = texv(workspace, &["artifact", "check", "--strict"]);
    assert!(!missing.status.success());
    assert!(stdout(&missing).contains("missing\tfigures/loss.pdf"));

    success(&texv(workspace, &["artifact", "remove", "--prune"]));
    let after_prune = texv(workspace, &["artifact", "check", "--strict", "--json"]);
    success(&after_prune);
    let after_json: serde_json::Value = serde_json::from_slice(&after_prune.stdout).unwrap();
    assert_eq!(after_json["total"].as_u64(), Some(0));
}

#[test]
fn artifact_rerecord_guard_and_force_behavior() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    git(workspace, &["init", "-b", "main"]);
    fs::create_dir_all(workspace.join("paper/figures")).unwrap();
    fs::create_dir_all(workspace.join("scripts")).unwrap();
    commit(workspace, "scripts/plot.py", "print(1)");
    commit(workspace, "paper/figures/loss.pdf", "pdf-v1");

    success(&texv(
        workspace,
        &[
            "artifact",
            "record",
            "paper/figures/loss.pdf",
            "--source",
            "scripts/plot.py",
        ],
    ));

    let blocked = texv(workspace, &["artifact", "record", "paper/figures/loss.pdf"]);
    assert!(!blocked.status.success());
    let err = stderr(&blocked);
    assert!(err.contains("already tracks 1 source"), "{err}");
    assert!(
        err.contains("texv artifact record paper/figures/loss.pdf --source scripts/plot.py"),
        "{err}"
    );

    // --force drops previously tracked sources.
    success(&texv(
        workspace,
        &["artifact", "record", "paper/figures/loss.pdf", "--force"],
    ));
    let lock = fs::read_to_string(workspace.join("paper/texv.lock")).unwrap();
    assert!(!lock.contains("scripts/plot.py"), "{lock}");
}

#[test]
fn artifact_run_and_dirty_semantics() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    git(workspace, &["init", "-b", "main"]);
    fs::create_dir_all(workspace.join("paper/figures")).unwrap();
    fs::create_dir_all(workspace.join("scripts")).unwrap();
    fs::create_dir_all(workspace.join("data")).unwrap();
    commit(workspace, ".gitignore", "data/*.csv\n");
    commit(workspace, "scripts/gen.sh", "#!/bin/sh\necho ok\n");
    fs::write(workspace.join("data/run.csv"), "x,y\n1,2\n").unwrap();

    // Failing command leaves texv.lock untouched.
    let failed_run = texv(
        workspace,
        &[
            "artifact",
            "run",
            "--out",
            "paper/figures/out.txt",
            "--",
            "sh",
            "-c",
            "exit 2",
        ],
    );
    assert!(!failed_run.status.success());
    assert!(!workspace.join("paper/texv.lock").exists());

    // Succeeding run with gitignored source is NOT dirty.
    let ok_run = texv(
        workspace,
        &[
            "artifact",
            "run",
            "--out",
            "paper/figures/out.txt",
            "--source",
            "scripts/gen.sh",
            "--source",
            "data/run.csv",
            "--",
            "sh",
            "-c",
            "printf 'generated' > paper/figures/out.txt",
        ],
    );
    success(&ok_run);
    let check = texv(workspace, &["artifact", "check", "--strict", "--json"]);
    success(&check);
    let json: serde_json::Value = serde_json::from_slice(&check.stdout).unwrap();
    assert_eq!(json["entries"][0]["status"].as_str(), Some("fresh"));
    assert_eq!(json["entries"][0]["dirty"].as_bool(), Some(false));

    // Re-run without --source fails BEFORE executing the command.
    let marker = workspace.join("should_not_exist");
    let blocked_run = texv(
        workspace,
        &[
            "artifact",
            "run",
            "--out",
            "paper/figures/out.txt",
            "--",
            "sh",
            "-c",
            &format!("touch {}", marker.display()),
        ],
    );
    assert!(!blocked_run.status.success());
    assert!(!marker.exists());

    // Uncommitted edit to tracked source marks artifact dirty-built.
    fs::write(workspace.join("scripts/gen.sh"), "#!/bin/sh\necho dirty\n").unwrap();
    success(&texv(
        workspace,
        &[
            "artifact",
            "record",
            "paper/figures/out.txt",
            "--source",
            "scripts/gen.sh",
        ],
    ));
    let dirty_check = texv(workspace, &["artifact", "check", "--json"]);
    success(&dirty_check);
    let dirty_json: serde_json::Value = serde_json::from_slice(&dirty_check.stdout).unwrap();
    assert_eq!(dirty_json["tainted"].as_u64(), Some(1));
    assert_eq!(dirty_json["entries"][0]["status"].as_str(), Some("tainted"));
    assert_eq!(dirty_json["entries"][0]["dirty"].as_bool(), Some(true));
    let dirty_text = texv(workspace, &["artifact", "check"]);
    assert!(
        stdout(&dirty_text).contains("tainted\tfigures/out.txt (rev "),
        "{}",
        stdout(&dirty_text)
    );
    assert!(stdout(&dirty_text).contains(", dirty-built)"));
}

#[test]
fn artifact_works_from_subdirectory_with_projects_and_rejects_upstream_flags() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    git(workspace, &["init", "-b", "main"]);
    fs::create_dir_all(workspace.join("thesis/figs")).unwrap();
    fs::create_dir_all(workspace.join("scripts")).unwrap();
    commit(
        workspace,
        "texv.toml",
        "\
[projects.thesis]
provider = \"git\"
remote = \"origin\"
prefix = \"thesis\"
",
    );
    commit(workspace, "scripts/plot.py", "print(1)");
    commit(workspace, "thesis/figs/fig1.pdf", "pdf");

    // Running inside thesis/ resolves paths relative to cwd.
    let output = texv(
        &workspace.join("thesis"),
        &[
            "artifact",
            "record",
            "figs/fig1.pdf",
            "--source",
            "../scripts/plot.py",
        ],
    );
    success(&output);
    assert!(workspace.join("thesis/texv.lock").exists());

    // Remove by relative key works even after deletion.
    fs::remove_file(workspace.join("thesis/figs/fig1.pdf")).unwrap();
    success(&texv(workspace, &["artifact", "remove", "figs/fig1.pdf"]));

    // Rejects upstream-only flags.
    let bad = texv(workspace, &["artifact", "check", "--remote", "origin"]);
    assert!(!bad.status.success());
    assert!(stderr(&bad).contains("upstream flags"));
}

#[test]
fn status_and_sync_push_integrate_artifact_provenance() {
    let repos = Repositories::new();
    let workspace = &repos.workspace;
    success(&texv(workspace, &["init"]));

    // Without texv.lock, status --json omits `artifacts`.
    let clean_status = texv(workspace, &["status", "--json"]);
    success(&clean_status);
    let clean_json: serde_json::Value = serde_json::from_slice(&clean_status.stdout).unwrap();
    assert!(clean_json.get("artifacts").is_none());

    fs::create_dir_all(workspace.join("paper/figures")).unwrap();
    fs::create_dir_all(workspace.join("scripts")).unwrap();
    commit(workspace, "scripts/plot.py", "print(1)");
    commit(workspace, "paper/figures/fig.pdf", "v1");
    success(&texv(
        workspace,
        &[
            "artifact",
            "record",
            "paper/figures/fig.pdf",
            "--source",
            "scripts/plot.py",
        ],
    ));
    git(workspace, &["add", "paper/texv.lock"]);
    git(workspace, &["commit", "-m", "Record artifact provenance"]);

    // Modify source so artifact is stale.
    commit(workspace, "scripts/plot.py", "print(2)");

    let status = texv(workspace, &["status", "--json"]);
    success(&status);
    let json: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
    assert_eq!(json["artifacts"]["total"].as_u64(), Some(1));
    assert_eq!(json["artifacts"]["stale"].as_u64(), Some(1));
    assert_eq!(
        json["artifacts"]["issues"][0]["path"].as_str(),
        Some("figures/fig.pdf")
    );

    // sync --push warns on stderr but still pushes texv.lock to upstream.
    let push = texv(workspace, &["sync", "--push"]);
    success(&push);
    assert!(stderr(&push).contains("non-fresh artifacts (1 stale)"));
    let remote_lock = git(&repos.remote, &["show", "main:texv.lock"]);
    assert!(remote_lock.contains("figures/fig.pdf"));
}

#[test]
fn artifact_provenance_dag_propagates_staleness_and_rejects_cycles() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    git(workspace, &["init", "-b", "main"]);
    fs::create_dir_all(workspace.join("paper")).unwrap();
    fs::create_dir_all(workspace.join("scripts")).unwrap();
    commit(workspace, "scripts/sim.py", "print('v1')");
    commit(workspace, "paper/z_summary.csv", "summary-v1");
    commit(workspace, "paper/a_plot.pdf", "plot-v1");

    success(&texv(
        workspace,
        &[
            "artifact",
            "record",
            "paper/z_summary.csv",
            "--source",
            "scripts/sim.py",
        ],
    ));
    success(&texv(
        workspace,
        &[
            "artifact",
            "record",
            "paper/a_plot.pdf",
            "--source",
            "paper/z_summary.csv",
        ],
    ));

    let fresh = texv(workspace, &["artifact", "check", "--strict", "--json"]);
    success(&fresh);
    let fresh_json: serde_json::Value = serde_json::from_slice(&fresh.stdout).unwrap();
    assert_eq!(fresh_json["fresh"].as_u64(), Some(2));
    assert!(fresh_json.get("rebuild_order").is_none());

    // Editing the root script marks both the intermediate and downstream artifacts stale.
    fs::write(workspace.join("scripts/sim.py"), "print('v2')").unwrap();
    let stale_json_out = texv(workspace, &["artifact", "check", "--strict", "--json"]);
    assert!(!stale_json_out.status.success());
    let stale_json: serde_json::Value = serde_json::from_slice(&stale_json_out.stdout).unwrap();
    assert_eq!(stale_json["stale"].as_u64(), Some(2));
    assert_eq!(
        stale_json["rebuild_order"],
        serde_json::json!(["z_summary.csv", "a_plot.pdf"])
    );
    let plot = stale_json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["path"].as_str() == Some("a_plot.pdf"))
        .unwrap();
    assert_eq!(plot["status"].as_str(), Some("stale"));
    assert_eq!(
        plot["reasons"],
        serde_json::json!([{"reason": "upstream_stale", "path": "paper/z_summary.csv"}])
    );
    assert_eq!(stale_json["rebuild_dependencies"].as_bool(), Some(true));

    let stale_text = texv(workspace, &["artifact", "check"]);
    success(&stale_text);
    assert!(stdout(&stale_text).contains("rebuild-order: z_summary.csv, a_plot.pdf"));

    // Reject self-dependency.
    let self_cycle = texv(
        workspace,
        &[
            "artifact",
            "record",
            "paper/a_plot.pdf",
            "--source",
            "paper/a_plot.pdf",
        ],
    );
    assert!(!self_cycle.status.success());
    assert!(stderr(&self_cycle).contains("cannot list itself as a source"));

    // Reject a cycle closed via `record`.
    let record_cycle = texv(
        workspace,
        &[
            "artifact",
            "record",
            "paper/z_summary.csv",
            "--source",
            "paper/a_plot.pdf",
        ],
    );
    assert!(!record_cycle.status.success());
    assert!(stderr(&record_cycle).contains("provenance dependency cycle detected"));

    // Reject a cycle via `run` BEFORE executing the command.
    let marker = workspace.join("cycle_marker");
    let run_cycle = texv(
        workspace,
        &[
            "artifact",
            "run",
            "--out",
            "paper/z_summary.csv",
            "--source",
            "paper/a_plot.pdf",
            "--",
            "sh",
            "-c",
            &format!("touch {}", marker.display()),
        ],
    );
    assert!(!run_cycle.status.success());
    assert!(stderr(&run_cycle).contains("provenance dependency cycle detected"));
    assert!(!marker.exists());
}

#[test]
fn artifact_migrate_converts_legacy_lockfiles_that_other_commands_refuse() {
    let temp = TempDir::new().unwrap();
    let workspace = temp.path();
    git(workspace, &["init", "-b", "main"]);
    fs::create_dir_all(workspace.join("paper/figures")).unwrap();
    fs::create_dir_all(workspace.join("scripts")).unwrap();
    commit(workspace, "scripts/plot.py", "print(1)");
    commit(workspace, "paper/figures/loss.pdf", "pdf-v1");
    success(&texv(
        workspace,
        &[
            "artifact",
            "record",
            "paper/figures/loss.pdf",
            "--source",
            "scripts/plot.py",
        ],
    ));
    let current = fs::read_to_string(workspace.join("paper/texv.lock")).unwrap();
    let digest = |key: &str| {
        let start = current.find(key).unwrap() + key.len();
        current[start..start + 64].to_owned()
    };
    let legacy = format!(
        "\
# Managed by texv; do not edit by hand.
version = 1

[[artifact]]
path = \"figures/loss.pdf\"
sha256 = \"{}\"
git_rev = \"{}\"
dirty = false
generated_at = \"2026-12-09T14:30:00Z\"

[[artifact.sources]]
path = \"scripts/plot.py\"
sha256 = \"{}\"
",
        digest("digest = \"sha256:"),
        git(workspace, &["rev-parse", "HEAD"]),
        digest("\"scripts/plot.py\" = \"sha256:"),
    );
    fs::write(workspace.join("paper/texv.lock"), &legacy).unwrap();

    for args in [
        &["artifact", "check"][..],
        &["artifact", "remove", "--prune"][..],
        &["artifact", "record", "paper/figures/loss.pdf", "--force"][..],
        &[
            "artifact",
            "run",
            "--out",
            "paper/figures/loss.pdf",
            "--",
            "touch",
            "run_marker",
        ][..],
    ] {
        let refused = texv(workspace, args);
        assert!(!refused.status.success(), "{args:?}");
        assert!(
            stderr(&refused).contains(
                "paper/texv.lock uses the lockfile format of texv 0.4 and earlier; run `texv artifact migrate` to convert it"
            ),
            "{}",
            stderr(&refused)
        );
    }
    assert!(!workspace.join("run_marker").exists());
    assert_eq!(
        fs::read_to_string(workspace.join("paper/texv.lock")).unwrap(),
        legacy
    );

    let migrated = texv(workspace, &["artifact", "migrate"]);
    success(&migrated);
    assert_eq!(stdout(&migrated), "migrated paper/texv.lock (1 artifact)\n");
    let lock = fs::read_to_string(workspace.join("paper/texv.lock")).unwrap();
    assert!(
        lock.contains("[outputs.\"paper/figures/loss.pdf\"]\n"),
        "{lock}"
    );
    assert!(
        lock.contains("generated_at = \"2026-12-09T14:30:00Z\"\n"),
        "{lock}"
    );
    let check = texv(workspace, &["artifact", "check", "--strict"]);
    success(&check);
    assert!(stdout(&check).contains("fresh\tfigures/loss.pdf"));

    let again = texv(workspace, &["artifact", "migrate"]);
    success(&again);
    assert_eq!(
        stdout(&again),
        "paper/texv.lock already uses the current format\n"
    );
}
