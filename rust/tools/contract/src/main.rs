//! Replays the recorded Python API calls (`scripts/rust_port/record_api.py`,
//! `docs/rust-port/fixtures/api/`) against a backend running on a fresh copy
//! of the same profile, and reports the differences per route. PLAN.md
//! §10.3, task P4-2.
//!
//! ```text
//! cargo run -p contract --release -- [--target rust|python] [--record]
//!     [--server PATH] [--python PATH] [--fixtures DIR] [--rules FILE]
//!     [--out DIR] [--only TEXT] [--keep]
//! ```
//!
//! - `--target rust` (default) starts `omoide-server --contract` (build it
//!   first: `cargo build -p omoide-server --release`, on Windows dev boxes
//!   with `--features load-dynamic` and `ORT_DYLIB_PATH` set; the server
//!   inherits it and `OMOIDE_LIBHEIF_PATH`); `--target python`
//!   starts the Python app (`contract_python_server.py`), which must replay
//!   with no differences but the ones `ignore.toml` lists.
//! - `--record` re-records first. The recordings only fit a copy of the
//!   profile as it was when they were made, so re-record whenever the
//!   default profile changed.
//! - The copy comes from `contract_profile.py` (same helper as the
//!   recorder) and is removed afterwards (links first) unless `--keep`.
//! - Report: `<out>/report.json` and `<out>/report.md` (default
//!   `docs/rust-port/fixtures/out/contract/<target>/`). Exit code 1 when a
//!   recording differs.

mod compare;
mod rules;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use compare::{Scrubber, captures, compare, mark_utc, normalize, substitute, substitute_str};
use rules::Rules;

/// Variables `_isolate.py` strips before the app sees the environment.
const STRIP_EXACT: [&str; 5] = [
    "IS_DOCKER",
    "DATA_DIR",
    "SQLITE_VEC_PATH",
    "CUSTOM_TAGS",
    "DOMAIN",
];
const TASK_TIMEOUT: Duration = Duration::from_secs(1800);

struct Options {
    target: String,
    record: bool,
    server: PathBuf,
    python: PathBuf,
    fixtures: PathBuf,
    rules: PathBuf,
    out: Option<PathBuf>,
    only: Option<String>,
    keep: bool,
}

fn repo_root() -> PathBuf {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root: PathBuf = std::path::absolute(manifest.join("../../.."))
        .unwrap_or_else(|_| manifest.join("../../.."))
        .components()
        .collect();
    // Cargo reports the drive letter as the invoking shell spelled it;
    // Python's `Path(__file__).resolve()` (the recordings) upper-cases it.
    let text = root.to_string_lossy();
    match text.split_once(':') {
        Some((drive, rest)) if drive.len() == 1 => {
            PathBuf::from(format!("{}:{rest}", drive.to_uppercase()))
        }
        _ => root,
    }
}

fn parse_args() -> Result<Options, String> {
    let root = repo_root();
    let exe = if cfg!(windows) { ".exe" } else { "" };
    let mut o = Options {
        target: "rust".into(),
        record: false,
        server: root.join(format!("rust/target/release/omoide-server{exe}")),
        python: if cfg!(windows) {
            root.join(".venv/Scripts/python.exe")
        } else {
            root.join(".venv/bin/python")
        },
        fixtures: root.join("docs/rust-port/fixtures/api"),
        rules: root.join("rust/tools/contract/ignore.toml"),
        out: None,
        only: None,
        keep: false,
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or(format!("{arg} needs a value"));
        match arg.as_str() {
            "--target" => o.target = value()?,
            "--record" => o.record = true,
            "--server" => o.server = value()?.into(),
            "--python" => o.python = value()?.into(),
            "--fixtures" => o.fixtures = value()?.into(),
            "--rules" => o.rules = value()?.into(),
            "--out" => o.out = Some(value()?.into()),
            "--only" => o.only = Some(value()?),
            "--keep" => o.keep = true,
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    if o.target != "rust" && o.target != "python" {
        return Err(format!("--target must be rust or python, not {}", o.target));
    }
    Ok(o)
}

/// The profile copy made by `contract_profile.py`.
struct Profile {
    root: PathBuf,
    database: PathBuf,
}

fn python(o: &Options, script: &str) -> Command {
    let mut c = Command::new(&o.python);
    c.args(["-I", "-W", "ignore"])
        .arg(repo_root().join("scripts/rust_port").join(script))
        .current_dir(repo_root());
    c
}

fn create_profile(o: &Options) -> Result<Profile, String> {
    let out = python(o, "contract_profile.py")
        .arg("create")
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("contract_profile.py: {e}"))?;
    if !out.status.success() {
        return Err("contract_profile.py create failed".into());
    }
    let v: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("contract_profile.py output: {e}"))?;
    let get = |k: &str| {
        v[k].as_str()
            .map(PathBuf::from)
            .ok_or(format!("no {k} in {v}"))
    };
    Ok(Profile {
        root: get("root")?,
        database: get("database")?,
    })
}

