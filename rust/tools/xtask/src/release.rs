//! Release preparation (formerly scripts/release.py): set the version, roll
//! CHANGELOG.md, commit and tag. Pushing the tag (`cargo xtask push`) starts
//! the hosted release workflow, which builds and publishes everything.
//!
//! The Rust workspace version is the only version source. Only the workspace
//! manifest and the local packages' Cargo.lock entries change; no dependency
//! is re-resolved. Release notes come from the "Unreleased" section of
//! CHANGELOG.md, which becomes the new version's section.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail, ensure};
use regex::Regex;

static VERSION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)\.(?:0|[1-9]\d*)(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?$",
    )
    .unwrap()
});
const UNRELEASED_HEADING: &str = "## [Unreleased]";
const EMPTY_UNRELEASED: &str = "## [Unreleased]\n\n### Added\n\n### Changed\n\n### Fixed\n";
const CHANGELOG_TEMPLATE: &str = "# Changelog\n\nUser-facing changes per release. Add entries under \"Unreleased\" as you go;\n`make release` turns that section into the new version's release notes.\n\n";

/// The files a release commit may contain.
pub struct Repo {
    pub root: PathBuf,
}

impl Repo {
    fn manifest(&self) -> PathBuf {
        self.root.join("rust").join("Cargo.toml")
    }
    fn lock(&self) -> PathBuf {
        self.root.join("rust").join("Cargo.lock")
    }
    fn changelog(&self) -> PathBuf {
        self.root.join("CHANGELOG.md")
    }
    const RELEASE_FILES: [&str; 3] = ["rust/Cargo.toml", "rust/Cargo.lock", "CHANGELOG.md"];

    pub fn current_version(&self) -> Result<String> {
        let manifest: toml::Value = toml::from_str(&fs::read_to_string(self.manifest())?)?;
        manifest["workspace"]["package"]["version"]
            .as_str()
            .map(str::to_owned)
            .context("workspace version")
    }

    fn workspace_packages(&self) -> Result<BTreeSet<String>> {
        let manifest: toml::Value = toml::from_str(&fs::read_to_string(self.manifest())?)?;
        let members = manifest["workspace"]["members"]
            .as_array()
            .context("workspace members")?;
        let mut names = BTreeSet::new();
        for member in members {
            let path = self
                .root
                .join("rust")
                .join(member.as_str().context("member path")?)
                .join("Cargo.toml");
            let package: toml::Value = toml::from_str(&fs::read_to_string(&path)?)?;
            names.insert(
                package["package"]["name"]
                    .as_str()
                    .context("package name")?
                    .to_owned(),
            );
        }
        Ok(names)
    }

    /// The workspace version, after checking every local Cargo.lock entry agrees.
    pub fn check_versions(&self) -> Result<String> {
        let version = self.current_version()?;
        ensure!(
            VERSION_RE.is_match(&version),
            "Invalid release version in Rust workspace: {version}"
        );
        let local = self.workspace_packages()?;
        let locked: BTreeMap<String, String> = lock_blocks(&fs::read_to_string(self.lock())?)
            .iter()
            .filter_map(|b| parse_lock_block(b))
            .filter(|p| local.contains(&p.name) && !p.has_source)
            .map(|p| (p.name, p.version))
            .collect();
        ensure!(
            locked.keys().cloned().collect::<BTreeSet<_>>() == local,
            "Cargo.lock is missing local workspace packages"
        );
        let mismatched: Vec<_> = locked
            .iter()
            .filter(|(_, v)| **v != version)
            .map(|(n, v)| format!("Cargo.lock:{n}={v}"))
            .collect();
        ensure!(
            mismatched.is_empty(),
            "Versions disagree with Rust workspace {version}: {}",
            mismatched.join(", ")
        );
        Ok(version)
    }

