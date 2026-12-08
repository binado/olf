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

Commit local changes before syncing. If the pull conflicts, resolve and commit
the conflict with Git, then rerun `olf sync --push`.

When there are changes to publish, `olf sync --push` creates one commit with the
merged subtree contents on top of the fetched remote tip. It records that commit
in the workspace with a merge that leaves workspace files as they were after the
pull, then attempts a fast-forward push. If the remote rejects the push, the local
merge remains in place and you can retry with `olf sync --push`.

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
