# texv

Synchronize a LaTeX project as a subtree of a Git repository. `texv sync` pulls
upstream changes. `texv sync --push` pulls first, then pushes committed changes under
the subtree directory. The rest of the workspace stays out of the upstream repository.
`texv status` and `texv sync --dry-run` report that work before anything is merged
or pushed.

## Install

texv requires Git with the `git subtree` command available.

Once wheels are published on PyPI, install the CLI with Python 3.8 or newer.

```sh
python -m pip install texv
texv --version
```

To build from source, use Rust 1.88 or newer.

```sh
cargo install --path crates/texv --locked
```

## Set up a project

Configuration lives at the root of the Git worktree, in `texv.toml` or in a
`[tool.texv]` table in `pyproject.toml`. Both files use the same keys. Precedence
is command-line flags, then `texv.toml`, then `[tool.texv]`. `--provider`,
`--project-id`, `--remote`, `--url`, `--branch`, `--prefix`, and the positional
prefix each replace the configured value. Passing `--project-id`, `--remote`, or
`--url` without `--provider` switches the effective provider to match that flag.

If `texv.toml` exists and `pyproject.toml` also contains `[tool.texv]`, texv exits
with an error and names both files. An `texv.toml` file counts even when it is
empty. Delete one of the two configurations; values are not merged across files.

### Providers

texv supports two Git-backed providers:

- **`overleaf`**: targets an Overleaf Git repository via `project_id`.
  `project_id` is the last component of the project’s Git URL, not the URL itself.
  `https://git.overleaf.com/1234567890abcdef12345678` is rejected, and the error
  tells you to use `1234567890abcdef12345678`.
- **`git`**: targets any Git upstream via either `remote` (an existing Git remote
  name) or `url` (a Git URL or local repository path), mutually exclusive.

`provider` can be set explicitly (`provider = "overleaf"` or `provider = "git"`),
or inferred from `project_id` (`overleaf`) or `remote`/`url` (`git`).

```toml
provider = "overleaf"
project_id = "1234567890abcdef12345678"
prefix = "paper" # subtree path; defaults to paper
# branch = "main" # optional; defaults to the remote HEAD
```

Or using the `git` provider with a remote or local path:

```toml
provider = "git"
url = "../paper.git" # or remote = "origin"
prefix = "paper"
```

Shared provider settings live under `[providers.<name>]` (or
`[tool.texv.providers.<name>]` in `pyproject.toml`). For `overleaf`, you can
configure a self-hosted instance and token environment variable:

```toml
[providers.overleaf]
base_url = "https://overleaf.myuni.edu/git" # optional; defaults to https://git.overleaf.com
token_env = "UNI_OVERLEAF_TOKEN"            # optional; defaults to OVERLEAF_GIT_TOKEN
```

Export the configured token variable (`OVERLEAF_GIT_TOKEN` by default) or set it
in a repository-root `.env` file. An exported value takes precedence. For the
`overleaf` provider, Git supplies the token to `base_url` through a process-local
credential helper. With neither source set, or when using the `git` provider, Git
uses its normal credential configuration.

### Multiple projects

Several projects can share one repository, mixing providers as needed. Each named
table has its own `provider`, target (`project_id`, `remote`, or `url`), `prefix`,
and optional `branch`. With exactly one entry, texv selects it. With more than one,
pass `--project NAME`.

```toml
[providers.overleaf]
base_url = "https://overleaf.myuni.edu/git"

[projects.thesis]
provider = "overleaf"
project_id = "1234567890abcdef12345678"
prefix = "thesis"

[projects.notes]
provider = "git"
url = "git@github.com:me/notes.git"
prefix = "notes"
branch = "main"
```

In `pyproject.toml` those tables are `[tool.texv.providers.overleaf]`,
`[tool.texv.projects.thesis]`, and `[tool.texv.projects.notes]`. Top-level
project keys together with `[projects]` are an error; use one form.
`[providers.*]` can be combined with either form.

### Excludes and usage

`init` and `sync` maintain a managed block in `.git/info/exclude` so Git ignores
`.env` and LaTeX build artifacts: `*.aux`, `*.log`, `*.out`, `*.toc`, `*.lof`,
`*.lot`, `*.fls`, `*.fdb_latexmk`, `*.synctex.gz`, `*.bbl`, `*.blg`, `*.bcf`,
`*.run.xml`, `*.xdv`, `*.nav`, `*.snm`, and `*.vrb`. Lines outside that block are
left alone. Exclude rules do not untrack a file that is already committed. If a
build artifact is already tracked under the subtree, texv warns and continues;
remove it with `git rm --cached -- <path>` and commit.

