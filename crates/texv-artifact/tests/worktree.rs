use std::{fs, path::PathBuf, process::Command};

use tempfile::TempDir;
use texv_artifact::{ArtifactStatus, ArtifactStore, ExistingSources, RecordOptions};

#[test]
fn records_root_artifacts_in_a_custom_lockfile() {
    let worktree = TempDir::new().unwrap();
    let root = worktree.path();
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init"]);
    fs::write(root.join("input.csv"), "original").unwrap();
    git(&["add", "input.csv"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "-c",
        "commit.gpgsign=false",
        "commit",
        "-m",
        "Add source",
    ]);

    let store = ArtifactStore::new(root, "", "provenance.lock");
    let outputs = [PathBuf::from("output.csv")];
    let sources = [PathBuf::from("input.csv")];
    fs::write(root.join(&outputs[0]), "generated").unwrap();
    assert_eq!(
        store
            .record(
                root,
                &outputs,
                RecordOptions {
                    sources: &sources,
                    ..RecordOptions::default()
                },
                None,
            )
            .unwrap(),
        ["output.csv"]
    );

    let report = store.check().unwrap().unwrap();
    assert_eq!(report.lockfile, "provenance.lock");
    assert_eq!(report.entries[0].status, ArtifactStatus::Fresh);

    let error = store
        .record(root, &outputs, RecordOptions::default(), None)
        .unwrap_err();
    let existing = error.downcast::<ExistingSources>().unwrap();
    assert_eq!(existing.path, "output.csv");
    assert_eq!(existing.sources, ["input.csv"]);

    fs::write(root.join(&sources[0]), "modified").unwrap();
    assert_eq!(store.check().unwrap().unwrap().stale, 1);
    fs::remove_file(root.join(&outputs[0])).unwrap();
    assert_eq!(
        store.remove(root, &[], true).unwrap().unwrap(),
        ["output.csv"]
    );
    assert_eq!(store.load().unwrap().unwrap().artifact.len(), 0);
}
