use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use selo::{Reason, RelPath, Status};
use tempfile::TempDir;

use super::{Artifacts, ExistingSources, Migration, RecordOptions};

struct Repo {
    dir: TempDir,
}

impl Repo {
    fn new() -> Self {
        let repo = Self {
            dir: TempDir::new().unwrap(),
        };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .current_dir(self.root())
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }

    fn write(&self, path: &str, contents: &str) {
        let full = self.root().join(path);
        fs::create_dir_all(full.parent().unwrap()).unwrap();
        fs::write(full, contents).unwrap();
    }

    fn commit(&self, path: &str, contents: &str) {
        self.write(path, contents);
        self.git(&["add", path]);
        self.git(&["commit", "-q", "-m", path]);
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.root().join(path)).unwrap()
    }

    fn artifacts(&self) -> Artifacts {
        Artifacts::new(self.root(), "paper").unwrap()
    }

    fn record_with(&self, output: &str, options: RecordOptions<'_>) -> anyhow::Result<()> {
        self.artifacts()
            .record(self.root(), &[PathBuf::from(output)], options, None)
            .map(|_| ())
    }

    fn record(&self, output: &str, sources: &[&str]) -> anyhow::Result<()> {
        let sources: Vec<PathBuf> = sources.iter().map(PathBuf::from).collect();
        self.record_with(
            output,
            RecordOptions {
                sources: &sources,
                ..RecordOptions::default()
            },
        )
    }
}

fn status_of(artifacts: &Artifacts, path: &str) -> (Status, Vec<Reason>) {
    let report = artifacts.check().unwrap().unwrap();
    let entry = report
        .entries
        .into_iter()
        .find(|entry| entry.path == path)
        .unwrap();
    (entry.status, entry.reasons)
}

fn rel(path: &str) -> RelPath {
    RelPath::new(path).unwrap()
}

fn force() -> RecordOptions<'static> {
    RecordOptions {
        drop_existing_sources: true,
        ..RecordOptions::default()
    }
}

#[test]
fn records_checks_guards_sources_and_prunes() {
    let repo = Repo::new();
    repo.commit("scripts/input.csv", "original");
    repo.write("paper/output.csv", "generated");
    let artifacts = repo.artifacts();

    let recorded = artifacts
        .record(
            &repo.root().join("paper"),
            &[PathBuf::from("output.csv")],
            RecordOptions {
                sources: &[PathBuf::from("../scripts/input.csv")],
                note: Some("table"),
                drop_existing_sources: false,
            },
            Some("make table"),
        )
        .unwrap();
    assert_eq!(recorded[0].repo().as_str(), "paper/output.csv");
    assert_eq!(recorded[0].local(), "output.csv");

    let report = artifacts.check().unwrap().unwrap();
    assert_eq!(report.lockfile, "paper/texv.lock");
    assert_eq!(report.entries[0].path, "output.csv");
    assert_eq!(report.entries[0].status, Status::Fresh);
    assert_eq!(report.entries[0].command.as_deref(), Some("make table"));
    assert_eq!(report.entries[0].note.as_deref(), Some("table"));
    assert_eq!(report.entries[0].git_rev, repo.git(&["rev-parse", "HEAD"]));
    assert!(!report.entries[0].dirty);

    let error = repo.record("paper/output.csv", &[]).unwrap_err();
    let existing = error.downcast::<ExistingSources>().unwrap();
    assert_eq!(existing.path, "output.csv");
    assert_eq!(existing.sources, ["scripts/input.csv"]);

    repo.write("scripts/input.csv", "modified");
    assert_eq!(artifacts.check().unwrap().unwrap().counts.stale, 1);
    fs::remove_file(repo.root().join("paper/output.csv")).unwrap();
    let removed = artifacts.remove(repo.root(), &[], true).unwrap().unwrap();
    assert_eq!(removed[0].local(), "output.csv");
    assert_eq!(artifacts.check().unwrap().unwrap().counts.total, 0);
}

