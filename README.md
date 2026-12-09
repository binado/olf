# texv

Synchronize an Overleaf project as a subtree of a Git repository. `texv sync` pulls
Overleaf changes. `texv sync --push` pulls first, then pushes committed changes under
the subtree directory. The rest of the workspace stays out of the Overleaf repository.
`texv status` and `texv sync --dry-run` report that work before anything is merged
or pushed.

## Install

texv requires Git with the `git subtree` command available.

Once wheels are published on PyPI, install the CLI with Python 3.8 or newer.

```sh
python -m pip install texv
texv --version
```

To build from source, use Rust 1.85 or newer.

```sh
cargo install --path crates/texv --locked
```

## Set up a project

Configuration lives at the root of the Git worktree, in `texv.toml` or in a
`[tool.texv]` table in `pyproject.toml`. Both files use the same keys. Precedence
is command-line flags, then `texv.toml`, then `[tool.texv]`. `--project-id`,
`--remote`, `--branch`, `--prefix`, and the positional prefix each replace the
configured value. `--remote` bypasses a configured project ID, and
`--project-id` bypasses a configured remote.

If `texv.toml` exists and `pyproject.toml` also contains `[tool.texv]`, texv exits
with an error and names both files. An `texv.toml` file counts even when it is
empty. Delete one of the two configurations; values are not merged across files.

`project_id` is the last component of the project’s Git URL, not the URL itself.
`https://git.overleaf.com/1234567890abcdef12345678` is rejected, and the error
tells you to use `1234567890abcdef12345678`.

```toml
project_id = "1234567890abcdef12345678"
prefix = "paper" # subtree path; defaults to paper
# branch = "main" # optional; defaults to the remote HEAD
```

`remote` names an existing Git remote and is mutually exclusive with
`project_id`. When neither is set, texv uses a remote named `overleaf`. If that
remote does not exist, the error includes its name. The same table can be written
under `[tool.texv]` in `pyproject.toml`.

Several Overleaf projects can share one repository. Each named table has its own
`project_id` or `remote`, `prefix`, and optional `branch`. With exactly one
entry, texv selects it. With more than one, pass `--project NAME`.

```toml
[projects.thesis]
project_id = "1234567890abcdef12345678"
prefix = "thesis"

[projects.notes]
project_id = "abcdef1234567890abcdef12"
prefix = "notes"
branch = "main"
```

In `pyproject.toml` those tables are `[tool.texv.projects.thesis]` and
`[tool.texv.projects.notes]`. Top-level keys together with `[projects]` are an
error; use one form.

Export `OVERLEAF_GIT_TOKEN` or set it in a repository-root `.env` file. An
exported value takes precedence. Git supplies the token to
`https://git.overleaf.com` through a process-local credential helper. With neither
source set, Git uses its normal credential configuration.

`init` and `sync` maintain a managed block in `.git/info/exclude` so Git ignores
`.env` and LaTeX build artifacts: `*.aux`, `*.log`, `*.out`, `*.toc`, `*.lof`,
`*.lot`, `*.fls`, `*.fdb_latexmk`, `*.synctex.gz`, `*.bbl`, `*.blg`, `*.bcf`,
`*.run.xml`, `*.xdv`, `*.nav`, `*.snm`, and `*.vrb`. Lines outside that block are
left alone. Exclude rules do not untrack a file that is already committed. If a
build artifact is already tracked under the subtree, texv warns and continues;
remove it with `git rm --cached -- <path>` and commit.

From a Git worktree with an initial commit:

```sh
texv init paper
texv status
texv sync --dry-run
texv sync
texv sync --push
texv sync --push -m "Revise the methods"
```

`init` imports the project’s history and creates a commit under a new directory.
`init`, `sync` (including `--dry-run`), and `status` take the subtree path the
same way: `--prefix PATH` or a positional `PATH`. `texv init docs/paper`,
`texv status docs/paper`, and `texv sync --dry-run docs/paper` all select
`docs/paper`. Paths are relative to the worktree root, including when you run
the command from a subdirectory. The default path is the configured `prefix`,
or `paper`. `--project` selects a named project for every command.

