//! Shared helpers for the parity tests (PLAN.md §10).
//!
//! Fixtures are generated locally by `scripts/rust_port/dump_parity_fixtures.py`
//! into `docs/rust-port/fixtures/` (gitignored). Tests that need them call
//! [`fixtures_dir`] and skip with a message when the fixtures are missing, so
//! `cargo test` stays green on machines (and CI runners) without them.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// `docs/rust-port/fixtures`, or `OMOIDE_PARITY_FIXTURES` if set.
pub fn fixtures_root() -> PathBuf {
    if let Some(dir) = std::env::var_os("OMOIDE_PARITY_FIXTURES") {
        return PathBuf::from(dir);
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../docs/rust-port/fixtures")
}

/// The fixtures dir if `manifest.json` exists there, else `None` (and a note on stderr).
pub fn fixtures_dir() -> Option<PathBuf> {
    let root = fixtures_root();
    if root.join("manifest.json").is_file() {
        Some(root)
    } else {
        eprintln!(
            "parity fixtures not found in {}; run scripts/rust_port/dump_parity_fixtures.py (skipping)",
            root.display()
        );
        None
    }
}

/// One media item of `manifest.json`.
#[derive(Debug, Clone, Deserialize)]
pub struct MediaItem {
    pub id: String,
    pub kind: MediaKind,
    pub path: PathBuf,
    pub source: String,
    pub sha256: String,
    #[serde(default)]
    pub media_id: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MediaKind {
    Image,
    Video,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    items: Vec<MediaItem>,
}

/// Parses `manifest.json` in `root`.
pub fn load_manifest(root: &Path) -> Result<Vec<MediaItem>, Box<dyn std::error::Error>> {
    let text = std::fs::read_to_string(root.join("manifest.json"))?;
    Ok(serde_json::from_str::<Manifest>(&text)?.items)
}

/// Lowercase hex SHA-256 of a file.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;

    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

/// The shared model cache: `OMOIDE_TEST_MODELS_DIR`, else the default
/// profile's `<APPDATA>/omoide/models` (where the fixture dumper ran).
pub fn models_dir() -> PathBuf {
    std::env::var_os("OMOIDE_TEST_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            let base = std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .expect("APPDATA (set OMOIDE_TEST_MODELS_DIR elsewhere)");
            base.join("omoide").join("models")
        })
}

/// Cosine similarity, accumulated in f64.
pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    let dot: f64 = a
        .iter()
        .zip(b)
        .map(|(x, y)| f64::from(*x) * f64::from(*y))
        .sum();
    let norm = |v: &[f32]| v.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
    dot / (norm(a) * norm(b))
}