    /// Sets the workspace version and the local Cargo.lock entries; validates before writing.
    pub fn write_version(&self, version: &str) -> Result<()> {
        ensure!(
            VERSION_RE.is_match(version),
            "Invalid Rust release version: {version}"
        );
        self.check_versions()?;
        let manifest = fs::read_to_string(self.manifest())?;
        let manifest = set_workspace_version(&manifest, version)?;
        let local = self.workspace_packages()?;
        let lock: String = lock_blocks(&fs::read_to_string(self.lock())?)
            .into_iter()
            .map(|block| match parse_lock_block(&block) {
                Some(p) if local.contains(&p.name) && !p.has_source => replace_first_line(
                    &block,
                    |l| l.starts_with("version = \""),
                    &format!("version = \"{version}\""),
                )
                .unwrap_or(block),
                _ => block,
            })
            .collect();
        fs::write(self.manifest(), manifest)?;
        fs::write(self.lock(), lock)?;
        Ok(())
    }

    fn read_changelog(&self) -> Option<String> {
        fs::read_to_string(self.changelog()).ok()
    }

    pub fn section_notes(&self, version: &str) -> Option<String> {
        let text = self.read_changelog()?;
        sections(&text)
            .into_iter()
            .find(|(heading, _)| heading.starts_with(&format!("## [{version}]")))
            .map(|(_, body)| drop_empty_subsections(&body))
    }

    pub fn unreleased_notes(&self) -> String {
        let Some(text) = self.read_changelog() else {
            return String::new();
        };
        match sections(&text)
            .into_iter()
            .find(|(h, _)| h.starts_with(UNRELEASED_HEADING))
        {
            Some((_, body)) if has_entries(&body) => drop_empty_subsections(&body),
            _ => String::new(),
        }
    }

    /// Turns the Unreleased section into `version`'s and starts a fresh one.
    pub fn roll_changelog(&self, version: &str, notes: &str, date: &str) -> Result<()> {
        let released = format!("## [{version}] - {date}\n\n{notes}\n");
        let replacement = format!("{EMPTY_UNRELEASED}\n{released}\n");
        let text = match self.read_changelog() {
            None => format!("{CHANGELOG_TEMPLATE}{EMPTY_UNRELEASED}\n{released}"),
            Some(text) => {
                let starts = line_starts(&text);
                let unreleased = starts
                    .iter()
                    .position(|&s| text[s..].starts_with(UNRELEASED_HEADING));
                let (from, to) = match unreleased {
                    Some(i) => {
                        let end = starts[i + 1..]
                            .iter()
                            .copied()
                            .find(|&s| text[s..].starts_with("## "))
                            .unwrap_or(text.len());
                        (starts[i], end)
                    }
                    None => {
                        let at = starts
                            .iter()
                            .copied()
                            .find(|&s| text[s..].starts_with("## "))
                            .unwrap_or(text.len());
                        (at, at)
                    }
                };
                format!("{}{replacement}{}", &text[..from], &text[to..])
            }
        };
        fs::write(self.changelog(), text.trim_end().to_owned() + "\n")?;
        Ok(())
    }
}

struct LockPackage {
    name: String,
    version: String,
    has_source: bool,
}

/// Cargo.lock split before each `[[package]]` line; joining the parts gives the file back.
fn lock_blocks(text: &str) -> Vec<String> {
    let mut blocks = vec![String::new()];
    for line in text.split_inclusive('\n') {
        if line.starts_with("[[package]]") {
            blocks.push(String::new());
        }
        blocks.last_mut().unwrap().push_str(line);
    }
    blocks
}

fn parse_lock_block(block: &str) -> Option<LockPackage> {
    if !block.starts_with("[[package]]") {
        return None;
    }
    let value = |key: &str| {
        block
            .lines()
            .find_map(|l| l.strip_prefix(key))
            .map(|v| v.trim().trim_matches('"').to_owned())
    };
    Some(LockPackage {
        name: value("name = ")?,
        version: value("version = ")?,
        has_source: block.lines().any(|l| l.starts_with("source = ")),
    })
}

