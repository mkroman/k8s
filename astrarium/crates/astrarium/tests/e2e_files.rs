//! Validates every committed chart-local e2e metadata file against the
//! strict Rust model, including dormant source directories.

use std::fs;
use std::path::{Path, PathBuf};

use astrarium_suite::E2eFile;

fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn collect_e2e_files(directory: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).expect("read directory") {
        let entry = entry.expect("directory entry");
        let name = entry.file_name();
        let path = entry.path();
        if path.is_dir() {
            if matches!(name.to_str(), Some(".git" | "target" | "astrarium")) {
                continue;
            }
            collect_e2e_files(&path, files);
        } else if path.ends_with("tests/e2e.yaml") {
            files.push(path);
        }
    }
}

fn insert_unknown_app_field(source: &str, app: &str) -> String {
    let marker = format!("  {app}:\n");
    let injected = format!("  {app}:\n    unexpected_field: true\n");
    let mutated = source.replacen(&marker, &injected, 1);
    assert_ne!(source, mutated, "fixture must contain {app}");
    mutated
}

#[test]
fn all_chart_local_e2e_files_parse_strictly() {
    let root = repository_root();
    if !root.join("apps/values.yaml").is_file() {
        // Astrarium can be vendored without the surrounding app-of-apps files.
        return;
    }

    let mut files = Vec::new();
    collect_e2e_files(&root, &mut files);
    files.sort();
    let dormant = root.join("zigbee2mqtt/tests/e2e.yaml");
    assert!(files.contains(&dormant), "dormant z2m metadata missing");
    assert!(
        files.len() >= 17,
        "expected all active and dormant e2e files, found {}",
        files.len()
    );

    for path in &files {
        let source = fs::read_to_string(path).expect("read e2e file");
        let file: E2eFile = yaml_serde::from_str(&source)
            .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        assert!(
            !file.applications.is_empty(),
            "{} declares no applications",
            path.display()
        );
        if path.ends_with("vector/tests/e2e.yaml") {
            assert!(file.applications.contains_key("vector-agent"));
            assert!(file.applications.contains_key("vector-aggregator"));
        }
        if path == &dormant {
            assert!(file.applications.contains_key("zigbee2mqtt"));
        }
    }

    let active_path = root.join("stalwart/tests/e2e.yaml");
    let active = fs::read_to_string(&active_path).expect("read stalwart e2e file");
    let mutated_active = insert_unknown_app_field(&active, "stalwart");
    assert!(
        yaml_serde::from_str::<E2eFile>(&mutated_active).is_err(),
        "unknown active app field must fail"
    );

    let dormant_source = fs::read_to_string(&dormant).expect("read dormant e2e file");
    let mutated_dormant = insert_unknown_app_field(&dormant_source, "zigbee2mqtt");
    assert!(
        yaml_serde::from_str::<E2eFile>(&mutated_dormant).is_err(),
        "unknown dormant app field must fail"
    );
}
