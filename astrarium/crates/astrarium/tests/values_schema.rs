//! Keeps the committed Helm values schema in sync with the Rust catalog
//! model.

use std::fs;
use std::path::PathBuf;

fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

#[test]
fn values_schema_matches_the_catalog_model() {
    let root = repository_root();
    let values_path = root.join("apps/values.yaml");
    if !values_path.is_file() {
        // Astrarium can be vendored into a repository without the `apps`
        // chart; there is no committed schema to check in that layout.
        return;
    }

    let schema = astrarium_suite::values_catalog_schema();
    let mut rendered = serde_json::to_string_pretty(&schema).expect("serialize values schema");
    rendered.push('\n');
    let schema_path = root.join("apps/values.schema.json");

    if std::env::var("UPDATE_SCHEMA").as_deref() == Ok("1") {
        fs::write(&schema_path, rendered).expect("write apps/values.schema.json");
        return;
    }

    let committed = fs::read_to_string(&schema_path)
        .expect("read apps/values.schema.json; run with UPDATE_SCHEMA=1");
    assert_eq!(
        committed, rendered,
        "apps/values.schema.json is stale; regenerate it with UPDATE_SCHEMA=1 cargo test -p astrarium --test values_schema"
    );
}