`texv init --write-config texv` records the prefix used for that import in
`texv.toml`, and the project id or remote and the branch when those were set.
`--write-config pyproject` records the same settings under `[tool.texv]` and
leaves the rest of `pyproject.toml` unchanged, including comments. Writing one
file while the other already defines configuration is an error. With
`--project NAME`, or when the only configured project is selected
automatically, the settings are written to that named table.

texv follows the remote's advertised default branch, whether it is `main`,
`master`, or another branch. If the remote does not advertise a default and has
a single branch, texv uses that branch. Use `--branch NAME` to select a specific
branch or resolve an ambiguous default. A configured `branch` is used when the
flag is omitted.

Pass `--project-id ID` to override the configured project for one invocation.
Pass `--remote NAME` to select another existing remote or to bypass a configured
project ID.

## Preview

`texv status` and `texv sync --dry-run` use the same project, remote, branch, and
prefix resolution as `sync`, including `--project` and a positional path.
`texv status` compares the subtree with Overleaf. It resolves the remote tip
with `git ls-remote`, then fetches that commit without updating refs or
`FETCH_HEAD`. The last sync is the newest Overleaf commit already recorded in
workspace history: the upstream parent of the latest subtree merge, or the
commit recorded by the latest successful push.

The report lists incoming commits and files, outgoing files under the prefix
since that sync, and whether the merge would conflict. Paths are relative to
the subtree. `would-publish` is yes when a clean `texv sync --push` would
create a new Overleaf commit from the committed subtree. Uncommitted changes
to tracked files set `worktree: dirty`; sync refuses to merge until they are
committed or stashed. Untracked files are ignored. `incoming-commits` counts
Overleaf commits after the last sync, including commits that do not change
files.

The same report names safety conditions that `texv sync` refuses before it
contacts Overleaf. `detached-head` is yes when HEAD is not a branch.
`unfinished` is `merge` or `rebase` while that operation is in progress, and
`none` otherwise. `conflict-markers` lists subtree paths that contain conflict
markers, from the repository root. `refusal` is `detached HEAD`,
`merge in progress`, `rebase in progress`, or `conflict markers` in that
priority, or `none`. Staged changes do not set `refusal`; only `texv sync --push`
refuses them, and `texv sync --push --dry-run` says
`push: blocked; the index has staged changes`. `texv status` and
`texv sync --dry-run` print this and exit 0. They do not update
`.git/info/exclude`. `texv sync` itself still refuses with exit codes 3, 4, and
5, and still updates the exclude file.

`texv status --json` prints the same report for agents:

```json
{
  "target": "overleaf",
  "prefix": "paper",
  "branch": "refs/heads/main",
  "upstream": "<commit>",
  "last_sync": "<commit>",
  "incoming_commits": 0,
  "incoming": [],
  "outgoing": [],
  "would_conflict": false,
  "conflict_files": [],
  "would_publish": false,
  "worktree_dirty": false,
  "detached_head": false,
  "unfinished": null,
  "conflict_markers": [],
  "staged_changes": false,
  "refusal": null
}
```

An incoming or outgoing entry has `status` and `path`. Renames also include
`previous_path`.

`texv sync --dry-run` runs the same provenance checks as `texv sync` and prints
the summary plus unified diffs. `texv sync --push --dry-run` also reports
whether that push would publish. When it would, `publish-message:` is the
commit message, including the `texv-source:` trailer. If the pull is already
contained in HEAD, the trailer names that commit. If the pull would create a
merge, the trailer is `<workspace commit after the pull>` because that commit
does not exist yet. Bytes in a diff that are not UTF-8 are shown with the
Unicode replacement character. Both leave refs, `FETCH_HEAD`, the worktree, and
the remote unchanged. Status and dry-run accept the same `--prefix`, `--branch`,
`--remote`, `--project-id`, and `--message` options as sync.

