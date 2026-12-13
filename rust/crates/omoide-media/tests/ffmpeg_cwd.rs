//! F78: an `ffmpeg`/`ffprobe` in the working directory is never picked up.
//! The working directory is process-wide, so this file holds a single test
//! and runs in its own test binary.

use omoide_media::ffmpeg::{ffprobe_binary, find_existing_ffmpeg, which};

#[test]
fn working_directory_executables_are_ignored() {
    let temp = tempfile::tempdir().unwrap();
    let decoys: Vec<_> = ["ffmpeg", "ffprobe"]
        .iter()
        .map(|name| {
            let file = if cfg!(windows) {
                format!("{name}.exe")
            } else {
                (*name).to_owned()
            };
            let path = temp.path().join(file);
            std::fs::write(&path, b"decoy").unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            std::path::absolute(path).unwrap()
        })
        .collect();
    let previous = std::env::current_dir().unwrap();
    std::env::set_current_dir(temp.path()).unwrap();
    let found = [
        which("ffmpeg"),
        which("ffprobe"),
        find_existing_ffmpeg(None),
        ffprobe_binary(),
    ];
    std::env::set_current_dir(previous).unwrap();
    for path in found.into_iter().flatten() {
        assert!(path.is_absolute(), "{}", path.display());
        assert!(
            !decoys
                .iter()
                .any(|decoy| same_file(decoy, &path)),
            "picked up {} from the working directory",
            path.display()
        );
    }
}

fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
