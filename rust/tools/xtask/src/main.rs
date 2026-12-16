//! Local build helper for the Rust app, used by the Makefile `rust-*` targets.
//! Needs only Rust: pinned tools and native DLLs are downloaded into `out/tools/`.
//!
//!   cargo xtask tools                      show the build tools and runtime libraries in use
//!   cargo xtask fetch                      download missing pinned tools and DLLs (Windows)
//!   cargo xtask web [--release] [--offline]
//!                                          build the web frontend (debug: fast, unoptimized)
//!   cargo xtask desktop [--dev] [--skip-web] [--offline]
//!                                          build and stage the desktop app in out/desktop/
//!   cargo xtask run [--web-dev] [--config-dir DIR]
//!                                          start the newest staged desktop app
//!   cargo xtask check                      WASM clippy + omoide-web unit tests
//!   cargo xtask licenses [--check]         regenerate (or verify) THIRD_PARTY_LICENSES.md
//!
//! On Windows the ONNX Runtime and libheif DLLs come from `out/tools/`; set
//! ORT_DIR / HEIF_DIR to use other folders, or ORT_STATIC=1 to link ONNX Runtime
//! statically. Installers (`--formats`) are still built by
//! scripts/rust_port/build_desktop.py in the hosted release workflow.

mod fetch;
mod licenses;
mod release;
mod stage;

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};

pub struct Paths {
    pub repo: PathBuf,
    pub rust: PathBuf,
    pub tools: PathBuf,
}

impl Paths {
    fn new() -> Self {
        let rust = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        let rust = rust.canonicalize().unwrap_or(rust);
        let rust = strip_verbatim(rust);
        let repo = rust.parent().expect("rust/ has a parent").to_path_buf();
        // OMOIDE_TOOLS_DIR moves the pinned downloads elsewhere (e.g. a CI cache).
        let tools = env::var_os("OMOIDE_TOOLS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| sub(&repo, "out/tools"));
        Self { tools, rust, repo }
    }

    fn web(&self) -> PathBuf {
        sub(&self.rust, "crates/omoide-web")
    }

    fn debug_public(&self) -> PathBuf {
        sub(&self.rust, "target/dx/omoide-web/debug/web/public")
    }
}

/// `base` joined with a `/`-separated relative path, using the platform separator.
pub fn sub(base: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(base.to_path_buf(), |path, part| path.join(part))
}

/// `canonicalize` on Windows returns `\\?\C:\…`, which some tools reject.
fn strip_verbatim(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) => PathBuf::from(plain),
        None => path,
    }
}

const EXE: &str = if cfg!(windows) {
    "omoide-desktop.exe"
} else {
    "omoide-desktop"
};

