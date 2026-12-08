//! Python path and file helpers the tasks rely on: `PurePath.suffix`,
//! `.stem` and `==` (Windows flavour), `shutil.move` and `shutil.copy2`.

use std::path::{Component, Path};

/// `name.rfind('.')` when `0 < i < len(name) - 1` (Python 3.13's rule).
fn suffix_dot(name: &str) -> Option<usize> {
    name.rfind('.').filter(|&i| i > 0 && i + 1 < name.len())
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `PurePath.suffix` (with the dot; `""` for none).
pub fn py_suffix(path: &Path) -> String {
    let name = file_name(path);
    suffix_dot(&name)
        .map(|i| name[i..].to_string())
        .unwrap_or_default()
}

/// `PurePath.stem`.
pub fn py_stem(path: &Path) -> String {
    let name = file_name(path);
    match suffix_dot(&name) {
        Some(i) => name[..i].to_string(),
        None => name,
    }
}

/// `PurePath.__eq__`: equal components (separators, `.` parts and trailing
/// slashes don't matter; case doesn't on Windows).
pub fn path_eq(a: &Path, b: &Path) -> bool {
    let eq = |p: Component, q: Component| {
        if cfg!(windows) {
            p.as_os_str().to_string_lossy().to_lowercase()
                == q.as_os_str().to_string_lossy().to_lowercase()
        } else {
            p == q
        }
    };
    let (mut x, mut y) = (a.components(), b.components());
    loop {
        match (x.next(), y.next()) {
            (None, None) => return true,
            (Some(p), Some(q)) if eq(p, q) => {}
            _ => return false,
        }
    }
}

/// `shutil.copy2(src, dst)` for files: the bytes into `dst` (an existing
/// file is overwritten in place and keeps its name), then the access and
/// modification times.
pub fn copy2(src: &Path, dst: &Path) -> std::io::Result<()> {
    let mut from = std::fs::File::open(src)?;
    let mut to = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(dst)?;
    std::io::copy(&mut from, &mut to)?;
    let meta = from.metadata()?;
    let mut times = std::fs::FileTimes::new().set_modified(meta.modified()?);
    if let Ok(accessed) = meta.accessed() {
        times = times.set_accessed(accessed);
    }
    to.set_times(times)
}

/// `shutil.move(src, dst)` for files: `os.rename`, else `copy2` and delete.
/// On Windows `os.rename` refuses an existing `dst`, so the copy writes into
/// the existing file, which keeps its name (`UPPER.MP4` stays upper-case
/// when `UPPER.mp4` replaces it).
pub fn shutil_move(src: &Path, dst: &Path) -> std::io::Result<()> {
    if !(cfg!(windows) && dst.exists()) && std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy2(src, dst)?;
    std::fs::remove_file(src)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffix_and_stem_like_python_313() {
        // python -c "from pathlib import PurePath as P; print([(P(n).suffix, P(n).stem) for n in ...])"
        let cases = [
            ("a.mov", ".mov", "a"),
            ("..mov", ".mov", "."),
            (".mov", "", ".mov"),
            ("a.b.", "", "a.b."),
            ("a", "", "a"),
            ("a..b", ".b", "a."),
            ("x.tar.gz", ".gz", "x.tar"),
        ];
        for (name, suffix, stem) in cases {
            let p = Path::new("d").join(name);
            assert_eq!(
                (py_suffix(&p).as_str(), py_stem(&p).as_str()),
                (suffix, stem),
                "{name}"
            );
        }
    }

    #[test]
    fn path_equality() {
        assert!(path_eq(Path::new("C:/x/"), Path::new("C:/x")));
        assert!(path_eq(Path::new("C:/x/./y"), Path::new("C:/x/y")));
        assert!(!path_eq(Path::new("C:/x/y"), Path::new("C:/x")));
        if cfg!(windows) {
            assert!(path_eq(Path::new("C:/x/"), Path::new(r"c:\X")));
        }
    }
}
