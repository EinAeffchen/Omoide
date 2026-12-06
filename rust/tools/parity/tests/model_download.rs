//! Model auto-download (P2-2): downloads the InsightFace buffalo_s pack into
//! an empty directory and compares it file by file with the copy the Python
//! app installed in the shared model cache.
//!
//! `OMOIDE_DOWNLOAD_TEST_DIR=<empty dir> cargo test -p parity --test model_download -- --ignored`
//! (~120 MB from GitHub).

use parity::{models_dir, sha256_file};

#[test]
#[ignore = "downloads ~120 MB; run with --ignored and OMOIDE_DOWNLOAD_TEST_DIR"]
fn insightface_pack_download_matches_python() {
    let Some(target) = std::env::var_os("OMOIDE_DOWNLOAD_TEST_DIR").map(std::path::PathBuf::from)
    else {
        eprintln!("OMOIDE_DOWNLOAD_TEST_DIR not set (skipping)");
        return;
    };
    let dir = omoide_ml::faces::ensure_pack(&target, "buffalo_s").expect("download buffalo_s");
    assert!(
        target.join("models/buffalo_s.zip").is_file(),
        "zip kept next to the pack"
    );
    let reference = models_dir().join("models/buffalo_s");
    let mut names: Vec<_> = std::fs::read_dir(&reference)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    names.sort();
    let mut got: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    got.sort();
    assert_eq!(got, names);
    for name in names {
        assert_eq!(
            sha256_file(&dir.join(&name)).unwrap(),
            sha256_file(&reference.join(&name)).unwrap(),
            "{name:?}"
        );
    }
    // Installed packs are not downloaded again.
    assert_eq!(
        omoide_ml::faces::ensure_pack(&target, "buffalo_s").unwrap(),
        dir
    );
}