fn replace_first_line(text: &str, matches: impl Fn(&str) -> bool, new: &str) -> Option<String> {
    let mut done = false;
    let out: String = text
        .split_inclusive('\n')
        .map(|line| {
            if !done && matches(line) {
                done = true;
                let ending = &line[line.trim_end_matches(['\r', '\n']).len()..];
                format!("{new}{ending}")
            } else {
                line.to_owned()
            }
        })
        .collect();
    done.then_some(out)
}

fn set_workspace_version(manifest: &str, version: &str) -> Result<String> {
    let start = manifest
        .find("[workspace.package]")
        .context("Could not find [workspace.package] in Cargo.toml")?;
    let (head, tail) = manifest.split_at(start);
    let is_version = |l: &str| {
        let rest = l.strip_prefix("version").map(str::trim_start);
        rest.is_some_and(|r| r.starts_with('='))
    };
    let tail = replace_first_line(tail, is_version, &format!("version = \"{version}\""))
        .context("Could not find version in Cargo.toml")?;
    Ok(format!("{head}{tail}"))
}

fn line_starts(text: &str) -> Vec<usize> {
    std::iter::once(0)
        .chain(text.match_indices('\n').map(|(i, _)| i + 1))
        .filter(|&i| i < text.len())
        .collect()
}

/// (heading, body) for each "## " section, in file order.
fn sections(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.split_inclusive('\n') {
        if line.starts_with("## ") {
            out.push((line.trim().to_owned(), String::new()));
        } else if let Some((_, body)) = out.last_mut() {
            body.push_str(line);
        }
    }
    out
}

fn has_entries(body: &str) -> bool {
    body.lines()
        .any(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
}

/// Removes "### Heading" blocks without entries (template leftovers).
fn drop_empty_subsections(body: &str) -> String {
    let mut blocks: Vec<String> = vec![String::new()];
    for line in body.trim().split_inclusive('\n') {
        if line.starts_with("### ") && !blocks.last().unwrap().is_empty() {
            blocks.push(String::new());
        }
        blocks.last_mut().unwrap().push_str(line);
    }
    blocks
        .iter()
        .filter(|b| has_entries(b))
        .map(|b| b.trim().to_owned())
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn next_version(
    current: &str,
    target: &str,
    tag_exists: impl Fn(&str) -> bool,
) -> Result<String> {
    match target {
        "auto" if !tag_exists(current) => Ok(current.to_owned()),
        "auto" => next_version(current, "patch", tag_exists),
        "patch" | "minor" | "major" => {
            let core = current.split('-').next().unwrap_or(current);
            let parts: Vec<u64> = core
                .split('.')
                .take(3)
                .map(str::parse)
                .collect::<Result<_, _>>()?;
            let [major, minor, patch] = parts[..] else {
                bail!("Invalid version {current}")
            };
            Ok(match target {
                "major" => format!("{}.0.0", major + 1),
                "minor" => format!("{major}.{}.0", minor + 1),
                _ => format!("{major}.{minor}.{}", patch + 1),
            })
        }
        _ => {
            let version = target.strip_prefix('v').unwrap_or(target);
            ensure!(
                VERSION_RE.is_match(version),
                "Not a version or bump keyword: {target}"
            );
            Ok(version.to_owned())
        }
    }
}

/// Git access, replaceable in tests.
pub trait Git {
    fn run(&self, args: &[&str]) -> Result<String>;

    fn tag_exists(&self, version: &str) -> bool {
        self.run(&["tag", "--list", &format!("v{version}")])
            .is_ok_and(|t| !t.trim().is_empty())
    }
}

pub struct SystemGit<'a>(pub &'a Path);

impl Git for SystemGit<'_> {
    fn run(&self, args: &[&str]) -> Result<String> {
        let output = Command::new("git")
            .args(args)
            .current_dir(self.0)
            .output()
            .context("starting git")?;
        ensure!(
            output.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        );
        // keep leading spaces: `status --porcelain` columns
        Ok(String::from_utf8_lossy(&output.stdout)
            .trim_end()
            .to_owned())
    }
}

pub struct ReleaseOptions<'a> {
    pub target: &'a str,
    pub dry_run: bool,
    pub assume_yes: bool,
}

