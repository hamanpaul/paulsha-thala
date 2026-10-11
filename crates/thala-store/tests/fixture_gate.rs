use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn fixture_only_entrypoints_not_called_outside_fixture_writer() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fixture_only = [
        "insert_snapshot_without_sequence_advance",
        "advance_sequence_to",
        "insert_evidence_pending",
        "insert_evidence_fixture_accepted",
        "accept_evidence_g1_at_seq",
    ];
    let mut files = Vec::new();
    collect_rust_files(&root, &mut files);
    for path in files {
        let relative = path.strip_prefix(&root).unwrap();
        let source = fs::read_to_string(&path).unwrap();
        for entrypoint in fixture_only {
            if !source.contains(&format!("{entrypoint}(")) {
                continue;
            }
            let allowed = relative.ends_with(Path::new("crates/thala-store/src/write.rs"))
                || relative.ends_with(Path::new("crates/thala-testkit/src/fixture_writer.rs"));
            assert!(
                allowed,
                "{entrypoint} is called from {}",
                relative.display()
            );
        }
    }
}

fn collect_rust_files(directory: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            let is_crate_root_tests = path.file_name().is_some_and(|name| name == "tests")
                && path
                    .parent()
                    .and_then(Path::parent)
                    .and_then(Path::file_name)
                    .is_some_and(|name| name == "crates");
            if is_crate_root_tests {
                continue;
            }
            collect_rust_files(&path, files);
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
}