fn cleanup_profile(o: &Options, p: &Profile) {
    let ok = python(o, "contract_profile.py")
        .arg("cleanup")
        .arg(&p.root)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("could not remove the profile copy {}", p.root.display());
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .unwrap_or(18_123)
}

/// Starts the target on the copy; its output goes to `<out>/server.log`.
fn start_server(o: &Options, p: &Profile, port: u16, log: &Path) -> Result<Child, String> {
    let mut c = match o.target.as_str() {
        "rust" => {
            if !o.server.is_file() {
                return Err(format!(
                    "{} not found: build it with `cargo build -p omoide-server --release` or pass --server",
                    o.server.display()
                ));
            }
            let mut c = Command::new(&o.server);
            c.args(["--port", &port.to_string(), "--contract"]);
            c.env(
                "OMOIDE_GENERAL__STATIC_DIR",
                repo_root().join("rust/target/dx/omoide-web/release/web/public"),
            );
            c
        }
        _ => {
            let mut c = python(o, "contract_python_server.py");
            c.arg(&p.root).arg(port.to_string());
            c
        }
    };
    for (k, _) in std::env::vars_os() {
        let k = k.to_string_lossy().to_string();
        if (STRIP_EXACT.contains(&k.as_str()) || k.to_uppercase().starts_with("OMOIDE_"))
            && k != "OMOIDE_GENERAL__STATIC_DIR"
            && k != "OMOIDE_LIBHEIF_PATH"
        {
            c.env_remove(&k);
        }
    }
    let log = std::fs::File::create(log).map_err(|e| format!("{}: {e}", log.display()))?;
    let err = log.try_clone().map_err(|e| e.to_string())?;
    c.env("APPDATA", &p.root)
        .env("XDG_CONFIG_HOME", &p.root)
        .current_dir(repo_root())
        .stdout(log)
        .stderr(err);
    c.spawn()
        .map_err(|e| format!("could not start the {} server: {e}", o.target))
}

fn wait_ready(
    client: &reqwest::blocking::Client,
    base: &str,
    child: &mut Child,
) -> Result<(), String> {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(600) {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "the server exited during startup ({status}); see server.log"
            ));
        }
        if client.get(format!("{base}/")).send().is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("the server did not start within 10 minutes".into())
}