fn confirm(question: &str, assume_yes: bool) -> bool {
    if assume_yes {
        return true;
    }
    print!("{question} [y/N] ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    match std::io::stdin().lock().read_line(&mut answer) {
        Ok(0) | Err(_) => false,
        Ok(_) => matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"),
    }
}

fn commits_since_last_tag(git: &dyn Git) -> Result<Vec<String>> {
    let log = match git.run(&["describe", "--tags", "--abbrev=0", "HEAD"]) {
        Ok(last) => git.run(&[
            "log",
            "--no-merges",
            "--format=%s",
            &format!("{last}..HEAD"),
        ])?,
        Err(_) => git.run(&["log", "--no-merges", "--format=%s"])?,
    };
    Ok(log
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(str::to_owned)
        .collect())
}

pub fn release(repo: &Repo, git: &dyn Git, options: &ReleaseOptions, today: &str) -> Result<()> {
    let current = repo.check_versions()?;
    // A previous run tagged the release but the push failed: pushing that
    // existing tag is what is left, not preparing another version.
    if options.target == "auto" && git.tag_exists(&current) {
        let pushed = git.run(&[
            "ls-remote",
            "--tags",
            "origin",
            &format!("refs/tags/v{current}"),
        ])?;
        if pushed.is_empty() {
            bail!(
                "v{current} is tagged but not pushed yet. Run `make push` to publish it, or pass V=patch|minor|major for a new release."
            );
        }
    }
    let version = next_version(&current, options.target, |v| git.tag_exists(v))?;
    ensure!(!git.tag_exists(&version), "v{version} is already tagged.");

    // Untracked personal assets are outside the release. Only the release
    // files are staged below; other tracked changes block.
    let status = git.run(&["status", "--porcelain", "--untracked-files=no"])?;
    let dirty: Vec<&str> = status
        .lines()
        .filter_map(|l| l.get(3..).map(|p| p.trim_matches('"')))
        .filter(|p| !Repo::RELEASE_FILES.contains(p))
        .collect();
    if !dirty.is_empty() {
        bail!(
            "Commit or stash these changes first; a release commit should only contain the version and changelog:\n  {}",
            dirty.join("\n  ")
        );
    }

    let mut notes = repo.unreleased_notes();
    if notes.is_empty() {
        let commits = commits_since_last_tag(git)?;
        ensure!(
            !commits.is_empty(),
            "CHANGELOG.md has no \"Unreleased\" entries and there are no new commits."
        );
        println!("CHANGELOG.md has no \"Unreleased\" entries. Commits since the last tag:");
        for commit in &commits {
            println!("  - {commit}");
        }
        if !confirm(
            "Use these commit messages as the release notes?",
            options.assume_yes,
        ) {
            bail!("Add entries under \"## [Unreleased]\" in CHANGELOG.md and run again.");
        }
        notes = format!(
            "### Changed\n\n{}",
            commits
                .iter()
                .map(|c| format!("- {c}"))
                .collect::<Vec<_>>()
                .join("\n")
        );
    }

    let branch = git.run(&["branch", "--show-current"])?;
    println!("\nRelease v{version} (currently {current}), branch {branch}");
    println!("Release notes:\n\n{notes}\n");
    if options.dry_run {
        println!("Dry run: nothing changed.");
        return Ok(());
    }
    if !confirm(&format!("Commit and tag v{version}?"), options.assume_yes) {
        bail!("Aborted.");
    }

    repo.write_version(&version)?;
    repo.roll_changelog(&version, &notes, today)?;
    let mut add = vec!["add"];
    add.extend(Repo::RELEASE_FILES);
    git.run(&add)?;
    git.run(&["commit", "-m", &format!("Release v{version}")])?;
    // verbatim: git would otherwise drop the "### Added" lines as comments.
    let message = format!("Release v{version}\n\n{notes}");
    git.run(&[
        "tag",
        "-a",
        "--cleanup=verbatim",
        &format!("v{version}"),
        "-m",
        &message,
    ])?;
    println!("Committed and tagged v{version}. `make push` starts the GitHub release builds.");
    Ok(())
}

