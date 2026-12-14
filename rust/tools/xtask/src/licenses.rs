//! `cargo xtask licenses [--check]`: the license texts of every third-party
//! crate compiled into a shipped artifact (desktop app, server, web frontend),
//! for every target platform. MIT, BSD and similar terms require these texts
//! to travel with binary copies; packages ship the generated file next to
//! THIRD_PARTY_NOTICES.md.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// Workspace crates whose builds end up in a release artifact.
const SHIPPED: [&str; 3] = ["omoide-desktop", "omoide-server", "omoide-web"];
pub const OUTPUT: &str = "THIRD_PARTY_LICENSES.md";

struct Crate {
    name: String,
    version: String,
    license: String,
    repository: Option<String>,
    dir: PathBuf,
    license_file: Option<String>,
}

pub fn run(repo: &Path, rust: &Path, check: bool) -> Result<()> {
    let output = Command::new("cargo")
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--all-features",
        ])
        .current_dir(rust)
        .output()
        .context("running cargo metadata")?;
    if !output.status.success() {
        bail!(
            "cargo metadata failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)?;
    let text = render(&shipped_crates(&metadata)?)?;
    let target = repo.join(OUTPUT);
    if check {
        let current = fs::read_to_string(&target)
            .unwrap_or_default()
            .replace("\r\n", "\n");
        if current != text {
            bail!("{OUTPUT} is out of date. Run `cargo xtask licenses` and commit the result.");
        }
        println!("{OUTPUT} is up to date.");
    } else {
        fs::write(&target, text)?;
        println!("Wrote {}", target.display());
    }
    Ok(())
}

fn shipped_crates(metadata: &Value) -> Result<Vec<Crate>> {
    let packages: HashMap<&str, &Value> = metadata["packages"]
        .as_array()
        .context("packages")?
        .iter()
        .filter_map(|p| Some((p["id"].as_str()?, p)))
        .collect();
    let nodes: HashMap<&str, &Value> = metadata["resolve"]["nodes"]
        .as_array()
        .context("resolve")?
        .iter()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let mut stack: Vec<&str> = packages
        .iter()
        .filter(|(_, p)| SHIPPED.contains(&p["name"].as_str().unwrap_or_default()))
        .map(|(id, _)| *id)
        .collect();
    if stack.len() != SHIPPED.len() {
        bail!("Expected the workspace crates {SHIPPED:?}");
    }
    // Runtime dependencies only: build scripts and proc macros do not ship.
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        for dep in nodes[id]["deps"].as_array().into_iter().flatten() {
            let normal = dep["dep_kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|kind| kind["kind"].is_null());
            if normal && let Some(pkg) = dep["pkg"].as_str() {
                stack.push(pkg);
            }
        }
    }
    let mut crates = Vec::new();
    for id in seen {
        let p = packages[id];
        if p["source"].is_null() || is_proc_macro(p) {
            continue;
        }
        let manifest = PathBuf::from(p["manifest_path"].as_str().context("manifest_path")?);
        crates.push(Crate {
            name: p["name"].as_str().unwrap_or_default().into(),
            version: p["version"].as_str().unwrap_or_default().into(),
            license: p["license"].as_str().unwrap_or("see license file").into(),
            repository: p["repository"].as_str().map(Into::into),
            dir: manifest.parent().context("crate dir")?.into(),
            license_file: p["license_file"].as_str().map(Into::into),
        });
    }
    crates.sort_by(|a, b| (&a.name, &a.version).cmp(&(&b.name, &b.version)));
    Ok(crates)
}

fn is_proc_macro(package: &Value) -> bool {
    package["targets"].as_array().is_some_and(|targets| {
        targets.iter().all(|t| {
            t["kind"]
                .as_array()
                .is_some_and(|k| k.iter().any(|k| k == "proc-macro"))
        })
    })
}

fn is_license_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "LICENSE",
        "LICENCE",
        "COPYING",
        "NOTICE",
        "COPYRIGHT",
        "UNLICENSE",
        "AUTHORS",
    ]
    .iter()
    .any(|prefix| upper.starts_with(prefix))
}

/// The crate's own license files, top level only, sorted by name.
fn license_texts(c: &Crate) -> Result<Vec<(String, String)>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(&c.dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if entry.file_type()?.is_file() && is_license_name(&name) {
            files.insert(name, entry.path());
        }
    }
    if let Some(file) = &c.license_file {
        let path = c.dir.join(file);
        if path.is_file() {
            files.insert(file.replace('\\', "/"), path);
        }
    }
    files
        .into_iter()
        .map(|(name, path)| {
            let text = String::from_utf8_lossy(&fs::read(&path)?)
                .replace("\r\n", "\n")
                .trim()
                .to_owned();
            Ok((name, text))
        })
        .collect()
}

fn render(crates: &[Crate]) -> Result<String> {
    // Group crates by identical license text so shared texts appear once.
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut without_files = Vec::new();
    for c in crates {
        let label = format!("{} {}", c.name, c.version);
        let texts = license_texts(c)?;
        if texts.is_empty() {
            without_files.push(c);
        }
        for (_, text) in texts {
            if !text.is_empty() {
                groups.entry(text).or_default().push(label.clone());
            }
        }
    }
    let mut out = String::from(
        "# Third-party licenses\n\n\
         Generated by `cargo xtask licenses` from `rust/Cargo.lock`; do not edit.\n\
         It lists the Rust crates compiled into the Omoide desktop app, server and\n\
         web frontend for all target platforms, with their license texts.\n\
         Native libraries, model weights and copyleft components are described in\n\
         THIRD_PARTY_NOTICES.md.\n\n## Crates\n\n| Crate | Version | License | Source |\n| --- | --- | --- | --- |\n",
    );
    for c in crates {
        let source = c.repository.as_deref().unwrap_or("crates.io");
        out += &format!(
            "| {} | {} | {} | {} |\n",
            c.name, c.version, c.license, source
        );
    }
    if !without_files.is_empty() {
        out += "\n## Crates without license files\n\nThese crates publish no license file; \
                the standard text of their declared license applies.\n\n";
        for c in &without_files {
            out += &format!("- {} {}: {}\n", c.name, c.version, c.license);
        }
    }
    out += "\n## License texts\n";
    let mut ordered: Vec<_> = groups.into_iter().collect();
    ordered.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(&b.0)));
    for (text, users) in ordered {
        out += &format!(
            "\n### Used by: {}\n\n````text\n{}\n````\n",
            users.join(", "),
            text
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::is_license_name;

    #[test]
    fn license_file_names() {
        for name in [
            "LICENSE",
            "LICENSE-MIT",
            "license.txt",
            "COPYING",
            "NOTICE.md",
            "UNLICENSE",
        ] {
            assert!(is_license_name(name), "{name}");
        }
        for name in ["README.md", "Cargo.toml", "src"] {
            assert!(!is_license_name(name), "{name}");
        }
    }
}
