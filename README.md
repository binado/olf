# olf

Synchronize an Overleaf project as a subtree of a Git repository. `olf sync` pulls
Overleaf changes. `olf sync --push` pulls first, then pushes committed changes under
the subtree directory. The rest of the workspace stays out of the Overleaf repository.

## Install

olf requires Git with the `git subtree` command available.

Once wheels are published on PyPI, install the CLI with Python 3.8 or newer.

```sh
python -m pip install olf
olf --version
```

To build from source, use Rust 1.85 or newer.

```sh
cargo install --path crates/olf --locked
```

## Set up a project

Put the Overleaf project ID in `olf.toml` at the root of your Git worktree. The ID
is the last component of the project’s Git URL.

```toml
project_id = "1234567890abcdef12345678"
```

Export `OVERLEAF_GIT_TOKEN` or set it in a repository-root `.env` file. An
exported value takes precedence. Git supplies the token to
`https://git.overleaf.com` through a process-local credential helper. With neither
source set, Git uses its normal credential configuration.

`init` and `sync` maintain a managed block in `.git/info/exclude` so Git ignores
`.env` and LaTeX build artifacts: `*.aux`, `*.log`, `*.out`, `*.toc`, `*.lof`,
`*.lot`, `*.fls`, `*.fdb_latexmk`, `*.synctex.gz`, `*.bbl`, `*.blg`, `*.bcf`,
`*.run.xml`, `*.xdv`, `*.nav`, `*.snm`, and `*.vrb`. Lines outside that block are
left alone. Exclude rules do not untrack a file that is already committed. If a
build artifact is already tracked under the subtree, olf warns and continues;
remove it with `git rm --cached -- <path>` and commit.

From a Git worktree with an initial commit:

```sh
olf init paper
olf sync
olf sync --push
```

`init` imports the project’s history and creates a commit under a new directory.
For another directory, pass `olf init docs/paper` and
`olf sync --prefix docs/paper`. Paths are relative to the worktree root, including
when you run the command from a subdirectory. olf follows the remote's advertised
default branch, whether it is `main`, `master`, or another branch. If the remote
does not advertise a default and has a single branch, olf uses that branch. Use
`--branch NAME` to select a specific branch or resolve an ambiguous default.

Pass `--project-id ID` to override `olf.toml` for one invocation. With no project
ID, olf uses the existing Git remote named `overleaf`. Pass `--remote NAME` to
select another existing remote or to bypass a configured project ID.

## Existing subtrees

If you imported the project with `git subtree add` using full history, start
with `olf sync`. Git history must contain the original import commit at the
selected path, and the remote branch must descend from that import's source
commit. olf follows the directory through workspace history and stops at
removals, so re-importing under the same path supersedes the old association.
Sync refuses ambiguous history when different imports meet at a merge.
Renamed prefixes, squash imports, and rewritten histories that discard the
import commit are unsupported. Git ancestry is the association
check, so mirrors and branches descended from the same import are eligible.
When pushing through a named Git remote, its fetch and push URLs must match.

Commit local changes before syncing. If the pull conflicts, resolve the files
and commit, then rerun `olf sync --push`. Do not commit conflict markers. Until
that merge is committed or aborted with `git merge --abort`, further syncs
refuse.

`sync` checks the worktree before it contacts Overleaf, and refuses when:

- HEAD is detached. Check out a branch with `git switch <branch>`. A push from
  a detached HEAD would publish to Overleaf and leave the recording commit off
  every branch.
- A merge or rebase is in progress. Finish it, or abort it with
  `git merge --abort` or `git rebase --abort`.
- A file under the subtree contains conflict markers (`<<<<<<<`, `=======`, and
  `>>>>>>>`) in the latest commit, the index, or the worktree. Remove the
  markers and commit. Markers left in place are what the next `sync --push`
  would publish.

When there are changes to publish, `olf sync --push` creates one commit with the
merged subtree contents on top of the fetched remote tip. It records that commit
on the current branch with an ours merge (workspace files stay as they were
after the pull), then attempts a fast-forward push. The recording commit is
written directly, so a commit-msg hook or commit signing failure cannot leave
`MERGE_HEAD` behind. Staged changes are refused before that commit is created;
commit them or unstage them with `git restore --staged :/`. If the remote
rejects the push, the recording commit stays on the branch and a later
`olf sync --push` retries the push.

## Exit codes

| Code | Meaning |
| ---: | --- |
| 0 | Success. A warning about already-tracked artifacts may still be printed. |
| 1 | Sync or setup failed. |
| 2 | Invalid arguments. |
| 3 | HEAD is detached. |
| 4 | A merge or rebase is in progress. |
| 5 | The subtree contains conflict markers. |

## Development

Run `just fmt-check`, `just lint`, and `just test`. To run the CLI from source,
use `cargo run -p olf -- --help`.

## PyPI releases

The **Release** workflow builds and tests wheels on pull requests, manual runs,
and pushes of tags matching `v*`. Download the wheel for your platform from the
workflow artifacts to try it before publication.

For a PyPI release, configure a [Trusted Publisher][trusted-publisher] for owner
`binado`, repository `olf`, workflow `release.yml`, and environment `pypi`.
Push a tag `v<VERSION>` matching the version in the root `Cargo.toml`. After
every wheel passes its install check, the publish job uploads the wheels from
that run to PyPI.

For a TestPyPI run, configure a separate Trusted Publisher on TestPyPI for the
`testpypi` environment and enable the `test-pypi` input when running the workflow
manually. Manual runs build and test only by default.

[trusted-publisher]: https://docs.pypi.org/trusted-publishers/creating-a-project-through-oidc/