fn main() -> ExitCode {
    match run_cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if let Some(failed) = error.downcast_ref::<CommandFailed>() {
                return ExitCode::from(failed.0);
            }
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_cli() -> Result<()> {
    let args: Vec<String> = env::args().skip(1).collect();
    let (command, rest) = args
        .split_first()
        .map(|(c, r)| (c.as_str(), r))
        .unwrap_or(("help", &[]));
    let paths = Paths::new();
    // Release commands take positional arguments; handle them first.
    let repo = release::Repo {
        root: paths.repo.clone(),
    };
    match command {
        "release" => return cmd_release(&paths, &repo, rest),
        "push" => {
            Flags::parse(rest)?.only(&[])?;
            return release::push(&repo, &release::SystemGit(&paths.repo));
        }
        "ci-metadata" => return release::ci_metadata(&repo),
        _ => {}
    }
    let flags = Flags::parse(rest)?;
    match command {
        "tools" => cmd_tools(&paths),
        "fetch" => {
            let fetched = fetch::ensure_all(&paths.tools, false)?;
            if fetch::pins().is_empty() {
                println!(
                    "No pinned downloads for this platform; install the tools listed in rust/desktop/README.md."
                );
            } else if fetched == 0 {
                println!("All pinned tools are present in {}.", paths.tools.display());
            }
            cmd_tools(&paths)
        }
        "web" => {
            flags.only(&["--release", "--offline"])?;
            fetch::ensure_all(&paths.tools, flags.has("--offline"))?;
            if flags.has("--release") {
                stage::build_web_release(&paths, flags.has("--offline"))
            } else {
                let mut command = Command::new(which(&paths, "dx").unwrap_or_else(|| "dx".into()));
                command
                    .args(["build", "--package", "omoide-web", "--platform", "web"])
                    .current_dir(paths.web());
                run(&paths, &mut command)?;
                println!("Debug web build: {}", paths.debug_public().display());
                Ok(())
            }
        }
        "desktop" => {
            flags.only(&["--dev", "--skip-web", "--offline"])?;
            fetch::ensure_all(&paths.tools, flags.has("--offline"))?;
            let options = stage::Options {
                dev: flags.has("--dev"),
                skip_web: flags.has("--skip-web"),
                offline: flags.has("--offline"),
            };
            let output = stage::build_desktop(&paths, &options)?;
            println!("Staged app: {}", output.join("app").join(EXE).display());
            Ok(())
        }
        "run" => cmd_run(&paths, &flags),
        "licenses" => {
            flags.only(&["--check"])?;
            licenses::run(&paths.repo, &paths.rust, flags.has("--check"))
        }
        "check" => {
            flags.only(&[])?;
            let mut clippy = Command::new("cargo");
            clippy.args([
                "clippy",
                "-p",
                "omoide-web",
                "--target",
                "wasm32-unknown-unknown",
                "--locked",
                "--",
                "-D",
                "warnings",
            ]);
            run(&paths, clippy.current_dir(&paths.rust))?;
            let mut test = Command::new("cargo");
            test.args(["test", "-p", "omoide-web", "--lib", "--locked"]);
            run(&paths, test.current_dir(&paths.rust))
        }
        "help" | "--help" | "-h" => {
            println!("{}", HELP.trim());
            Ok(())
        }
        other => bail!("Unknown command `{other}`.\n\n{}", HELP.trim()),
    }
}

const HELP: &str = "
cargo xtask <command>

  tools                                 show the build tools and runtime libraries in use
  fetch                                 download missing pinned tools and DLLs into out/tools (Windows)
  web [--release] [--offline]           build the web frontend (debug unless --release)
  desktop [--dev] [--skip-web] [--offline]
                                        build and stage the desktop app in out/desktop/
  run [--web-dev] [--config-dir DIR]    start the newest staged desktop app
  check                                 WASM clippy + omoide-web unit tests
  licenses [--check]                    regenerate (or verify) THIRD_PARTY_LICENSES.md

  release [auto|patch|minor|major|X.Y.Z] [--dry-run] [--yes]
                                        set the version, roll CHANGELOG.md, commit and tag
                                        (auto: the workspace version if untagged, else the next patch)
  release version                       print the checked workspace version
  release notes X.Y.Z                   print a version's CHANGELOG notes (CI)
  push                                  push HEAD and the version tag; GitHub builds and publishes
  ci-metadata                           CI: check the tag against the version, write job outputs

Environment: ORT_DIR / HEIF_DIR override the DLL folders; ORT_STATIC=1 links ONNX Runtime statically.
";

struct Flags {
    switches: Vec<String>,
    config_dir: Option<String>,
}

impl Flags {
    fn parse(args: &[String]) -> Result<Self> {
        let mut switches = Vec::new();
        let mut config_dir = None;
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            if arg == "--config-dir" {
                config_dir = Some(iter.next().context("--config-dir needs a folder")?.clone());
            } else if let Some(value) = arg.strip_prefix("--config-dir=") {
                config_dir = Some(value.to_owned());
            } else if arg.starts_with("--") {
                switches.push(arg.clone());
            } else {
                bail!("Unexpected argument `{arg}`");
            }
        }
        Ok(Self {
            switches,
            config_dir,
        })
    }

    fn has(&self, name: &str) -> bool {
        self.switches.iter().any(|s| s == name)
    }

    fn only(&self, allowed: &[&str]) -> Result<()> {
        if self.config_dir.is_some() {
            bail!("--config-dir only applies to `run`");
        }
        match self
            .switches
            .iter()
            .find(|s| !allowed.contains(&s.as_str()))
        {
            Some(unknown) => bail!("Unknown option {unknown}"),
            None => Ok(()),
        }
    }
}

