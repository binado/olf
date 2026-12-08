# olf

Synchronize an Overleaf project as a subtree of a Git repository. `olf sync` pulls
Overleaf changes. `olf sync --push` pulls first, then pushes committed changes under
the subtree directory. The rest of the workspace stays out of the Overleaf repository.

## Install

Requires Rust 1.85 or newer and Git with the `git subtree` command available.

```sh
cargo install --path crates/olf --locked
```

## Set up a project

Put the Overleaf project ID in `olf.toml` at the root of your Git worktree. The ID
is the last component of the project’s Git URL.

```toml
project_id = "1234567890abcdef12345678"
```

Export `OVERLEAF_GIT_TOKEN` or set it in a repository-root `.env` file that Git
ignores. An exported value takes precedence. Git supplies the token to
`https://git.overleaf.com` through a process-local credential helper. With neither
source set, Git uses its normal credential configuration.

From a Git worktree with an initial commit:

```sh
olf init paper
olf sync
olf sync --push
```

`init` imports the project’s history and creates a commit under a new directory.
For another directory, pass `olf init docs/paper` and
`olf sync --prefix docs/paper`. Paths are relative to the worktree root, including
when you run the command from a subdirectory. The default branch is `main`.
Use `--branch` on both commands when the project uses a different branch.

Pass `--project-id ID` to override `olf.toml` for one invocation. With no project
ID, olf uses the existing Git remote named `overleaf`. Pass `--remote NAME` to
select another existing remote or to bypass a configured project ID.

## Existing subtrees

If you already imported the project with `git subtree`, start with `olf sync`.
Commit local changes before syncing. If the pull fails or conflicts, olf exits
with an error before pushing. Resolve and commit any merge conflicts with Git,
then rerun `olf sync --push`.

## Development

Run `just fmt-check`, `just lint`, and `just test`. To run the CLI from source,
use `cargo run -p olf -- --help`.
