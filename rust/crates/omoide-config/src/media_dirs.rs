//! Media directory checks (`GeneralSettings.resolved_media_dirs`,
//! `ensure_media_path_writable`, `ReadOnlyMediaError`, `MediaPathNotMountedError`).

use crate::pypath::{is_within, resolve_path_safe};
use crate::schema::GeneralSettings;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MediaPathError {
    #[error("Media directory '{}' is read-only.", base.display())]
    ReadOnly { target: PathBuf, base: PathBuf },
    #[error(
        "Media path '{}' is not inside any currently configured media directory.",
        target.display()
    )]
    NotMounted { target: PathBuf },
}

impl GeneralSettings {
    /// Unique resolved media directories with their read-only flag (first wins).
    pub fn resolved_media_dirs(&self) -> Vec<(PathBuf, bool)> {
        let mut out: Vec<(PathBuf, bool)> = Vec::new();
        for entry in &self.media_dirs {
            let base = resolve_path_safe(&entry.path);
            if out.iter().any(|(seen, _)| *seen == base) {
                continue;
            }
            out.push((base, entry.read_only));
        }
        out
    }

    /// Errors unless `target` lies in a configured, writable media directory.
    /// The first directory containing it decides.
    pub fn ensure_media_path_writable(&self, target: &Path) -> Result<(), MediaPathError> {
        let normalized = resolve_path_safe(target);
        for (base, read_only) in self.resolved_media_dirs() {
            if is_within(&normalized, &base) {
                return if read_only {
                    Err(MediaPathError::ReadOnly {
                        target: normalized,
                        base,
                    })
                } else {
                    Ok(())
                };
            }
        }
        Err(MediaPathError::NotMounted { target: normalized })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::MediaDirectory;

    #[test]
    fn writable_checks() {
        let dir = tempfile::tempdir().unwrap();
        let rw = dir.path().join("rw");
        let ro = dir.path().join("ro");
        std::fs::create_dir_all(&rw).unwrap();
        std::fs::create_dir_all(&ro).unwrap();
        let g = GeneralSettings {
            media_dirs: vec![
                MediaDirectory {
                    path: rw.clone(),
                    read_only: false,
                },
                MediaDirectory {
                    path: ro.clone(),
                    read_only: true,
                },
                MediaDirectory {
                    path: rw.clone(),
                    read_only: true,
                },
            ],
            ..Default::default()
        };
        assert_eq!(g.resolved_media_dirs().len(), 2, "duplicates collapse");
        assert!(g.ensure_media_path_writable(&rw.join("a.jpg")).is_ok());
        assert!(matches!(
            g.ensure_media_path_writable(&ro.join("sub").join("b.jpg")),
            Err(MediaPathError::ReadOnly { .. })
        ));
        assert!(matches!(
            g.ensure_media_path_writable(&dir.path().join("elsewhere.jpg")),
            Err(MediaPathError::NotMounted { .. })
        ));
        let err = g
            .ensure_media_path_writable(&ro.join("x"))
            .unwrap_err()
            .to_string();
        assert!(err.starts_with("Media directory '") && err.ends_with("' is read-only."));
    }
}
