use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use serde_json::Value;
use tempfile::tempdir;

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_symatlas"))
}

fn write(root: &Path, rel: &str, content: &str) {
    let full = root.join(rel);
    if let Some(parent) = full.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(full, content).unwrap();
}

#[test]
fn empty_and_missing_directories_behave_cleanly() {
    let dir = tempdir().unwrap();
    let empty = bin()
        .args(["map", dir.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(empty.status.success());
    assert!(String::from_utf8_lossy(&empty.stdout).contains("No supported source files found"));

    let missing = bin()
        .args(["map", dir.path().join("nope").to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(2));
}

#[test]
fn indexes_polyglot_repo_resolves_imports_and_flags_cycles() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        "Cargo.toml",
        "[package]\nname = \"demo-app\"\nversion = \"0.1.0\"\n",
    );
    write(dir.path(), "src/lib.rs", "pub mod a;\npub mod b;\n");
    write(
        dir.path(),
        "src/main.rs",
        "use demo_app::a::run_a;\nfn main() { run_a(); }\n",
    );
    write(
        dir.path(),
        "src/a.rs",
        "use crate::b::run_b;\npub fn run_a() { run_b(); }\n",
    );
    write(
        dir.path(),
        "src/b.rs",
        "use crate::a::run_a;\npub fn run_b() { run_a(); }\n",
    );
    write(dir.path(), "go.mod", "module example.com/demo\n");
    write(
        dir.path(),
        "cmd/srv/main.go",
        "package main\nimport \"example.com/demo/pkg/store\"\nfunc main() {}\n",
    );
    write(
        dir.path(),
        "pkg/store/store.go",
        "package store\ntype Repo struct{}\n",
    );
    write(
        dir.path(),
        "web/index.ts",
        "import { format } from './util.js';\nexport function boot() { return format('x'); }\n",
    );
    write(
        dir.path(),
        "web/util.ts",
        "export const format = (s: string) => s.trim();\n",
    );
    write(
        dir.path(),
        "scripts/app.py",
        "from .helper import ping\ndef main(host: str) -> bool:\n    return ping(host)\n",
    );
    write(
        dir.path(),
        "scripts/helper.py",
        "def ping(host: str) -> bool:\n    return True\n",
    );

    let out = bin()
        .args(["map", dir.path().to_str().unwrap(), "--format", "json"])
        .output()
        .unwrap();
    assert!(out.status.success());
    let idx: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(idx["stats"]["file_count"], 10);
    assert_eq!(idx["stats"]["cycle_count"], 1);

    let edges: Vec<(String, String)> = idx["edges"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| {
            (
                e["from"].as_str().unwrap().to_string(),
                e["to"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    assert!(edges.contains(&("src/main.rs".into(), "src/a.rs".into())));
    assert!(edges.contains(&("cmd/srv/main.go".into(), "pkg/store/store.go".into())));
    assert!(edges.contains(&("web/index.ts".into(), "web/util.ts".into())));
    assert!(edges.contains(&("scripts/app.py".into(), "scripts/helper.py".into())));

    let cycle_fail = bin()
        .args(["map", dir.path().to_str().unwrap(), "--fail-on-cycles"])
        .output()
        .unwrap();
    assert_eq!(cycle_fail.status.code(), Some(1));

    let mermaid = bin()
        .args([
            "map",
            dir.path().to_str().unwrap(),
            "--format",
            "mermaid",
            "--focus",
            "web/index.ts",
        ])
        .output()
        .unwrap();
    let mmd = String::from_utf8_lossy(&mermaid.stdout);
    assert!(mmd.starts_with("flowchart LR"));
    assert!(mmd.contains("web/index.ts"));
    assert!(mmd.contains("web/util.ts"));
    assert!(!mmd.contains("pkg/store/store.go"));
}

#[test]
fn search_inspect_and_max_chars_work() {
    let dir = tempdir().unwrap();
    write(
        dir.path(),
        "src/lib.rs",
        "pub mod alpha;\npub mod beta;\npub struct AlphaCore;\nfn secret_fn() {}\n",
    );
    write(dir.path(), "src/alpha.rs", "pub fn alpha_run() {}\n");
    write(
        dir.path(),
        "src/beta.rs",
        "use crate::alpha::alpha_run;\npub fn beta_run() { alpha_run(); }\n",
    );

    let search = bin()
        .args([
            "search",
            "alpha",
            dir.path().to_str().unwrap(),
            "--color",
            "never",
        ])
        .output()
        .unwrap();
    assert!(search.status.success());
    let s_out = String::from_utf8_lossy(&search.stdout);
    assert!(s_out.contains("AlphaCore"));
    assert!(s_out.contains("alpha_run"));

    let search_priv = bin()
        .args([
            "search",
            "secret_fn",
            dir.path().to_str().unwrap(),
            "--include-private",
            "--color",
            "never",
        ])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&search_priv.stdout).contains("secret_fn"));

    let inspect = bin()
        .args([
            "inspect",
            "src/alpha.rs",
            dir.path().to_str().unwrap(),
            "--color",
            "never",
        ])
        .output()
        .unwrap();
    assert!(inspect.status.success());
    let i_out = String::from_utf8_lossy(&inspect.stdout);
    assert!(i_out.contains("alpha_run"));
    assert!(i_out.contains("src/beta.rs"));

    let missing = bin()
        .args(["inspect", "src/missing.rs", dir.path().to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));

    let small = bin()
        .args(["map", dir.path().to_str().unwrap(), "--max-chars", "260"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&small.stdout).contains("omitted"));
}

#[test]
fn mcp_stdio_subprocess_responds_to_initialize_list_and_call() {
    let dir = tempdir().unwrap();
    write(dir.path(), "src/lib.rs", "pub fn exported_hello() {}\n");

    let mut child = bin()
        .args(["mcp", dir.path().to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let payload = concat!(
        "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-03-26\"}}\n",
        "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/list\",\"params\":{}}\n",
        "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"repo_map\",\"arguments\":{\"max_chars\":4000}}}\n"
    );
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    drop(child.stdin.take());

    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 4);
    assert_eq!(lines[0]["id"], 1);
    assert_eq!(lines[1]["id"], 2);
    assert_eq!(lines[2]["result"]["tools"].as_array().unwrap().len(), 4);
    assert!(
        lines[3]["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("exported_hello")
    );
}