/// Atomically pushes HEAD and the current version's tag; GitHub then builds and publishes.
pub fn push(repo: &Repo, git: &dyn Git) -> Result<()> {
    let version = repo.check_versions()?;
    let tag = format!("v{version}");
    ensure!(
        git.tag_exists(&version),
        "{tag} is not tagged yet. Run `make release` first."
    );
    println!("+ git push --atomic origin HEAD {tag}");
    let status = Command::new("git")
        .args(["push", "--atomic", "origin", "HEAD", &tag])
        .current_dir(&repo.root)
        .status()?;
    ensure!(status.success(), "git push failed");
    Ok(())
}

/// CI: checks the tag against the workspace version and writes the job outputs.
pub fn ci_metadata(repo: &Repo) -> Result<()> {
    let version = repo.check_versions()?;
    let reference = std::env::var("GITHUB_REF").unwrap_or_default();
    if reference.starts_with("refs/tags/") {
        ensure!(
            reference == format!("refs/tags/v{version}"),
            "Release tag {reference} does not match workspace version {version}"
        );
    }
    let repository = std::env::var("GITHUB_REPOSITORY")
        .unwrap_or_else(|_| "EinAeffchen/Omoide".into())
        .to_lowercase();
    ensure!(
        Regex::new(r"^[a-z0-9_.-]+/[a-z0-9_.-]+$")?.is_match(&repository),
        "Invalid GitHub repository name"
    );
    let outputs = [
        ("version", version),
        ("image", format!("ghcr.io/{repository}")),
    ];
    let mut text = String::new();
    for (key, value) in &outputs {
        text.push_str(&format!("{key}={value}\n"));
    }
    print!("{text}");
    if let Some(target) = std::env::var_os("GITHUB_OUTPUT") {
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(target)?
            .write_all(text.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    /// A temporary copy of the repository's release files and member manifests.
    fn fixture() -> (tempfile::TempDir, Repo) {
        let source = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("..");
        let dir = tempfile::tempdir().unwrap();
        let real = Repo {
            root: source.clone(),
        };
        let manifest: toml::Value =
            toml::from_str(&fs::read_to_string(real.manifest()).unwrap()).unwrap();
        let mut files: Vec<String> = Repo::RELEASE_FILES.iter().map(|s| s.to_string()).collect();
        for member in manifest["workspace"]["members"].as_array().unwrap() {
            files.push(format!("rust/{}/Cargo.toml", member.as_str().unwrap()));
        }
        for file in files {
            let target = dir.path().join(&file);
            fs::create_dir_all(target.parent().unwrap()).unwrap();
            fs::copy(source.join(&file), target).unwrap();
        }
        let repo = Repo {
            root: dir.path().to_path_buf(),
        };
        (dir, repo)
    }

    fn foreign_lock_entries(repo: &Repo) -> Vec<String> {
        let local = repo.workspace_packages().unwrap();
        lock_blocks(&fs::read_to_string(repo.lock()).unwrap())
            .into_iter()
            .filter(|b| {
                parse_lock_block(b).is_none_or(|p| !local.contains(&p.name) || p.has_source)
            })
            .collect()
    }

    #[test]
    fn bump_updates_only_local_packages() {
        let (_dir, repo) = fixture();
        let before = foreign_lock_entries(&repo);
        repo.write_version("9.9.9").unwrap();
        assert_eq!(repo.check_versions().unwrap(), "9.9.9");
        assert_eq!(foreign_lock_entries(&repo), before);
    }

    #[test]
    fn invalid_version_is_rejected_before_writes() {
        let (_dir, repo) = fixture();
        let before = fs::read(repo.manifest()).unwrap();
        assert!(repo.write_version("1.2.3.4").is_err());
        assert_eq!(fs::read(repo.manifest()).unwrap(), before);
    }

    #[test]
    fn stale_cargo_lock_is_rejected() {
        let (_dir, repo) = fixture();
        let version = repo.current_version().unwrap();
        let text = fs::read_to_string(repo.lock()).unwrap();
        // Windows checkouts (core.autocrlf, as on the hosted runners) use CRLF.
        let nl = if text.contains("\r\n") { "\r\n" } else { "\n" };
        let stale = text.replacen(
            &format!("name = \"xtask\"{nl}version = \"{version}\""),
            &format!("name = \"xtask\"{nl}version = \"0.0.0\""),
            1,
        );
        assert_ne!(stale, text);
        fs::write(repo.lock(), stale).unwrap();
        assert!(repo.check_versions().is_err());
    }

    #[test]
    fn changelog_roll_preserves_old_releases() {
        let (_dir, repo) = fixture();
        fs::write(repo.changelog(), "# Changelog\n\n## [Unreleased]\n\n### Added\n\n### Fixed\n\n- Native startup\n\n## [0.0.1]\n\n- Previous\n").unwrap();
        let notes = repo.unreleased_notes();
        assert_eq!(notes, "### Fixed\n\n- Native startup");
        repo.roll_changelog("9.9.9", &notes, "2026-12-14").unwrap();
        let text = fs::read_to_string(repo.changelog()).unwrap();
        assert!(text.contains("## [Unreleased]\n\n### Added\n\n### Changed\n\n### Fixed\n\n## [9.9.9] - 2026-12-14\n\n### Fixed"));
        assert_eq!(
            repo.section_notes("9.9.9").unwrap(),
            "### Fixed\n\n- Native startup"
        );
        assert_eq!(repo.section_notes("0.0.1").unwrap(), "- Previous");
        assert_eq!(repo.unreleased_notes(), "");
    }

    #[test]
    fn next_versions() {
        let tagged = |v: &str| v == "1.2.3";
        assert_eq!(next_version("1.2.3", "auto", tagged).unwrap(), "1.2.4");
        assert_eq!(next_version("1.2.4", "auto", tagged).unwrap(), "1.2.4");
        assert_eq!(next_version("1.2.3", "minor", tagged).unwrap(), "1.3.0");
        assert_eq!(
            next_version("1.2.3-rc.1", "major", tagged).unwrap(),
            "2.0.0"
        );
        assert_eq!(next_version("1.2.3", "v0.8.0", tagged).unwrap(), "0.8.0");
        assert!(next_version("1.2.3", "banana", tagged).is_err());
    }

    struct FakeGit {
        status: &'static str,
        calls: RefCell<Vec<String>>,
    }

    impl Git for FakeGit {
        fn run(&self, args: &[&str]) -> Result<String> {
            self.calls.borrow_mut().push(args.join(" "));
            Ok(match args[0] {
                "tag" | "ls-remote" => String::new(),
                "status" => {
                    assert!(args.contains(&"--untracked-files=no"));
                    self.status.to_owned()
                }
                "branch" => "release-test".to_owned(),
                other => panic!("unexpected git {other}"),
            })
        }
    }

    #[test]
    fn release_ignores_untracked_assets_but_rejects_tracked_edits() {
        let (_dir, repo) = fixture();
        fs::write(
            repo.changelog(),
            "## [Unreleased]\n\n### Fixed\n\n- Test release\n",
        )
        .unwrap();
        let options = ReleaseOptions {
            target: "patch",
            dry_run: true,
            assume_yes: true,
        };
        let clean = FakeGit {
            status: " M CHANGELOG.md",
            calls: RefCell::default(),
        };
        release(&repo, &clean, &options, "2026-12-14").unwrap();
        assert!(
            !clean
                .calls
                .borrow()
                .iter()
                .any(|c| c.starts_with("commit") || c.starts_with("add"))
        );

        let dirty = FakeGit {
            status: " M rust/crates/omoide-server/src/main.rs",
            calls: RefCell::default(),
        };
        let error = release(&repo, &dirty, &options, "2026-12-14").unwrap_err();
        assert!(error.to_string().contains("Commit or stash"));
    }
}