#[test]
fn force_drops_sources_and_remove_resolves_subtree_paths() {
    let repo = Repo::new();
    repo.commit("scripts/plot.py", "print(1)");
    repo.commit("paper/fig.pdf", "pdf");
    repo.record("paper/fig.pdf", &["scripts/plot.py"]).unwrap();

    repo.record_with("paper/fig.pdf", force()).unwrap();
    assert!(!repo.read("paper/texv.lock").contains("scripts/plot.py"));

    let artifacts = repo.artifacts();
    assert!(artifacts.remove(repo.root(), &[], false).is_err());
    let error = artifacts
        .remove(repo.root(), &[PathBuf::from("paper/other.pdf")], false)
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "artifact 'other.pdf' is not recorded in paper/texv.lock"
    );
    let removed = artifacts
        .remove(repo.root(), &[PathBuf::from("fig.pdf")], false)
        .unwrap()
        .unwrap();
    assert_eq!(removed[0].repo().as_str(), "paper/fig.pdf");
}

#[test]
fn remove_and_prune_without_a_lockfile() {
    let repo = Repo::new();
    let artifacts = repo.artifacts();
    assert!(artifacts.remove(repo.root(), &[], true).unwrap().is_none());
    let error = artifacts
        .remove(repo.root(), &[PathBuf::from("fig.pdf")], false)
        .unwrap_err();
    assert_eq!(error.to_string(), "no lockfile found at paper/texv.lock");
}

#[test]
fn refuses_paths_outside_the_subtree_and_inside_git() {
    let repo = Repo::new();
    repo.commit("notes.txt", "x");
    repo.commit("paper/fig.pdf", "pdf");

    let error = repo.record("notes.txt", &[]).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("must live under subtree 'paper'")
    );
    let error = repo.record("paper/fig.pdf", &[".git/HEAD"]).unwrap_err();
    assert!(error.to_string().contains("cannot point inside .git"));
    repo.write("paper/texv.lock", "version = 1\n");
    let error = repo.record("paper/texv.lock", &[]).unwrap_err();
    assert!(error.to_string().contains("cannot track 'paper/texv.lock'"));
    let error = repo
        .record("paper/fig.pdf", &["paper/texv.lock"])
        .unwrap_err();
    assert!(error.to_string().contains("cannot track 'paper/texv.lock'"));
}

#[test]
fn check_classifies_fresh_stale_drifted_tainted_and_missing() {
    let repo = Repo::new();
    repo.commit("scripts/plot.py", "print(1)");
    repo.commit("paper/figures/fig.pdf", "fig-v1");
    repo.commit("README.md", "v1");
    let artifacts = repo.artifacts();

    repo.record("paper/figures/fig.pdf", &["scripts/plot.py"])
        .unwrap();
    assert_eq!(status_of(&artifacts, "figures/fig.pdf").0, Status::Fresh);

    // An uncommitted change elsewhere marks the recording dirty.
    repo.write("README.md", "v2");
    repo.record("paper/figures/fig.pdf", &["scripts/plot.py"])
        .unwrap();
    let report = artifacts.check().unwrap().unwrap();
    assert!(report.entries[0].dirty);
    assert_eq!(report.entries[0].status, Status::Tainted);
    assert_eq!(report.counts.tainted, 1);
    repo.git(&["checkout", "--", "README.md"]);
    repo.record("paper/figures/fig.pdf", &["scripts/plot.py"])
        .unwrap();
    assert_eq!(status_of(&artifacts, "figures/fig.pdf").0, Status::Fresh);

    repo.write("scripts/plot.py", "print(2)");
    assert_eq!(
        status_of(&artifacts, "figures/fig.pdf"),
        (
            Status::Stale,
            vec![Reason::SourceModified {
                path: rel("scripts/plot.py")
            }]
        )
    );

    repo.write("paper/figures/fig.pdf", "fig-v2");
    let (status, reasons) = status_of(&artifacts, "figures/fig.pdf");
    assert_eq!(status, Status::Drifted);
    assert_eq!(reasons.len(), 1);

    fs::remove_file(repo.root().join("scripts/plot.py")).unwrap();
    assert_eq!(
        status_of(&artifacts, "figures/fig.pdf").1,
        [Reason::SourceMissing {
            path: rel("scripts/plot.py")
        }]
    );

    fs::remove_file(repo.root().join("paper/figures/fig.pdf")).unwrap();
    assert_eq!(status_of(&artifacts, "figures/fig.pdf").0, Status::Missing);
}