```sh
texv status
texv status --json --prefix docs/paper
texv sync --dry-run
texv sync --push --dry-run
```

## Existing subtrees

If you imported the project with `git subtree add` using full history, start
with `texv sync`. Git history must contain the original import commit at the
selected path, and the remote branch must descend from that import's source
commit. texv follows the directory through workspace history and stops at
removals, so re-importing under the same path supersedes the old association.
Sync refuses ambiguous history when different imports meet at a merge.
Renamed prefixes, squash imports, and rewritten histories that discard the
import commit are unsupported. Git ancestry is the association
check, so mirrors and branches descended from the same import are eligible.
When pushing through a named Git remote, its fetch and push URLs must match.

Commit local changes before syncing. If the pull conflicts, resolve the files
and commit, then rerun `texv sync --push`. Do not commit conflict markers. Until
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

When there are changes to publish, `texv sync --push` creates one commit with the
merged subtree contents on top of the fetched remote tip. It records that commit
on the current branch with an ours merge (workspace files stay as they were
after the pull), then attempts a fast-forward push. The recording commit is
written directly, so a commit-msg hook or commit signing failure cannot leave
`MERGE_HEAD` behind. Staged changes are refused before that commit is created;
commit them or unstage them with `git restore --staged :/`. If the remote
rejects the push, the recording commit stays on the branch and a later
`texv sync --push` retries the push.

## Commit messages

Pass `-m` or `--message` with `--push` to set the Overleaf commit message. Without
it, texv writes the message from local commits that changed the subtree since the
last sync that actually reached the remote (or since the import, if nothing has
been published):

- One such commit: its subject.
- Several: a subject `chore: sync <prefix> (N commits)` and a bullet list of
  subjects, oldest first. At most 20 subjects are listed; further ones are
  reported as `- ... and N more`. Each generated line is truncated to 100
  characters.
- None (for example, only a merge commit changed the prefix): `chore: sync
  <prefix> from workspace`.

Commits on merged topic branches are included. Merge commits themselves are not,
and neither are commits that already belong to the remote history. An explicit
message is kept as written. In every case texv adds an `texv-source: <sha>` trailer
naming the workspace commit that was published. That commit is not in the
Overleaf repository; it is the parent recorded in the workspace.

The Overleaf commit's committer is Git's committer identity and the current time.
When the commits above share one author, that name and email are used. A single
commit also keeps its author date; several commits by the same author are dated
now, ignoring `GIT_AUTHOR_DATE`. Differing authors, or no usable author, leave
the author to Git's usual identity. `--message` does not change this.

The workspace commits texv creates name the subtree and the project. A project id
is shown as `Overleaf <id>`; a Git remote is shown by its name.

- Pull: `chore: merge <prefix> from <project>`
- Recorded push: `chore: record sync of <prefix> to <project>`

Those commits use Git's normal author and committer. The recorded push is what
the next sync treats as the previous publication. It is written with
`git commit-tree`, so a commit-msg hook or commit signing failure cannot leave
`MERGE_HEAD` behind.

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
use `cargo run -p texv -- --help`.

## PyPI releases

The **Release** workflow builds and tests wheels on pull requests, manual runs,
and pushes of tags matching `v*`. Download the wheel for your platform from the
workflow artifacts to try it before publication.

For a PyPI release, configure a [Trusted Publisher][trusted-publisher] for owner
`binado`, repository `texv`, workflow `release.yml`, and environment `pypi`.
Push a tag `v<VERSION>` matching the version in the root `Cargo.toml`. After
every wheel passes its install check, the publish job uploads the wheels from
that run to PyPI.

For a TestPyPI run, configure a separate Trusted Publisher on TestPyPI for the
`testpypi` environment and enable the `test-pypi` input when running the workflow
manually. Manual runs build and test only by default.

[trusted-publisher]: https://docs.pypi.org/trusted-publishers/creating-a-project-through-oidc/
