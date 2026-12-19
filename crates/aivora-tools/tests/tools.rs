//! Independent behavior tests for the model-facing tools, exercised
//! through the public `execute` / `validate` / `definitions` surface.

use aivora_tools::{definitions, execute, validate, TOOL_NAMES};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-tools-test-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
fn run(name: &str, args: Value) -> String {
    execute(name, &args).unwrap_or_else(|e| panic!("{name} failed: {e:#}"))
}
fn run_err(name: &str, args: Value) -> String {
    match execute(name, &args) {
        Ok(out) => panic!("{name} should have failed, got: {out}"),
        Err(e) => format!("{e:#}"),
    }
}
fn p(dir: &Path, rel: &str) -> String {
    dir.join(rel).to_string_lossy().to_string()
}

// ------------------------------------------------------------- definitions

#[test]
fn definitions_match_tool_names_and_schemas() {
    let defs = definitions();
    assert_eq!(defs.len(), TOOL_NAMES.len());
    for (def, name) in defs.iter().zip(TOOL_NAMES.iter()) {
        assert_eq!(def["type"], json!("function"));
        assert_eq!(def["function"]["name"], json!(name));
        assert!(def["function"]["description"].as_str().unwrap().len() > 20);
        assert_eq!(def["function"]["parameters"]["type"], json!("object"));
    }
}

// -------------------------------------------------------------- validation

#[test]
fn validation_rejects_malformed_calls() {
    let cases: Vec<(&str, Value, &str)> = vec![
        ("nope", json!({}), "unknown tool"),
        ("read", json!("not an object"), "expected a JSON object"),
        ("read", json!({}), "missing required argument"),
        ("read", json!({"path": 42}), "must be a string"),
        ("read", json!({"path": "  "}), "must not be empty"),
        (
            "read",
            json!({"path": "a.rs", "offset": 3}),
            "unknown argument",
        ),
        (
            "write",
            json!({"path": "a.rs"}),
            "missing required argument",
        ),
        (
            "edit",
            json!({"path": "a", "oldText": "x"}),
            "missing required argument",
        ),
        (
            "edit",
            json!({"path": "a", "oldText": "x", "old_text": "y", "newText": "z"}),
            "only one of",
        ),
        (
            "bash",
            json!({"command": "ls", "timeoutMs": 0}),
            "at least 1",
        ),
        (
            "bash",
            json!({"command": "ls", "timeoutMs": "soon"}),
            "positive integer",
        ),
        (
            "grep",
            json!({"pattern": "x", "outputMode": "everything"}),
            "outputMode",
        ),
        (
            "grep",
            json!({"pattern": "x", "hidden": "yes"}),
            "must be a boolean",
        ),
        (
            "todo",
            json!({"todos": [{"content": "x", "status": "doing"}]}),
            "status",
        ),
        (
            "todo",
            json!({"todos": [{"content": "", "status": "pending"}]}),
            "content",
        ),
        ("todo", json!({"todos": "later"}), "must be an array"),
    ];
    for (name, args, needle) in cases {
        let err = validate(name, &args).expect_err(&format!("{name} {args}"));
        assert!(
            err.contains(needle),
            "{name}: {err:?} should mention {needle:?}"
        );
        // execute validates too: no caller can skip it.
        assert!(execute(name, &args).is_err(), "{name} execute must reject");
    }
    // Well-formed calls pass, including legacy edit aliases and
    // empty write content / empty newText (deletion).
    assert!(validate("write", &json!({"path": "a", "content": ""})).is_ok());
    assert!(validate(
        "edit",
        &json!({"path": "a", "old_text": "x", "new_text": ""})
    )
    .is_ok());
    assert!(validate("ls", &json!({})).is_ok());
    assert!(validate("bash", &json!({"command": "ls", "timeoutMs": 5000})).is_ok());
}

// ------------------------------------------------------------------- write

