//! Sanity checks of the fixture manifest itself.

use parity::{MediaKind, fixtures_dir, load_manifest, sha256_file};

#[test]
fn manifest_parses_and_synthetic_media_is_unchanged() {
    let Some(root) = fixtures_dir() else { return };
    let items = load_manifest(&root).expect("manifest.json parses");
    assert!(!items.is_empty(), "manifest has items");
    assert!(
        items.iter().any(|m| m.kind == MediaKind::Video),
        "manifest has videos"
    );

    let mut ids = std::collections::HashSet::new();
    for item in &items {
        assert!(ids.insert(&item.id), "duplicate id {}", item.id);
        // Synthetic media is generated next to the manifest and must match it.
        // Real originals may move; their checks belong to the individual tests.
        if item.id.starts_with("syn_") {
            let actual =
                sha256_file(&item.path).unwrap_or_else(|e| panic!("{}: {e}", item.path.display()));
            assert_eq!(
                actual, item.sha256,
                "{} changed since the manifest was written",
                item.id
            );
        }
    }
}
