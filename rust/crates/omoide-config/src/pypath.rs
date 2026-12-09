//! Path semantics of Python's `pathlib`, which the settings rely on:
//!
//! - `Path(s)` normalizes lexically: Windows turns `/` into `\`, both collapse
//!   repeated separators, drop `.` components and trailing separators, and an
//!   empty string becomes `.`. `str(Path("C:/a/"))` is `C:\a` on Windows.
//! - `Path.expanduser().resolve()` (`_resolve_path_safe`) makes a path absolute
//!   and resolves symlinks of the part that exists, without requiring it to exist.
//! - `relative_to` (`_is_within`) compares components, case-insensitively on Windows.

use std::path::{Component, Path, PathBuf};

/// `str(pathlib.Path(s))` for the current OS.
pub fn normalize(s: &str) -> PathBuf {
    PathBuf::from(normalize_str(s, cfg!(windows)))
}

/// `str(pathlib.Path(s))`, for Windows (`PureWindowsPath`) or POSIX (`PurePosixPath`).
pub fn normalize_str(s: &str, windows: bool) -> String {
    if windows {
        let s = s.replace('/', "\\");
        let (prefix, rest) = split_windows_prefix(&s);
        let rooted = rest.starts_with('\\');
        let parts: Vec<&str> = rest
            .split('\\')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        // A UNC prefix (\\server\share) always carries its root separator.
        let root = if rooted || (prefix.starts_with("\\\\") && !parts.is_empty()) {
            "\\"
        } else {
            ""
        };
        let joined = format!("{prefix}{root}{}", parts.join("\\"));
        if joined.is_empty() {
            ".".to_owned()
        } else {
            joined
        }
    } else {
        let root = if s.starts_with("//") && !s.starts_with("///") {
            "//"
        } else if s.starts_with('/') {
            "/"
        } else {
            ""
        };
        let parts: Vec<&str> = s
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .collect();
        let joined = format!("{root}{}", parts.join("/"));
        if joined.is_empty() {
            ".".to_owned()
        } else {
            joined
        }
    }
}

/// `str(pathlib.Path(s).parent)`: the anchor (drive/UNC prefix and root)
/// stays, a relative single name gives `.`.
pub fn parent_str(s: &str, windows: bool) -> String {
    let normalized = normalize_str(s, windows);
    let sep = if windows { '\\' } else { '/' };
    let (prefix, rest) = if windows {
        split_windows_prefix(&normalized)
    } else {
        ("", normalized.as_str())
    };
    let root_len = rest.len() - rest.trim_start_matches(sep).len();
    let (root, body) = rest.split_at(root_len);
    if body.is_empty() || body == "." {
        return normalized;
    }
    // a UNC anchor carries its root even when the name was its only part
    let root = if windows && prefix.starts_with("\\\\") && root.is_empty() {
        "\\"
    } else {
        root
    };
    match body.rfind(sep) {
        Some(i) => format!("{prefix}{root}{}", &body[..i]),
        None if prefix.is_empty() && root.is_empty() => ".".to_owned(),
        None => format!("{prefix}{root}"),
    }
}

/// Splits a (backslash-only) Windows path into its drive or UNC prefix and the rest.
fn split_windows_prefix(s: &str) -> (&str, &str) {
    let b = s.as_bytes();
    if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        return s.split_at(2);
    }
    if s.starts_with("\\\\") && !s.starts_with("\\\\\\") {
        // \\server\share
        let after = &s[2..];
        let mut it = after.splitn(3, '\\');
        let server = it.next().unwrap_or("");
        let share = it.next().unwrap_or("");
        if !server.is_empty() && !share.is_empty() {
            let len = 2 + server.len() + 1 + share.len();
            return s.split_at(len);
        }
    }
    ("", s)
}

/// `Path.expanduser()`: a leading `~` becomes the home directory.
pub fn expand_user(path: &Path) -> PathBuf {
    let mut comps = path.components();
    match comps.next() {
        Some(Component::Normal(first)) if first == "~" => match home_dir() {
            Some(home) => home.join(comps.as_path()),
            None => path.to_path_buf(),
        },
        _ => path.to_path_buf(),
    }
}

pub(crate) fn home_dir() -> Option<PathBuf> {
    #[allow(deprecated)] // fine on every supported platform since Rust 1.86
    std::env::home_dir().filter(|p| !p.as_os_str().is_empty())
}