/// `httpx` query encoding of a recorded `query` value.
fn query_pairs(query: &Value) -> Vec<(String, String)> {
    let scalar = |v: &Value| match v {
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    let mut out = Vec::new();
    if let Value::Object(m) = query {
        for (k, v) in m {
            match v {
                Value::Array(items) => out.extend(items.iter().map(|i| (k.clone(), scalar(i)))),
                v => out.push((k.clone(), scalar(v))),
            }
        }
    }
    out
}

/// Status of task `id` in the copy's DB.
fn task_status(rt: &tokio::runtime::Runtime, db: &Path, id: &str) -> Option<String> {
    rt.block_on(async {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(db)
            .read_only(true);
        let pool = sqlx::SqlitePool::connect_with(opts).await.ok()?;
        let status =
            sqlx::query_scalar::<_, String>("SELECT status FROM processingtask WHERE id = ?")
                .bind(id)
                .fetch_optional(&pool)
                .await
                .ok()
                .flatten();
        pool.close().await;
        status
    })
}

/// Waits until the launched task (`id` of the response) left pending/running.
fn wait_for_task(rt: &tokio::runtime::Runtime, db: &Path, id: &str) -> Result<String, String> {
    let start = Instant::now();
    loop {
        match task_status(rt, db, id) {
            Some(s) if s != "pending" && s != "running" => return Ok(s),
            None if start.elapsed() > Duration::from_secs(10) => {
                return Err(format!("task {id} not found in the database"));
            }
            _ => {}
        }
        if start.elapsed() > TASK_TIMEOUT {
            return Err(format!("task {id} still running after {TASK_TIMEOUT:?}"));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

struct Outcome {
    id: u64,
    file: String,
    phase: String,
    method: String,
    template: String,
    path: String,
    expected_status: Value,
    actual_status: Value,
    diffs: Vec<String>,
    ignored: usize,
    /// Reasons of the rules that hid differences.
    reasons: Vec<String>,
}

fn run(o: &Options, out_dir: &Path) -> Result<Vec<Outcome>, String> {
    let index: Value = serde_json::from_str(
        &std::fs::read_to_string(o.fixtures.join("index.json"))
            .map_err(|e| format!("{}: {e} (run record_api.py first)", o.fixtures.display()))?,
    )
    .map_err(|e| format!("index.json: {e}"))?;
    let rules: Rules = toml::from_str(
        &std::fs::read_to_string(&o.rules).map_err(|e| format!("{}: {e}", o.rules.display()))?,
    )
    .map_err(|e| format!("{}: {e}", o.rules.display()))?;

    let profile = create_profile(o)?;
    println!("profile copy at {}", profile.root.display());
    let port = free_port();
    let base = format!("http://127.0.0.1:{port}");
    let mut child = match start_server(o, &profile, port, &out_dir.join("server.log")) {
        Ok(child) => child,
        Err(e) => {
            cleanup_profile(o, &profile);
            return Err(e);
        }
    };
    let client = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(600))
        .build()
        .map_err(|e| e.to_string())?;
    let result = (|| {
        wait_ready(&client, &base, &mut child)?;
        println!("{} server ready at {base}", o.target);
        replay(o, &index, &rules, &profile, &client, &base)
    })();
    let _ = child.kill();
    let _ = child.wait();
    if o.keep {
        println!("kept {}", profile.root.display());
    } else {
        cleanup_profile(o, &profile);
    }
    result
}

fn replay(
    o: &Options,
    index: &Value,
    rules: &Rules,
    profile: &Profile,
    client: &reqwest::blocking::Client,
    base: &str,
) -> Result<Vec<Outcome>, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let scrub = Scrubber::new(&profile.root.to_string_lossy());
    let root_native = profile.root.to_string_lossy().to_string();
    let root_forward = root_native.replace('\\', "/");
    let mut ids: BTreeMap<String, String> = BTreeMap::new();
    let mut skipped_launches = BTreeSet::<String>::new();
    let mut outcomes = Vec::new();
    let recordings = index["recordings"]
        .as_array()
        .ok_or("index.json: no recordings")?;
    for entry in recordings {
        let file = entry["file"].as_str().unwrap_or_default();
        let rec: Value = serde_json::from_str(
            &std::fs::read_to_string(o.fixtures.join(file)).map_err(|e| format!("{file}: {e}"))?,
        )
        .map_err(|e| format!("{file}: {e}"))?;
        let req = &rec["request"];
        let id = rec["id"].as_u64().unwrap_or_default();
        let method = req["method"].as_str().unwrap_or("GET").to_string();
        let template = req["template"].as_str().unwrap_or_default().to_string();
        let route = format!("{method} {template}");
        let call_rules = rules.for_call(&o.target, id, &method, &template);
        if o.target == "rust" && id == 164 && route == "POST /api/config/reload" {
            // The frozen recording leaves simulated pending jobs open after
            // /active. End only the jobs this replay deliberately suppressed.
            for task_id in &skipped_launches {
                if task_status(&rt, &profile.database, task_id).as_deref() == Some("pending") {
                    client
                        .post(format!("{base}/api/tasks/{task_id}/cancel"))
                        .send()
                        .and_then(reqwest::blocking::Response::error_for_status)
                        .map_err(|error| {
                            format!("Could not cancel recorded fixture task {task_id}: {error}")
                        })?;
                }
            }
        }

        let path = substitute_str(
            &req["path"]
                .as_str()
                .unwrap_or_default()
                .replace("{{ROOT}}", &root_forward),
            &ids,
        );
        let run_tasks = req["tasks_executed"].as_bool().unwrap_or(false);
        let mut url =
            url::Url::parse(&format!("{base}{path}")).map_err(|e| format!("{file}: {e}"))?;
        let query = substitute(&req["query"], &ids);
        {
            let pairs = query_pairs(&query);
            if !pairs.is_empty() {
                let mut q = url.query_pairs_mut();
                for (k, v) in pairs {
                    q.append_pair(&k, &v);
                }
            }
        }
        let m = reqwest::Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
        let mut builder = client.request(m, url).header(
            "X-Omoide-Contract-Tasks",
            if run_tasks { "run" } else { "skip" },
        );
        if !req["json"].is_null() {
            let root = BTreeMap::from([("{{ROOT}}".to_string(), root_native.clone())]);
            let body = substitute(&substitute(&req["json"], &ids), &root);
            let text = serde_json::to_string(&body).map_err(|e| e.to_string())?;
            builder = builder
                .header("content-type", "application/json")
                .body(text);
        }
        if let Value::Object(files) = &req["files"] {
            let mut form = reqwest::blocking::multipart::Form::new();
            for (field, spec) in files {
                let source = spec["source"].as_str().unwrap_or_default();
                let bytes =
                    std::fs::read(source).map_err(|e| format!("{file}: upload {source}: {e}"))?;
                let part = reqwest::blocking::multipart::Part::bytes(bytes)
                    .file_name(spec["filename"].as_str().unwrap_or("upload").to_string())
                    .mime_str(
                        spec["content_type"]
                            .as_str()
                            .unwrap_or("application/octet-stream"),
                    )
                    .map_err(|e| e.to_string())?;
                form = form.part(field.clone(), part);
            }
            builder = builder.multipart(form);
        } else if req["files"].is_array() {
            return Err(format!(
                "{file}: the recording has no upload sources; re-record with the current record_api.py (--record)"
            ));
        }

        let selected = o.only.as_deref().is_none_or(|t| route.contains(t));
        // A failed exchange (e.g. the server answered before reading an
        // upload) is this recording's difference, not the end of the run.
        let exchange = builder.send().and_then(|r| {
            let status = r.status().as_u16();
            let headers = r.headers().clone();
            r.bytes().map(|b| (status, headers, b))
        });
        let (status, actual) = match exchange {
            Ok((status, headers, bytes)) => (status, normalize(status, &headers, &bytes, &scrub)),
            Err(e) => (
                0,
                json!({"status": 0, "headers": {}, "body": {"kind": "error", "error": e.to_string()}}),
            ),
        };
        let mut expected = substitute(&rec["response"], &ids);
        for rule in &call_rules {
            for [from, to] in &rule.expected_replace {
                let map = BTreeMap::from([(from.clone(), to.clone())]);
                expected = substitute(&expected, &map);
            }
            mark_utc(&mut expected, &rule.utc_suffix);
        }
        let mut comparison = compare(&expected, &actual, &call_rules);
        ids.extend(captures(&rec["response"], &actual, &call_rules));

        if method == "POST"
            && template.starts_with("/api/tasks/")
            && !run_tasks
            && actual["body"]["json"]["status"] == "pending"
            && let Some(task_id) = actual["body"]["json"]["id"].as_str()
        {
            skipped_launches.insert(task_id.to_owned());
        }
        if run_tasks && let Some(task) = actual["body"]["json"]["id"].as_str() {
            match wait_for_task(&rt, &profile.database, task) {
                Ok(final_status) => println!("    task {task} {final_status}"),
                Err(e) => comparison.diffs.push(format!("task: {e}")),
            }
        }
        if !selected {
            continue;
        }
        let mark = if comparison.diffs.is_empty() {
            "ok  "
        } else {
            "DIFF"
        };
        println!("{mark} {id:03} {status} {route}");
        outcomes.push(Outcome {
            id,
            file: file.to_string(),
            phase: rec["phase"].as_str().unwrap_or_default().to_string(),
            method,
            template,
            path,
            expected_status: rec["response"]["status"].clone(),
            actual_status: json!(status),
            diffs: comparison.diffs,
            ignored: comparison.ignored,
            reasons: if comparison.ignored > 0 {
                call_rules.iter().map(|r| r.reason.clone()).collect()
            } else {
                Vec::new()
            },
        });
    }
    Ok(outcomes)
}

fn write_reports(o: &Options, out_dir: &Path, outcomes: &[Outcome]) -> std::io::Result<()> {
    let mut by_route: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    for x in outcomes {
        let e = by_route
            .entry(format!("{} {}", x.method, x.template))
            .or_default();
        e.0 += 1;
        if x.diffs.is_empty() {
            e.1 += 1;
        }
    }
    let passed = outcomes.iter().filter(|x| x.diffs.is_empty()).count();
    let json = json!({
        "target": o.target,
        "recordings": outcomes.len(),
        "passed": passed,
        "routes": by_route.iter().map(|(k, (n, ok))| json!({"route": k, "recordings": n, "passed": ok})).collect::<Vec<_>>(),
        "results": outcomes.iter().map(|x| json!({
            "id": x.id, "file": x.file, "phase": x.phase, "method": x.method,
            "template": x.template, "path": x.path,
            "status": {"expected": x.expected_status, "actual": x.actual_status},
            "ok": x.diffs.is_empty(), "diffs": x.diffs, "ignored": x.ignored, "ignored_because": x.reasons,
        })).collect::<Vec<_>>(),
    });
    std::fs::write(
        out_dir.join("report.json"),
        serde_json::to_string_pretty(&json).unwrap_or_default() + "\n",
    )?;
    let routes_ok = by_route.values().filter(|(n, ok)| n == ok).count();
    let mut md = std::fs::File::create(out_dir.join("report.md"))?;
    writeln!(md, "# Contract replay against {}\n", o.target)?;
    writeln!(
        md,
        "{passed}/{} recordings match; {routes_ok}/{} routes fully match.\n",
        outcomes.len(),
        by_route.len()
    )?;
    writeln!(md, "| Route | Recordings | Match |\n|---|---|---|")?;
    for (route, (n, ok)) in &by_route {
        let mark = if n == ok { "✅" } else { "❌" };
        writeln!(md, "| `{route}` | {n} | {mark} {ok}/{n} |")?;
    }
    writeln!(md, "\n## Differences\n")?;
    for x in outcomes.iter().filter(|x| !x.diffs.is_empty()) {
        writeln!(
            md,
            "### {:03} {} `{}` ({})\n",
            x.id, x.method, x.path, x.file
        )?;
        for d in &x.diffs {
            writeln!(md, "- {}", d.replace('\n', " "))?;
        }
        writeln!(md)?;
    }
    Ok(())
}

fn main() {
    let o = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    if o.record {
        let ok = python(&o, "record_api.py")
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            eprintln!("record_api.py failed");
            std::process::exit(2);
        }
    }
    let out_dir = o.out.clone().unwrap_or_else(|| {
        repo_root()
            .join("docs/rust-port/fixtures/out/contract")
            .join(&o.target)
    });
    if let Err(e) = std::fs::create_dir_all(&out_dir) {
        eprintln!("{}: {e}", out_dir.display());
        std::process::exit(2);
    }
    let outcomes = match run(&o, &out_dir) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("contract: {e}");
            std::process::exit(2);
        }
    };
    if let Err(e) = write_reports(&o, &out_dir, &outcomes) {
        eprintln!("could not write the report: {e}");
    }
    let passed = outcomes.iter().filter(|x| x.diffs.is_empty()).count();
    println!(
        "\n{passed}/{} recordings match ({} target); report: {}",
        outcomes.len(),
        o.target,
        out_dir.join("report.md").display()
    );
    std::process::exit(if passed == outcomes.len() { 0 } else { 1 });
}