#[test]
fn untracked_sources_are_dirty_unless_ignored() {
    let repo = Repo::new();
    repo.commit(".gitignore", "data/*.csv\n");
    repo.write("data/run.csv", "1,2");
    repo.write("scripts/new.py", "print(1)");
    repo.write("paper/out.txt", "out");

    repo.record("paper/out.txt", &["data/run.csv"]).unwrap();
    assert_eq!(status_of(&repo.artifacts(), "out.txt").0, Status::Fresh);
    repo.record("paper/out.txt", &["scripts/new.py"]).unwrap();
    assert_eq!(status_of(&repo.artifacts(), "out.txt").0, Status::Tainted);
}

#[test]
fn check_propagates_staleness_and_orders_rebuild_topologically() {
    let repo = Repo::new();
    repo.commit("scripts/sim.py", "sim-v1");
    repo.commit("paper/z_summary.csv", "summary-v1");
    repo.commit("paper/a_plot.pdf", "plot-v1");
    repo.record("paper/z_summary.csv", &["scripts/sim.py"])
        .unwrap();
    repo.record("paper/a_plot.pdf", &["paper/z_summary.csv"])
        .unwrap();
    let artifacts = repo.artifacts();

    let fresh = artifacts.check().unwrap().unwrap();
    assert_eq!(fresh.counts.fresh, 2);
    assert_eq!(fresh.rebuild_order, Vec::<String>::new());

    repo.write("scripts/sim.py", "sim-v2");
    let report = artifacts.check().unwrap().unwrap();
    assert_eq!(report.counts.stale, 2);
    assert_eq!(report.rebuild_order, ["z_summary.csv", "a_plot.pdf"]);
    assert!(report.rebuild_dependencies);
    let issues: Vec<_> = report
        .summary()
        .issues
        .into_iter()
        .map(|issue| issue.path)
        .collect();
    assert_eq!(issues, ["z_summary.csv", "a_plot.pdf"]);
    assert_eq!(
        status_of(&artifacts, "a_plot.pdf").1,
        [Reason::UpstreamStale {
            path: rel("paper/z_summary.csv")
        }]
    );
}

#[test]
fn check_propagates_taint_and_drift_in_a_diamond() {
    let repo = Repo::new();
    repo.commit("data/raw.csv", "raw");
    repo.commit("paper/left.csv", "left-v1");
    repo.commit("paper/right.csv", "right-v1");
    repo.commit("paper/combined.pdf", "combined-v1");
    repo.commit("README.md", "v1");

    repo.write("README.md", "v2");
    repo.record("paper/left.csv", &["data/raw.csv"]).unwrap();
    repo.git(&["checkout", "--", "README.md"]);
    repo.record("paper/right.csv", &["data/raw.csv"]).unwrap();
    let combined_sources = ["paper/left.csv", "paper/right.csv"];
    repo.record("paper/combined.pdf", &combined_sources)
        .unwrap();
    let artifacts = repo.artifacts();

    let report = artifacts.check().unwrap().unwrap();
    assert_eq!(report.counts.fresh, 1);
    assert_eq!(report.counts.tainted, 2);
    assert_eq!(report.rebuild_order, ["left.csv", "combined.pdf"]);
    assert_eq!(
        status_of(&artifacts, "combined.pdf"),
        (
            Status::Tainted,
            vec![Reason::UpstreamTainted {
                path: rel("paper/left.csv")
            }]
        )
    );

    // A drifted upstream makes downstream stale even when it was recorded
    // against the drifted bytes.
    repo.write("paper/left.csv", "left-drifted");
    repo.record("paper/combined.pdf", &combined_sources)
        .unwrap();
    let report = artifacts.check().unwrap().unwrap();
    assert_eq!(report.rebuild_order, ["left.csv", "combined.pdf"]);
    assert_eq!(
        status_of(&artifacts, "combined.pdf"),
        (
            Status::Stale,
            vec![Reason::UpstreamDrifted {
                path: rel("paper/left.csv")
            }]
        )
    );
}