/// `_resolve_path_safe`: `expanduser().resolve()` (non-strict), falling back to
/// the expanded path when resolution fails.
pub fn resolve_path_safe(path: &Path) -> PathBuf {
    let expanded = expand_user(path);
    resolve(&expanded).unwrap_or(expanded)
}

/// Non-strict `Path.resolve()`: absolute, `..` collapsed, symlinks of the
/// existing prefix resolved, Windows verbatim prefixes (`\\?\`) removed.
fn resolve(path: &Path) -> std::io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    // Canonicalize the longest existing ancestor; append the missing rest.
    let mut existing = absolute.as_path();
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if let Ok(canonical) = existing.canonicalize() {
            let mut out = strip_verbatim(canonical);
            for part in missing.iter().rev() {
                if *part == ".." {
                    out.pop();
                } else {
                    out.push(part);
                }
            }
            return Ok(out);
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                existing = parent;
            }
            _ => return Ok(lexical_clean(&absolute)),
        }
    }
}

fn lexical_clean(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `\\?\C:\x` -> `C:\x`, `\\?\UNC\server\share` -> `\\server\share`.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let Some(s) = path.to_str() else { return path };
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

/// `_is_within`: `path.relative_to(base)` succeeds.
pub fn is_within(path: &Path, base: &Path) -> bool {
    let mut p = path.components();
    for b in base.components() {
        match p.next() {
            Some(c) if component_eq(c, b) => {}
            _ => return false,
        }
    }
    true
}

fn component_eq(a: Component, b: Component) -> bool {
    if cfg!(windows) {
        a.as_os_str().to_string_lossy().to_lowercase()
            == b.as_os_str().to_string_lossy().to_lowercase()
    } else {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents_like_pathlib() {
        // values checked with PureWindowsPath / PurePosixPath
        assert_eq!(parent_str(r"D:\a\b.jpg", true), r"D:\a");
        assert_eq!(parent_str("D:/a//b.jpg", true), r"D:\a");
        assert_eq!(parent_str(r"D:\b.jpg", true), r"D:\");
        assert_eq!(parent_str(r"D:\", true), r"D:\");
        assert_eq!(parent_str("b.jpg", true), ".");
        assert_eq!(parent_str("D:b.jpg", true), "D:");
        assert_eq!(parent_str(r"\\srv\share\x.jpg", true), r"\\srv\share\");
        assert_eq!(parent_str("/a/b.jpg", false), "/a");
        assert_eq!(parent_str("/b.jpg", false), "/");
        assert_eq!(parent_str("", false), ".");
    }

    #[test]
    fn windows_normalization() {
        let w = |s| normalize_str(s, true);
        assert_eq!(w("C:/a"), r"C:\a");
        assert_eq!(w("C:/a/"), r"C:\a");
        assert_eq!(w("/c"), r"\c");
        assert_eq!(w(""), ".");
        assert_eq!(w("./a//b/./c"), r"a\b\c");
        assert_eq!(w("a/../b"), r"a\..\b");
        assert_eq!(w("C:"), "C:");
        assert_eq!(w("C:x"), "C:x");
        assert_eq!(w("//server/share/x"), r"\\server\share\x");
        assert_eq!(w("//server/share"), r"\\server\share");
        assert_eq!(w(r"D:\Photos\Exports"), r"D:\Photos\Exports");
    }

    #[test]
    fn posix_normalization() {
        let p = |s| normalize_str(s, false);
        assert_eq!(p("/app/media/"), "/app/media");
        assert_eq!(p("//a"), "//a");
        assert_eq!(p("///a"), "/a");
        assert_eq!(p(""), ".");
        assert_eq!(p("a/./b//c"), "a/b/c");
        assert_eq!(p("C:/a"), "C:/a");
    }

    #[test]
    fn within() {
        assert!(is_within(Path::new("/m/a/b.jpg"), Path::new("/m/a")));
        assert!(is_within(Path::new("/m/a"), Path::new("/m/a")));
        assert!(!is_within(Path::new("/m/ab"), Path::new("/m/a")));
        #[cfg(windows)]
        assert!(is_within(
            Path::new(r"c:\Media\x.jpg"),
            Path::new(r"C:\media")
        ));
    }

    #[test]
    fn resolve_missing_path_is_absolute_and_clean() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("missing").join("..").join("other");
        let r = resolve_path_safe(&p);
        assert!(r.is_absolute());
        assert!(r.ends_with("other"));
        assert!(!r.to_string_lossy().contains(".."));
        assert!(!r.to_string_lossy().starts_with(r"\\?\"));
    }
}