#[test]
fn write_creates_parents_and_reports_create_vs_overwrite() {
    let dir = temp_dir("write");
    let file = p(&dir, "deep/nested/hello.txt");
    let out = run("write", json!({"path": file, "content": "hello"}));
    assert!(out.contains("created"), "{out}");
    assert!(out.contains("5 bytes"), "{out}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
    let out = run("write", json!({"path": file, "content": "hello world"}));
    assert!(out.contains("overwrote"), "{out}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello world");
    // Writing onto a directory is an error, not a panic.
    let err = run_err("write", json!({"path": p(&dir, "deep"), "content": "x"}));
    assert!(err.contains("directory"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

// -------------------------------------------------------------------- read

#[test]
fn read_basics_empty_binary_missing() {
    let dir = temp_dir("read");
    std::fs::write(dir.join("a.txt"), "line one\nline two\n").unwrap();
    assert_eq!(
        run("read", json!({"path": p(&dir, "a.txt")})),
        "line one\nline two\n"
    );
    std::fs::write(dir.join("empty.txt"), "").unwrap();
    assert!(run("read", json!({"path": p(&dir, "empty.txt")})).contains("empty"));
    std::fs::write(dir.join("bin.dat"), [0x7f, b'E', b'L', b'F', 0, 1, 2]).unwrap();
    assert!(run_err("read", json!({"path": p(&dir, "bin.dat")})).contains("binary"));
    assert!(run_err("read", json!({"path": p(&dir, "missing.txt")})).contains("read failed"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_truncation_is_announced_with_counts() {
    let dir = temp_dir("read-trunc");
    let body: String = (1..=3000).map(|i| format!("line {i}\n")).collect();
    std::fs::write(dir.join("big.txt"), &body).unwrap();
    let out = run("read", json!({"path": p(&dir, "big.txt")}));
    assert!(
        out.contains("[truncated:"),
        "tail: {}",
        &out[out.len() - 300..]
    );
    assert!(out.contains("of 3000 lines"), "{out:.200}");
    assert!(out.starts_with("line 1\n"));
    assert!(!out.contains("line 3000\n"), "head is kept, tail is cut");
    let _ = std::fs::remove_dir_all(&dir);
}

// -------------------------------------------------------------------- edit

#[test]
fn edit_exact_match_reports_line() {
    let dir = temp_dir("edit-exact");
    let file = p(&dir, "a.rs");
    std::fs::write(&file, "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
    let out = run(
        "edit",
        json!({"path": file, "oldText": "fn b() {}", "newText": "fn b() { todo!() }"}),
    );
    assert!(out.contains("exact match at line 2"), "{out}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "fn a() {}\nfn b() { todo!() }\nfn c() {}\n"
    );
    // Empty newText deletes.
    let out = run(
        "edit",
        json!({"path": file, "oldText": "fn c() {}\n", "newText": ""}),
    );
    assert!(
        out.contains("text removed") || out.contains("edited"),
        "{out}"
    );
    assert!(!std::fs::read_to_string(&file).unwrap().contains("fn c"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edit_refuses_ambiguous_and_missing_and_identical() {
    let dir = temp_dir("edit-refuse");
    let file = p(&dir, "a.txt");
    std::fs::write(&file, "same\nsame\nsame\n").unwrap();
    let err = run_err(
        "edit",
        json!({"path": file, "oldText": "same", "newText": "diff"}),
    );
    assert!(err.contains("matches 3 times"), "{err}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "same\nsame\nsame\n",
        "unchanged"
    );
    let err = run_err(
        "edit",
        json!({"path": file, "oldText": "absent", "newText": "x"}),
    );
    assert!(err.contains("not found"), "{err}");
    let err = run_err(
        "edit",
        json!({"path": file, "oldText": "same", "newText": "same"}),
    );
    assert!(err.contains("identical"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edit_whitespace_normalized_fallback() {
    let dir = temp_dir("edit-fuzzy");
    let file = p(&dir, "a.rs");
    std::fs::write(&file, "fn main() {\n        println!(\"hi\");\n}\n").unwrap();
    // Model copied with wrong indentation/spacing: still lands.
    let out = run(
        "edit",
        json!({"path": file, "oldText": "println!(\"hi\");", "newText": "    println!(\"bye\");"}),
    );
    assert!(out.contains("whitespace-normalized"), "{out}");
    assert!(std::fs::read_to_string(&file).unwrap().contains("bye"));
    // Ambiguous after normalization is refused with line numbers.
    std::fs::write(&file, "a();\n  b();\na();\n\tb();\n").unwrap();
    let err = run_err(
        "edit",
        json!({"path": file, "oldText": "a();\nb();", "newText": "y();"}),
    );
    assert!(err.contains("whitespace normalization"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

// -------------------------------------------------------------- grep / glob

fn sample_tree(tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    std::fs::create_dir_all(dir.join("src/nested")).unwrap();
    std::fs::create_dir_all(dir.join(".hidden-dir")).unwrap();
    std::fs::write(
        dir.join("src/main.rs"),
        "fn main() { todo!() }\n// TODO later\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("src/nested/lib.rs"),
        "// todo lowercase\npub fn f() {}\n",
    )
    .unwrap();
    std::fs::write(dir.join("README.md"), "TODO in readme\n").unwrap();
    std::fs::write(dir.join(".hidden.txt"), "TODO hidden\n").unwrap();
    std::fs::write(dir.join(".hidden-dir/secret.txt"), "TODO secret\n").unwrap();
    std::fs::write(dir.join("ignored.log"), "TODO ignored\n").unwrap();
    std::fs::write(dir.join(".gitignore"), "*.log\n").unwrap();
    std::fs::write(dir.join("bin.dat"), [b'T', b'O', b'D', b'O', 0, 1]).unwrap();
    dir
}

#[test]
fn grep_content_mode_skips_hidden_ignored_binary() {
    let dir = sample_tree("grep");
    let out = run("grep", json!({"pattern": "TODO", "path": p(&dir, "")}));
    assert!(out.contains("src/main.rs:2:"), "{out}");
    assert!(out.contains("README.md:1:"), "{out}");
    assert!(!out.contains("hidden"), "hidden skipped: {out}");
    assert!(!out.contains("secret"), "hidden dir skipped: {out}");
    assert!(!out.contains("ignored.log"), "gitignored skipped: {out}");
    assert!(!out.contains("bin.dat"), "binary skipped: {out}");
    assert!(!out.contains("lib.rs"), "case-sensitive by default: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn grep_modes_case_glob_filter_and_hidden_flag() {
    let dir = sample_tree("grep-modes");
    let root = p(&dir, "");
    let out = run(
        "grep",
        json!({"pattern": "todo", "path": root, "ignoreCase": true,
                                 "outputMode": "files"}),
    );
    assert!(out.contains("src/nested/lib.rs"), "{out}");
    assert!(out.contains("matches in"), "{out}");
    let out = run(
        "grep",
        json!({"pattern": "TODO", "path": root, "outputMode": "count"}),
    );
    assert!(out.contains("src/main.rs:1"), "{out}");
    let out = run(
        "grep",
        json!({"pattern": "TODO", "path": root, "glob": "*.md"}),
    );
    assert!(out.contains("README.md"), "{out}");
    assert!(!out.contains("main.rs"), "glob filter: {out}");
    let out = run(
        "grep",
        json!({"pattern": "TODO", "path": root, "hidden": true}),
    );
    assert!(
        out.contains(".hidden.txt"),
        "hidden=true includes dotfiles: {out}"
    );
    // Single file path, no matches, bad regex, missing path.
    let out = run(
        "grep",
        json!({"pattern": "main", "path": p(&dir, "src/main.rs")}),
    );
    assert!(out.contains(":1:"), "{out}");
    let out = run("grep", json!({"pattern": "zzz-absent", "path": root}));
    assert!(out.contains("no matches"), "{out}");
    assert!(run_err("grep", json!({"pattern": "(", "path": root})).contains("invalid regex"));
    assert!(
        run_err("grep", json!({"pattern": "x", "path": p(&dir, "nope")}))
            .contains("does not exist")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn glob_patterns_depth_and_hidden() {
    let dir = sample_tree("glob");
    let root = p(&dir, "");
    let out = run("glob", json!({"pattern": "**/*.rs", "path": root}));
    assert!(out.contains("src/main.rs"), "{out}");
    assert!(out.contains("src/nested/lib.rs"), "{out}");
    assert!(out.contains("[2 paths]"), "{out}");
    // Bare pattern matches the file name at any depth.
    let out = run("glob", json!({"pattern": "*.md", "path": root}));
    assert!(out.contains("README.md"), "{out}");
    // Directories carry a trailing slash.
    let out = run("glob", json!({"pattern": "src/*", "path": root}));
    assert!(out.contains("src/nested/"), "{out}");
    assert!(out.contains("src/main.rs"), "{out}");
    // Hidden and gitignored are skipped by default.
    let out = run("glob", json!({"pattern": "**/*.txt", "path": root}));
    assert!(!out.contains(".hidden"), "{out}");
    let out = run("glob", json!({"pattern": "*.log", "path": root}));
    assert!(out.contains("no paths match"), "gitignored: {out}");
    let out = run(
        "glob",
        json!({"pattern": "**/*.txt", "path": root, "hidden": true}),
    );
    assert!(out.contains(".hidden.txt"), "{out}");
    assert!(run_err(
        "glob",
        json!({"pattern": "*", "path": p(&dir, "README.md")})
    )
    .contains("not a directory"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ls_dirs_first_with_sizes() {
    let dir = temp_dir("ls");
    std::fs::create_dir_all(dir.join("zeta")).unwrap();
    std::fs::create_dir_all(dir.join("alpha")).unwrap();
    std::fs::write(dir.join("b.txt"), "12345").unwrap();
    std::fs::write(dir.join("a.txt"), "x").unwrap();
    let out = run("ls", json!({"path": p(&dir, "")}));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "alpha/");
    assert_eq!(lines[1], "zeta/");
    assert_eq!(lines[2], "a.txt (1 bytes)");
    assert_eq!(lines[3], "b.txt (5 bytes)");
    assert!(out.contains("[4 entries"), "{out}");
    // A file path and an empty dir and a missing path.
    assert!(run("ls", json!({"path": p(&dir, "a.txt")})).contains("file"));
    std::fs::create_dir_all(dir.join("empty")).unwrap();
    assert!(run("ls", json!({"path": p(&dir, "empty")})).contains("empty"));
    assert!(run_err("ls", json!({"path": p(&dir, "nope")})).contains("does not exist"));
    let _ = std::fs::remove_dir_all(&dir);
}

// -------------------------------------------------------------------- todo

#[test]
fn todo_echoes_plan_with_marks() {
    let out = run(
        "todo",
        json!({"todos": [
            {"content": "read code", "status": "completed"},
            {"content": "write fix", "status": "in_progress"},
            {"content": "run tests", "status": "pending"}
        ]}),
    );
    assert!(out.contains("1/3 completed"), "{out}");
    assert!(out.contains("[x] read code"), "{out}");
    assert!(out.contains("[~] write fix"), "{out}");
    assert!(out.contains("[ ] run tests"), "{out}");
    assert!(run("todo", json!({"todos": []})).contains("cleared"));
}

// -------------------------------------------------------------------- bash

#[test]
fn bash_output_and_exit_code() {
    let out = run("bash", json!({"command": "echo hello-aivora"}));
    assert!(out.contains("hello-aivora"), "{out}");
    assert!(out.contains("[exit 0]"), "{out}");
    // Non-zero exit is reported in-band, not as a tool error.
    let out = run("bash", json!({"command": "exit 3"}));
    assert!(out.contains("[exit 3]"), "{out}");
}

#[test]
fn bash_cwd_argument() {
    let dir = temp_dir("bash-cwd");
    std::fs::write(dir.join("marker.txt"), "x").unwrap();
    #[cfg(windows)]
    let cmd = "dir /b";
    #[cfg(not(windows))]
    let cmd = "ls";
    let out = run("bash", json!({"command": cmd, "cwd": p(&dir, "")}));
    assert!(out.contains("marker.txt"), "{out}");
    let err = run_err("bash", json!({"command": "echo x", "cwd": p(&dir, "nope")}));
    assert!(err.contains("cwd"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bash_timeout_kills_and_reports() {
    #[cfg(windows)]
    let cmd = "ping -n 6 127.0.0.1 >nul";
    #[cfg(not(windows))]
    let cmd = "sleep 5";
    let started = std::time::Instant::now();
    let err = run_err("bash", json!({"command": cmd, "timeoutMs": 150}));
    assert!(err.contains("timed out"), "{err}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "must not wait it out"
    );
}

#[test]
fn bash_scrubs_api_key_env_but_passes_others() {
    std::env::set_var("AIVORA_TEST_API_KEY", "sekrit-value-123");
    std::env::set_var("AIVORA_TEST_PLAIN", "visible-value-456");
    #[cfg(windows)]
    let cmd = "echo [%AIVORA_TEST_API_KEY%] [%AIVORA_TEST_PLAIN%]";
    #[cfg(not(windows))]
    let cmd = "echo \"[$AIVORA_TEST_API_KEY] [$AIVORA_TEST_PLAIN]\"";
    let out = run("bash", json!({"command": cmd}));
    assert!(
        !out.contains("sekrit-value-123"),
        "api key leaked to command: {out}"
    );
    assert!(
        out.contains("visible-value-456"),
        "ordinary env passes: {out}"
    );
    std::env::remove_var("AIVORA_TEST_API_KEY");
    std::env::remove_var("AIVORA_TEST_PLAIN");
}

#[test]
fn bash_large_output_tail_truncation_announced() {
    #[cfg(windows)]
    let cmd = "for /L %i in (1,1,8000) do @echo abcdefghij";
    #[cfg(not(windows))]
    let cmd = "yes abcdefghij | head -n 8000";
    let out = run("bash", json!({"command": cmd}));
    assert!(out.contains("[output truncated:"), "head: {:.200}", out);
    assert!(out.contains("saved to"), "spill file named: {:.300}", out);
    assert!(out.contains("[exit 0]"), "{out:.200}");
    assert!(
        out.len() <= 60_000,
        "result stays near budget: {}",
        out.len()
    );
}

/// Every tool this build knows declares how it may run, and the declaration
/// matches what the definition list offers: the read-only group may run beside
/// itself, everything with a side effect may not.
#[test]
fn every_tool_declares_an_execution_mode() {
    use aivora_tools::{execution_mode, ExecutionMode};

    let definitions = definitions();
    assert_eq!(definitions.len(), TOOL_NAMES.len());
    for name in TOOL_NAMES {
        let mode = execution_mode(name).expect("a known tool declares its mode");
        let read_only = matches!(name, "read" | "grep" | "glob" | "ls");
        assert_eq!(
            mode,
            if read_only {
                ExecutionMode::Parallel
            } else {
                ExecutionMode::Sequential
            },
            "{name}"
        );
    }
    // And the declaration is about the tool, not about the batch: every tool
    // the definitions advertise must be classified, with no name left over.
    for definition in &definitions {
        let name = definition["function"]["name"].as_str().expect("a name");
        assert!(
            execution_mode(name).is_some(),
            "{name} is advertised but not classified"
        );
    }
}

/// A tool this build does not know is effectful until it says otherwise, so an
/// extension or a typo can never be run beside another call.
#[test]
fn an_unknown_tool_fails_safe_to_sequential() {
    use aivora_tools::{execution_mode, ExecutionMode};
    for name in ["", "mcp_thing", "Read", "read ", "bash2", "web_fetch"] {
        assert_eq!(
            execution_mode(name),
            Some(ExecutionMode::Sequential),
            "{name:?} must not be run beside another call"
        );
    }
}