/// Pinned tool folders under out/tools, put in front of PATH for every command.
fn tool_dirs(paths: &Paths) -> Vec<PathBuf> {
    let t = &paths.tools;
    [
        t.join("dioxus-0.7.11"),
        sub(
            t,
            "wasm-bindgen-0.2.130/wasm-bindgen-0.2.130-x86_64-pc-windows-msvc",
        ),
        sub(t, "binaryen-133/binaryen-version_133/bin"),
        sub(t, &format!("nasm-{0}/nasm-{0}", fetch::NASM_VERSION)),
    ]
    .into_iter()
    .filter(|p| p.is_dir())
    .collect()
}

pub fn search_path(paths: &Paths) -> OsString {
    let mut all = tool_dirs(paths);
    all.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    env::join_paths(all).expect("PATH entries are valid")
}

pub fn which(paths: &Paths, name: &str) -> Option<PathBuf> {
    let extensions: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    env::split_paths(&search_path(paths)).find_map(|dir| {
        extensions
            .iter()
            .map(|ext| dir.join(format!("{name}{ext}")))
            .find(|p| p.is_file())
    })
}

#[derive(Debug)]
struct CommandFailed(u8);

impl std::fmt::Display for CommandFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "command failed with exit code {}", self.0)
    }
}

impl std::error::Error for CommandFailed {}

/// Prints and runs a command with the pinned tools on PATH; fails on a non-zero exit.
pub fn run(paths: &Paths, command: &mut Command) -> Result<()> {
    command.env("PATH", search_path(paths));
    println!("+ {}", describe(command));
    let status = command
        .status()
        .with_context(|| format!("starting {}", command.get_program().to_string_lossy()))?;
    if !status.success() {
        let code = status.code().unwrap_or(1).clamp(1, 255) as u8;
        return Err(CommandFailed(code).into());
    }
    Ok(())
}