#[test]
fn refuses_cycles_before_recording_or_running() {
    let repo = Repo::new();
    repo.commit("paper/a.csv", "a");
    repo.commit("paper/b.csv", "b");
    repo.commit("paper/c.csv", "c");
    repo.record("paper/a.csv", &["paper/b.csv"]).unwrap();
    repo.record("paper/b.csv", &["paper/c.csv"]).unwrap();
    let before = repo.read("paper/texv.lock");

    let error = repo.record("paper/a.csv", &["paper/a.csv"]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "artifact 'paper/a.csv' cannot list itself as a source"
    );
    let error = repo.record("paper/c.csv", &["paper/a.csv"]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "provenance dependency cycle detected: paper/c.csv -> paper/b.csv -> paper/a.csv -> paper/c.csv"
    );

    let marker = repo.root().join("marker");
    let error = repo
        .artifacts()
        .run(
            repo.root(),
            &[PathBuf::from("paper/c.csv")],
            RecordOptions {
                sources: &[PathBuf::from("paper/a.csv")],
                ..RecordOptions::default()
            },
            &["touch".to_owned(), marker.to_str().unwrap().to_owned()],
        )
        .unwrap_err();
    assert!(error.to_string().contains("cycle detected"), "{error}");
    assert!(!marker.exists());
    assert_eq!(repo.read("paper/texv.lock"), before);

    // Replacing an entry's sources removes the edge that would close the cycle.
    repo.record_with("paper/b.csv", force()).unwrap();
    repo.record("paper/c.csv", &["paper/a.csv"]).unwrap();
}

#[test]
fn run_records_the_command_after_it_succeeds() {
    let repo = Repo::new();
    repo.commit("scripts/gen.sh", "echo ok");
    let artifacts = repo.artifacts();
    let run = |script: &str| {
        artifacts.run(
            repo.root(),
            &[PathBuf::from("paper/out.txt")],
            RecordOptions {
                sources: &[PathBuf::from("scripts/gen.sh")],
                ..RecordOptions::default()
            },
            &["sh".to_owned(), "-c".to_owned(), script.to_owned()],
        )
    };

    assert!(run("exit 2").is_err());
    assert!(!repo.root().join("paper/texv.lock").exists());
    run("mkdir -p paper && printf x > paper/out.txt").unwrap();
    let report = artifacts.check().unwrap().unwrap();
    assert_eq!(report.entries[0].status, Status::Fresh);
    assert_eq!(
        report.entries[0].command.as_deref(),
        Some("sh -c 'mkdir -p paper && printf x > paper/out.txt'")
    );
}

