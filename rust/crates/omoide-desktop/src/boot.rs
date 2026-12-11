use std::io::Write;
use std::path::{Path, PathBuf};

/// Resolve sibling package resources too, including extracted AppImages that
/// do not use the resource-resolver crate's strict `.mount_` directory pattern.
pub fn sibling_bundle(exe: &Path) -> Option<PathBuf> {
    let directory = exe.parent()?;
    [
        directory.join("dist"),
        directory.join("../Resources/dist"),
        directory.join("../lib").join(exe.file_name()?).join("dist"),
    ]
    .into_iter()
    .find(|path| path.join("index.html").is_file())
}

pub fn validate_bundle(path: &Path) -> Result<(), String> {
    if !path.join("index.html").is_file() {
        return Err(format!(
            "The desktop web bundle is missing: {}\n\n\
             A Cargo target/release executable is not a complete desktop package. \
             Run the app from the packaged app folder or install the desktop release.\n\
             Developers: run python scripts/rust_port/build_desktop.py to build the complete app.",
            path.display()
        ));
    }
    Ok(())
}

#[derive(Clone)]
pub struct BootLog(pub PathBuf);

impl BootLog {
    pub fn new(config: &Path) -> Self {
        Self(config.join("logs/boot.log"))
    }

    pub fn write(&self, message: impl std::fmt::Display) {
        let _ = std::fs::create_dir_all(self.0.parent().unwrap());
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.0)
        {
            let _ = writeln!(
                file,
                "{} {message}",
                chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
            );
        }
    }

    pub fn error_html(&self, message: &str) -> String {
        format!(
            "<html><body style='font-family:system-ui;background:#111;color:#eee;padding:32px'><h2>Omoide failed to start</h2><pre style='white-space:pre-wrap'>{}</pre><p>Details: <code>{}</code></p></body></html>",
            escape(message),
            escape(&self.0.display().to_string())
        )
    }
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

pub const LOADING_HTML: &str = "<html><head><meta charset='utf-8'><title>Omoide</title><style>body{margin:0;font-family:system-ui;background:#0b0b0c;color:#e6e6e6}.wrap{height:100vh;display:flex;align-items:center;justify-content:center;flex-direction:column;gap:16px}.spinner{width:48px;height:48px;border:4px solid #2d2f36;border-top-color:#6aa3ff;border-radius:50%;animation:spin 1s linear infinite}@keyframes spin{to{transform:rotate(360deg)}}</style></head><body><div class='wrap'><div class='spinner'></div><div>Starting Omoide…</div><div>Preparing database and services</div></div></body></html>";

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extracted_linux_package_resources_resolve_relative_to_binary() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("usr/bin")).unwrap();
        let bundle = dir.path().join("usr/lib/omoide-desktop/dist");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("index.html"), "app").unwrap();
        let found = sibling_bundle(&dir.path().join("usr/bin/omoide-desktop")).unwrap();
        assert_eq!(
            found.canonicalize().unwrap(),
            bundle.canonicalize().unwrap()
        );
    }
    #[test]
    fn unbundled_executable_has_an_actionable_error() {
        let dir = tempfile::tempdir().unwrap();
        let error = validate_bundle(dir.path()).unwrap_err();
        assert!(error.contains("complete desktop package"));
        std::fs::write(dir.path().join("index.html"), "<html></html>").unwrap();
        assert!(validate_bundle(dir.path()).is_ok());
    }
    #[test]
    fn error_messages_are_text_and_early_logs_are_durable() {
        let dir = tempfile::tempdir().unwrap();
        let log = BootLog::new(dir.path());
        log.write("starting");
        assert!(
            std::fs::read_to_string(&log.0)
                .unwrap()
                .contains("starting")
        );
        assert!(log.error_html("<script>&").contains("&lt;script&gt;&amp;"));
    }
}