From a Git worktree with an initial commit:

```sh
texv init paper --project-id 1234567890abcdef12345678 --write-config texv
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

`texv init --write-config texv` records `provider`, the target (`project_id`,
`remote`, or `url`), `prefix`, and `branch` (when set) in `texv.toml`.
`--write-config pyproject` records the same settings under `[tool.texv]` and
leaves the rest of `pyproject.toml` unchanged, including comments and any
`[providers.*]` settings. Writing one file while the other already defines
configuration is an error. With `--project NAME`, or when the only configured
project is selected automatically, the settings are written to that named table.

texv follows the remote's advertised default branch, whether it is `main`,
`master`, or another branch. If the remote does not advertise a default and has
a single branch, texv uses that branch. Use `--branch NAME` to select a specific
branch or resolve an ambiguous default. A configured `branch` is used when the
flag is omitted.

Pass `--provider <overleaf|git>` with `--project-id ID`, `--remote NAME`, or
`--url URL` to override the configured upstream for one invocation.

## Preview

`texv status` and `texv sync --dry-run` use the same project, provider, target,
branch, and prefix resolution as `sync`, including `--project` and a positional
path. `texv status` compares the subtree with the upstream. It resolves the remote
tip with `git ls-remote`, then fetches that commit without updating refs or
`FETCH_HEAD`. The last sync is the newest upstream commit already recorded in
workspace history: the upstream parent of the latest subtree merge, or the
commit recorded by the latest successful push.

The report lists incoming commits and files, outgoing files under the prefix
since that sync, and whether the merge would conflict. Paths are relative to
the subtree. `would-publish` is yes when a clean `texv sync --push` would
create a new upstream commit from the committed subtree. Uncommitted changes
to tracked files set `worktree: dirty`; sync refuses to merge until they are
committed or stashed. Untracked files are ignored. `incoming-commits` counts
upstream commits after the last sync, including commits that do not change
files.

The same report names safety conditions that `texv sync` refuses before it
contacts the upstream. `detached-head` is yes when HEAD is not a branch.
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
  "provider": "overleaf",
  "target": "https://git.overleaf.com/1234567890abcdef12345678",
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
the upstream unchanged. Status and dry-run accept the same `--prefix`, `--branch`,
`--provider`, `--project-id`, `--remote`, `--url`, and `--message` options as
sync.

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

`sync` checks the worktree before it contacts the upstream, and refuses when:

- HEAD is detached. Check out a branch with `git switch <branch>`. A push from
  a detached HEAD would publish to the upstream and leave the recording commit off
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
commit them or unstage them with `git restore --staged :/`. If the upstream
rejects the push, the recording commit stays on the branch and a later
`texv sync --push` retries the push.

## Commit messages

Pass `-m` or `--message` with `--push` to set the upstream commit message. Without
it, texv writes the message from local commits that changed the subtree since the
last sync that actually reached the upstream (or since the import, if nothing has
been published):

- One such commit: its subject.
- Several: a subject `chore: sync <prefix> (N commits)` and a bullet list of
  subjects, oldest first. At most 20 subjects are listed; further ones are
  reported as `- ... and N more`. Each generated line is truncated to 100
  characters.
- None (for example, only a merge commit changed the prefix): `chore: sync
  <prefix> from workspace`.

Commits on merged topic branches are included. Merge commits themselves are not,
and neither are commits that already belong to the upstream history. An explicit
message is kept as written. In every case texv adds an `texv-source: <sha>` trailer
naming the workspace commit that was published. That commit is not in the
upstream repository; it is the parent recorded in the workspace.

The upstream commit's committer is Git's committer identity and the current time.
When the commits above share one author, that name and email are used. A single
commit also keeps its author date; several commits by the same author are dated
now, ignoring `GIT_AUTHOR_DATE`. Differing authors, or no usable author, leave
the author to Git's usual identity. `--message` does not change this.

The workspace commits texv creates name the subtree and the project. A project id
is shown as `Overleaf <id>`; a Git remote or URL is shown by its name or URL.

- Pull: `chore: merge <prefix> from <project>`
- Recorded push: `chore: record sync of <prefix> to <project>`

Those commits use Git's normal author and committer. The recorded push is what
the next sync treats as the previous publication. It is written with
`git commit-tree`, so a commit-msg hook or commit signing failure cannot leave
`MERGE_HEAD` behind.

## Artifact provenance

`texv artifact` tracks generated LaTeX artifacts (such as figures or tables) in a
machine-managed `<prefix>/texv.lock` file so you can tell which commit produced
them and whether any inputs have changed. Because `texv.lock` lives inside the
subtree, it syncs to the upstream repository alongside your paper files. The
lockfile is read and written with the [selo] crate.

```sh
texv artifact record paper/figures/loss.pdf --source scripts/plot_loss.py --source data/final.csv
texv artifact run --out paper/figures/loss.pdf --source scripts/plot_loss.py -- python scripts/plot_loss.py
texv artifact check
texv artifact check --json --strict
texv artifact remove paper/figures/loss.pdf
texv artifact remove --prune
texv artifact migrate
```

- `record` hashes each artifact under `<prefix>` and each `--source` file
  (including gitignored data files), and records `HEAD`, whether the worktree
  was dirty, and the UTC timestamp in `<prefix>/texv.lock`. Sources can live
  anywhere in the repository outside `.git`.
- `run` executes the command in your current working directory, verifies all
  `--out` files exist, and records them with the executed command string. If the
  command fails, `texv.lock` is left untouched.
- If you re-record or re-run an artifact that already tracks sources without
  passing `--source`, texv refuses with a copy-pasteable command hint. Pass
  `--source` to update dependencies or `--force` to drop them.
- `check` builds the artifact provenance DAG across tracked artifacts and their
  sources, rejecting dependency cycles and propagating upstream staleness,
  drift, or taint through chained artifacts. It classifies each entry as
  `fresh`, `stale` (a source changed, is missing, or an upstream artifact is
  `stale`/`drifted`), `drifted` (the artifact on disk no longer matches
  `texv.lock`), `tainted` (recorded when the workspace or a source had
  uncommitted changes, or derived from a `tainted` upstream artifact), or
  `missing`, and reports a deterministic topological `rebuild-order` when
  chained artifacts need regeneration. `--strict` exits with status `1` if any
  artifact is not `fresh`.
- `check --json` prints the counts (`total`, `fresh`, `stale`, `drifted`,
  `tainted`, `missing`), `rebuild_order`, `rebuild_dependencies` (whether the
  artifacts to rebuild depend on one another), and one entry per artifact with
  its `path` relative to the subtree, `status`, `digest`, `git_rev`, `dirty`,
  `generated_at`, optional `command` and `note`, and `reasons`. Each reason has
  a `reason` key (`source_modified`, `source_missing`, `upstream_stale`,
  `upstream_drifted`, or `upstream_tainted`) and the repository-relative
  `path` of the source.
- `texv artifact` works both in configured projects (respecting `--project` and
  `--prefix`) and in standalone Git repositories without `texv.toml`.
- When `<prefix>/texv.lock` exists, `texv status` / `texv status --json`
  summarizes artifact states, and `texv sync --push` prints a non-blocking
  warning if any tracked artifacts are not `fresh`.

### Lockfile format

`texv.lock` has one table per artifact, keyed by its path relative to the
repository root. Digests are written as `sha256:<hex>`, and texv's own fields
live in the `meta` table:

```toml
# Managed by texv; do not edit by hand.
version = 1

[outputs."paper/figures/loss.pdf"]
digest = "sha256:5d41402abc4b2a76b9719d911017c592ae2f45ab0bf8d1bbd55f4cb4f8e9a3b7"
generated_at = "2026-12-09T14:30:00Z"

[outputs."paper/figures/loss.pdf".sources]
"scripts/plot_loss.py" = "sha256:2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae"

[outputs."paper/figures/loss.pdf".meta]
git_rev = "4b825dc642cb6eb9a060e54bf8d69288fbee4904"
dirty = false
command = "python scripts/plot_loss.py"
```

### Migrating from texv 0.4

texv 0.4 and earlier wrote `texv.lock` as a list of `[[artifact]]` tables with
paths relative to the subtree. Other `texv artifact` commands, `texv status`,
`texv sync --dry-run`, and `texv sync --push` (before publishing) refuse such
a lockfile and ask you to run `texv artifact migrate` (with the same
`--project` or `--prefix`), which rewrites it in place in the current format. Recorded hashes, timestamps,
revisions, commands, and notes are kept, so artifacts that were fresh stay
fresh. Commit the migrated `texv.lock`.

[selo]: https://crates.io/crates/selo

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
