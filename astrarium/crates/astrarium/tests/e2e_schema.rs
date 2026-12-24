//! Keeps the committed chart-local e2e metadata schema in sync with the Rust
//! catalog model.

use std::fs;
use std::path::PathBuf;

fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

#[test]
fn e2e_schema_matches_the_catalog_model() {
    let root = repository_root();
    if !root.join("apps/values.yaml").is_file() {
        // Astrarium can be vendored into a repository without the `apps`
        // chart; there is no committed schema to check in that layout.
        return;
    }

    let schema = astrarium_suite::e2e_file_schema();
    let mut rendered = serde_json::to_string_pretty(&schema).expect("serialize e2e schema");
    rendered.push('\n');
    let schema_path = root.join("e2e/schema.json");

    if std::env::var("UPDATE_SCHEMA").as_deref() == Ok("1") {
        fs::write(&schema_path, rendered).expect("write e2e/schema.json");
        return;
    }

    let committed =
        fs::read_to_string(&schema_path).expect("read e2e/schema.json; run with UPDATE_SCHEMA=1");
    assert_eq!(
        committed, rendered,
        "e2e/schema.json is stale; regenerate it with UPDATE_SCHEMA=1 cargo test -p astrarium --test e2e_schema"
    );
}