#[test]
fn rejects_outputs_outside_the_subtree_in_the_lockfile() {
    let repo = Repo::new();
    repo.write(
        "paper/texv.lock",
        "\
version = 1

[outputs.\"other/a.pdf\"]
digest = \"sha256:0000000000000000000000000000000000000000000000000000000000000000\"
generated_at = \"2026-12-09T14:30:00Z\"

[outputs.\"other/a.pdf\".meta]
git_rev = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"
dirty = false
",
    );
    let before = repo.read("paper/texv.lock");
    let artifacts = repo.artifacts();
    let error = artifacts.check().unwrap_err();
    assert!(
        error.to_string().contains("outside subtree 'paper'"),
        "{error}"
    );

    // Recording, with or without a command, and migrating refuse it too.
    repo.commit("paper/b.pdf", "pdf");
    let error = repo.record("paper/b.pdf", &[]).unwrap_err();
    assert!(
        error.to_string().contains("outside subtree 'paper'"),
        "{error}"
    );
    let marker = repo.root().join("marker");
    let error = artifacts
        .run(
            repo.root(),
            &[PathBuf::from("paper/b.pdf")],
            RecordOptions::default(),
            &["touch".to_owned(), marker.to_str().unwrap().to_owned()],
        )
        .unwrap_err();
    assert!(
        error.to_string().contains("outside subtree 'paper'"),
        "{error}"
    );
    assert!(!marker.exists());
    let error = artifacts.migrate().unwrap_err();
    assert!(
        error.to_string().contains("outside subtree 'paper'"),
        "{error}"
    );
    assert_eq!(repo.read("paper/texv.lock"), before);
}

#[test]
fn run_refuses_to_drop_sources_or_list_itself_before_running() {
    let repo = Repo::new();
    repo.commit("scripts/plot.py", "print(1)");
    let marker = repo.root().join("marker");
    let run = |sources: &[PathBuf]| {
        repo.artifacts().run(
            repo.root(),
            &[PathBuf::from("paper/fig.pdf")],
            RecordOptions {
                sources,
                ..RecordOptions::default()
            },
            &["touch".to_owned(), marker.to_str().unwrap().to_owned()],
        )
    };

    // Without a lockfile, an output that is its own source is refused.
    repo.commit("paper/fig.pdf", "pdf");
    let error = run(&[PathBuf::from("paper/fig.pdf")]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "artifact 'paper/fig.pdf' cannot list itself as a source"
    );
    assert!(!marker.exists());
    assert!(!repo.root().join("paper/texv.lock").exists());

    repo.record("paper/fig.pdf", &["scripts/plot.py"]).unwrap();
    let before = repo.read("paper/texv.lock");
    let error = run(&[]).unwrap_err();
    let existing = error.downcast::<ExistingSources>().unwrap();
    assert_eq!(existing.path, "fig.pdf");
    assert_eq!(existing.sources, ["scripts/plot.py"]);
    assert!(!marker.exists());
    assert_eq!(repo.read("paper/texv.lock"), before);
}

const OID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn sha256_hex(contents: &str) -> String {
    let digest = selo::Algorithm::Sha256.digest(contents).to_string();
    digest.trim_start_matches("sha256:").to_owned()
}

/// Two entries in the legacy format: a dirty one without sources, and one
/// whose sources include the first.
fn legacy_lockfile() -> String {
    format!(
        "\
# Managed by texv; do not edit by hand.
version = 1

[[artifact]]
path = \"figures/b.pdf\"
sha256 = \"{fig}\"
git_rev = \"{OID}\"
dirty = true
generated_at = \"2026-12-09T14:31:00Z\"
note = \"draft\"

[[artifact]]
path = \"figures/a.pdf\"
sha256 = \"{fig}\"
git_rev = \"{OID}\"
dirty = false
generated_at = \"2026-12-09T14:30:00Z\"
command = \"python plot.py\"

[[artifact.sources]]
path = \"scripts/plot.py\"
sha256 = \"{script}\"

[[artifact.sources]]
path = \"paper/figures/b.pdf\"
sha256 = \"{fig}\"
",
        fig = sha256_hex("fig"),
        script = sha256_hex("print(1)"),
    )
}

#[test]
fn legacy_lockfiles_are_refused_and_never_rewritten() {
    let repo = Repo::new();
    repo.commit("scripts/plot.py", "print(1)");
    repo.commit("paper/figures/a.pdf", "fig");
    repo.write("paper/texv.lock", &legacy_lockfile());
    let artifacts = repo.artifacts();

    let message = "paper/texv.lock uses the lockfile format of texv 0.4 and earlier; run `texv artifact migrate` to convert it";
    assert_eq!(artifacts.check().unwrap_err().to_string(), message);
    assert_eq!(
        repo.record("paper/figures/a.pdf", &["scripts/plot.py"])
            .unwrap_err()
            .to_string(),
        message
    );
    assert_eq!(
        artifacts
            .remove(repo.root(), &[], true)
            .unwrap_err()
            .to_string(),
        message
    );
    assert_eq!(repo.read("paper/texv.lock"), legacy_lockfile());
}

#[test]
fn other_format_problems_are_not_mistaken_for_the_legacy_format() {
    let repo = Repo::new();
    let artifacts = repo.artifacts();
    for contents in [
        "version = 1\n\n[other]\nkey = 1\n",
        "version = 2\n\n[[artifact]]\npath = \"a.pdf\"\n",
        "[[artifact]]\npath = \"a.pdf\"\n",
    ] {
        repo.write("paper/texv.lock", contents);
        for error in [
            artifacts.check().unwrap_err(),
            artifacts.migrate().unwrap_err(),
        ] {
            let message = format!("{error:#}");
            assert!(
                message.contains("is not a selo lockfile of format version 1"),
                "{message}"
            );
            assert!(!message.contains("texv artifact migrate"), "{message}");
        }
        assert_eq!(repo.read("paper/texv.lock"), contents);
    }
}

#[test]
fn migrate_converts_a_legacy_lockfile_in_place() {
    let repo = Repo::new();
    repo.commit("scripts/plot.py", "print(1)");
    repo.commit("paper/figures/a.pdf", "fig");
    repo.commit("paper/figures/b.pdf", "fig");
    repo.write("paper/texv.lock", &legacy_lockfile());
    let artifacts = repo.artifacts();

    assert_eq!(
        artifacts.migrate().unwrap(),
        Migration::Migrated { artifacts: 2 }
    );
    let fig = sha256_hex("fig");
    let script = sha256_hex("print(1)");
    assert_eq!(
        repo.read("paper/texv.lock"),
        format!(
            "\
# Managed by texv; do not edit by hand.
version = 1

[outputs.\"paper/figures/a.pdf\"]
digest = \"sha256:{fig}\"
generated_at = \"2026-12-09T14:30:00Z\"

[outputs.\"paper/figures/a.pdf\".sources]
\"paper/figures/b.pdf\" = \"sha256:{fig}\"
\"scripts/plot.py\" = \"sha256:{script}\"

[outputs.\"paper/figures/a.pdf\".meta]
git_rev = \"{OID}\"
dirty = false
command = \"python plot.py\"

[outputs.\"paper/figures/b.pdf\"]
digest = \"sha256:{fig}\"
generated_at = \"2026-12-09T14:31:00Z\"

[outputs.\"paper/figures/b.pdf\".meta]
git_rev = \"{OID}\"
dirty = true
note = \"draft\"
"
        )
    );
    assert_eq!(fs::read_dir(repo.root().join("paper")).unwrap().count(), 2);

    let report = artifacts.check().unwrap().unwrap();
    assert_eq!(report.counts.tainted, 2);
    assert_eq!(
        status_of(&artifacts, "figures/a.pdf"),
        (
            Status::Tainted,
            vec![Reason::UpstreamTainted {
                path: rel("paper/figures/b.pdf")
            }]
        )
    );
    let b = report
        .entries
        .iter()
        .find(|entry| entry.path == "figures/b.pdf")
        .unwrap();
    assert!(b.dirty);
    assert_eq!(b.note.as_deref(), Some("draft"));
    assert_eq!(b.generated_at, "2026-12-09T14:31:00Z");

    assert_eq!(artifacts.migrate().unwrap(), Migration::AlreadyCurrent);
    // A migrated lockfile accepts new recordings.
    repo.record("paper/figures/b.pdf", &[]).unwrap();
}

#[test]
fn migrate_leaves_invalid_legacy_lockfiles_untouched() {
    let repo = Repo::new();
    let artifacts = repo.artifacts();
    assert_eq!(artifacts.migrate().unwrap(), Migration::NoLockfile);

    let bad = legacy_lockfile().replacen(&sha256_hex("fig"), "bad", 1);
    repo.write("paper/texv.lock", &bad);
    let error = artifacts.migrate().unwrap_err();
    assert!(
        format!("{error:#}").contains("invalid sha256 'bad'"),
        "{error:#}"
    );
    assert_eq!(repo.read("paper/texv.lock"), bad);

    let cyclic = legacy_lockfile().replace(
        "note = \"draft\"\n",
        &format!(
            "note = \"draft\"\n\n[[artifact.sources]]\npath = \"paper/figures/a.pdf\"\nsha256 = \"{}\"\n",
            sha256_hex("fig")
        ),
    );
    repo.write("paper/texv.lock", &cyclic);
    let error = artifacts.migrate().unwrap_err();
    assert!(format!("{error:#}").contains("cycle"), "{error:#}");
    assert_eq!(repo.read("paper/texv.lock"), cyclic);
    assert_eq!(fs::read_dir(repo.root().join("paper")).unwrap().count(), 1);
}