pub fn describe(command: &Command) -> String {
    std::iter::once(command.get_program())
        .chain(command.get_args())
        .map(|a| {
            let a = a.to_string_lossy();
            if a.contains(' ') {
                format!("\"{a}\"")
            } else {
                a.into_owned()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Native DLL folders for Windows builds: ORT_DIR / HEIF_DIR, else the pinned copies.
pub fn native_dirs(paths: &Paths) -> (Option<PathBuf>, Option<PathBuf>) {
    let pick = |var: &str, default: &str| {
        env::var_os(var)
            .map(PathBuf::from)
            .unwrap_or_else(|| paths.tools.join(default))
    };
    let runtime =
        Some(pick("ORT_DIR", fetch::ORT_DIR)).filter(|d| d.join("onnxruntime.dll").is_file());
    let heif = Some(pick("HEIF_DIR", fetch::HEIF_DIR)).filter(|d| stage::has_libheif(d));
    (runtime, heif)
}

fn cmd_tools(paths: &Paths) -> Result<()> {
    let mut missing = Vec::new();
    for name in ["cargo", "rustc", "dx", "wasm-bindgen", "wasm-opt", "nasm"] {
        if cfg!(not(windows)) && name == "nasm" {
            continue;
        }
        let found = which(paths, name);
        println!(
            "{name:13} {}",
            found
                .as_deref()
                .map_or("NOT FOUND".into(), |p| p.display().to_string())
        );
        if found.is_none() {
            missing.push(name);
        }
    }
    if cfg!(windows) {
        let (runtime, heif) = native_dirs(paths);
        let show = |d: &Option<PathBuf>| {
            d.as_deref()
                .map_or("NOT FOUND".into(), |p| p.display().to_string())
        };
        println!("{:13} {}", "onnxruntime", show(&runtime));
        println!("{:13} {}", "libheif", show(&heif));
        if let (Some(runtime), Some(heif)) = (&runtime, &heif) {
            // The same DLLs serve `cargo test --features omoide-ml/load-dynamic`.
            println!("\nFor tests that load the runtimes dynamically:");
            println!(
                "  ORT_DYLIB_PATH={}",
                runtime.join("onnxruntime.dll").display()
            );
            if let Some(libheif) = stage::libheif_file(heif) {
                println!("  OMOIDE_LIBHEIF_PATH={}", libheif.display());
            }
        }
        if runtime.is_none() || heif.is_none() {
            missing.push("native DLLs");
        }
    }
    if !missing.is_empty() {
        bail!(
            "Missing: {}. Run `cargo xtask fetch` (Windows) or install the versions pinned in rust/tools/xtask/src/fetch.rs.",
            missing.join(", ")
        );
    }
    Ok(())
}

fn newest_app(paths: &Paths) -> Option<PathBuf> {
    let entries = std::fs::read_dir(sub(&paths.repo, "out/desktop")).ok()?;
    entries
        .filter_map(|e| e.ok())
        .map(|e| e.path().join("app").join(EXE))
        .filter(|p| p.is_file())
        .max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok())
}

fn cmd_run(paths: &Paths, flags: &Flags) -> Result<()> {
    if let Some(unknown) = flags.switches.iter().find(|s| *s != "--web-dev") {
        bail!("Unknown option {unknown}");
    }
    let Some(app) = newest_app(paths) else {
        bail!("No staged desktop app in out/desktop/. Build one with `make rust-desktop`.");
    };
    let web_dev = flags.has("--web-dev");
    let mut command = Command::new(&app);
    if web_dev {
        let public = paths.debug_public();
        if !public.join("index.html").is_file() {
            bail!("No debug web build. Run `make rust-web` first.");
        }
        command.arg("--static-dir").arg(public);
    }
    if let Some(dir) = &flags.config_dir {
        command.arg("--config-dir").arg(dir);
    }
    let build = app
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .unwrap_or_default();
    println!(
        "Starting {}{}",
        build.to_string_lossy(),
        if web_dev {
            " with the debug web build"
        } else {
            ""
        }
    );
    run(
        paths,
        command.current_dir(app.parent().expect("app folder")),
    )
}

fn cmd_release(paths: &Paths, repo: &release::Repo, args: &[String]) -> Result<()> {
    let positional: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let switches: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| a.starts_with('-'))
        .collect();
    if let Some(unknown) = switches
        .iter()
        .find(|s| !["--dry-run", "--yes", "-y"].contains(s))
    {
        bail!("Unknown option {unknown}");
    }
    match positional.as_slice() {
        ["version"] => {
            println!("{}", repo.check_versions()?);
            Ok(())
        }
        ["notes", version] => {
            let version = version.strip_prefix('v').unwrap_or(version);
            println!(
                "{}",
                repo.section_notes(version)
                    .unwrap_or_else(|| format!("Release v{version}"))
            );
            Ok(())
        }
        ["notes"] => bail!("notes needs a version"),
        [] | [_] => {
            let options = release::ReleaseOptions {
                target: positional.first().copied().unwrap_or("auto"),
                dry_run: switches.contains(&"--dry-run"),
                assume_yes: switches.contains(&"--yes") || switches.contains(&"-y"),
            };
            let today = chrono::Local::now().format("%Y-%m-%d").to_string();
            release::release(repo, &release::SystemGit(&paths.repo), &options, &today)
        }
        _ => bail!("Unexpected arguments: {}", positional.join(" ")),
    }
}
