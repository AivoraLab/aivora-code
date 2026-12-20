//! Independent behavior tests for the model-facing tools, exercised
//! through the public `execute` / `validate` / `definitions` surface.

use aivora_tools::{definitions, execute, execute_in, validate, TOOL_NAMES};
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
        let read_only = matches!(
            name,
            "read"
                | "grep"
                | "glob"
                | "ls"
                | "slice"
                | "head"
                | "tail"
                | "nl"
                | "wc"
                | "sed"
                | "outline"
        );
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

// ---------------------------------------- registering the read-only tools

/// The issue adds seven tools to the eight that were here: they must appear in
/// the advertised list, be accepted by `validate`, and run beside each other —
/// while the eight keep the mode they already declared.
#[test]
fn the_new_tools_are_registered_and_validated() {
    use aivora_tools::{execution_mode, ExecutionMode};
    let new = ["slice", "head", "tail", "nl", "wc", "sed", "outline"];
    assert_eq!(TOOL_NAMES.len(), 15, "eight tools plus the seven new ones");
    assert_eq!(definitions().len(), TOOL_NAMES.len());
    for name in new {
        assert!(
            TOOL_NAMES.contains(&name),
            "{name} is missing from TOOL_NAMES"
        );
        let mode = execution_mode(name).expect("a known tool declares its mode");
        assert_eq!(mode, ExecutionMode::Parallel, "{name} only reads");
        let def = definitions()
            .into_iter()
            .find(|d| d["function"]["name"] == json!(name))
            .unwrap_or_else(|| panic!("{name} is not advertised"));
        assert_eq!(
            def["function"]["parameters"]["additionalProperties"],
            json!(false),
            "{name} must refuse unknown arguments"
        );
        assert!(
            def["function"]["description"].as_str().unwrap().len() > 20,
            "{name} needs a description the model can choose by"
        );
    }
    // Every advertised name is one this build knows: no orphan definition.
    for definition in definitions() {
        let name = definition["function"]["name"].as_str().expect("a name");
        assert!(
            TOOL_NAMES.contains(&name),
            "{name} is advertised but unknown"
        );
    }
    // An invented tool is still refused, and a key a new tool does not take is
    // refused rather than ignored.
    assert!(validate("mystery_tool", &json!({}))
        .unwrap_err()
        .contains("unknown tool"));
    let err = validate("head", &json!({"path": "a.txt", "count": 3})).unwrap_err();
    assert!(err.contains("unknown argument"), "{err}");
    assert!(err.contains("count"), "names the key: {err}");
    assert!(validate("sed", &json!({"path": "a.txt", "flag": "-n"}))
        .unwrap_err()
        .contains("unknown argument"));
}

/// The four tools that were read-only still run in parallel, the four with side
/// effects still run alone, and the seven new tools joined the parallel group.
#[test]
fn new_tools_run_beside_others_and_the_old_modes_hold() {
    use aivora_tools::{execution_mode, ExecutionMode};
    for name in [
        "read", "grep", "glob", "ls", "slice", "head", "tail", "nl", "wc", "sed", "outline",
    ] {
        assert_eq!(
            execution_mode(name),
            Some(ExecutionMode::Parallel),
            "{name}"
        );
    }
    for name in ["write", "edit", "bash", "todo"] {
        assert_eq!(
            execution_mode(name),
            Some(ExecutionMode::Sequential),
            "{name}"
        );
    }
}

// ------------------------------------------------------- the new tool bodies

/// `line 1\nline 2\n...line n\n`: the fixture every line-addressed tool
/// numbers the same way.
fn numbered(n: usize) -> String {
    (1..=n).map(|i| format!("line {i}\n")).collect()
}

/// One directory holding the awkward inputs every new tool answers the same
/// way: `empty.txt` (no content), `bin.dat` (a NUL byte), `vi.txt` (diacritics)
/// and, by absence, `missing.txt`.
fn awkward_inputs(tag: &str) -> PathBuf {
    let dir = temp_dir(tag);
    std::fs::write(dir.join("empty.txt"), "").unwrap();
    std::fs::write(dir.join("bin.dat"), [0x7f, b'E', b'L', b'F', 0, 1, 2]).unwrap();
    std::fs::write(dir.join("vi.txt"), "Tôi đang làm việc ở đây\n").unwrap();
    dir
}

/// The smallest call a tool accepts for `path`; `sed` needs a script, `slice`
/// needs a range, so the shared awkward-input checks go through here.
fn tool_args(name: &str, path: &str) -> Value {
    match name {
        "slice" => json!({"path": path, "ranges": [{"start": 1, "end": 2}]}),
        "sed" => json!({"path": path, "script": "1p"}),
        _ => json!({"path": path}),
    }
}

/// A missing file and a binary file are refused by every new tool, naming the
/// tool and the path — never a panic and never silent empty text.
fn assert_unreadable_files_refused(name: &str, dir: &Path) {
    for (rel, needle) in [("missing.txt", "missing.txt"), ("bin.dat", "binary")] {
        let err = run_err(name, tool_args(name, &p(dir, rel)));
        assert!(err.contains(&format!("{name}:")), "{name} {rel}: {err}");
        assert!(err.contains(needle), "{name} {rel}: {err}");
    }
}

// --------------------------------------------------------------------- slice

#[test]
fn slice_reads_a_middle_range_that_read_cannot_reach() {
    let dir = temp_dir("slice-middle");
    let body: String = (1..=3000)
        .map(|i| match i {
            2505 => "marker line 2505\n".to_string(),
            _ => format!("line {i}\n"),
        })
        .collect();
    let file = p(&dir, "big.txt");
    std::fs::write(&file, &body).unwrap();
    // read keeps the head only: line 2505 is past what it shows.
    let read_out = run("read", json!({"path": file}));
    assert!(read_out.contains("[truncated:"), "read announces the cut");
    assert!(read_out.contains("of 3000 lines"), "{read_out:?}");
    assert!(
        !read_out.contains("line 2505"),
        "read never reaches the middle of the file"
    );
    // slice is the way to that middle: exact lines, exact numbers.
    let out = run(
        "slice",
        json!({"path": file, "ranges": [{"start": 2500, "end": 2510}]}),
    );
    assert!(
        out.starts_with(&format!("==> {file}:2500-2510 (of 3000) <==\n")),
        "{out:.200}"
    );
    let expected: Vec<String> = (2500..=2510)
        .map(|i| match i {
            2505 => format!("{i}: marker line 2505"),
            _ => format!("{i}: line {i}"),
        })
        .collect();
    assert_eq!(
        out,
        format!(
            "==> {file}:2500-2510 (of 3000) <==\n{}\n",
            expected.join("\n")
        ),
        "exact lines only"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slice_prints_two_ranges_with_a_blank_line_between() {
    let dir = temp_dir("slice-two");
    let file = p(&dir, "five.txt");
    std::fs::write(&file, "one\ntwo\nthree\nfour\nfive\n").unwrap();
    let out = run(
        "slice",
        json!({"path": file, "ranges": [{"start": 1, "end": 1}, {"start": 3, "end": 4}]}),
    );
    assert_eq!(
        out,
        format!(
            "==> {file}:1-1 (of 5) <==\n1: one\n\n\
             ==> {file}:3-4 (of 5) <==\n3: three\n4: four\n"
        )
    );
    assert!(!out.ends_with("\n\n"), "no blank line after the last chunk");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slice_clamps_ranges_at_the_end_of_the_file() {
    let dir = temp_dir("slice-clamp");
    let file = p(&dir, "three.txt");
    std::fs::write(&file, "a\nb\nc\n").unwrap();
    // An end past the last line stops at the last line.
    let out = run(
        "slice",
        json!({"path": file, "ranges": [{"start": 2, "end": 99}]}),
    );
    assert_eq!(out, format!("==> {file}:2-3 (of 3) <==\n2: b\n3: c\n"));
    // A start past the last line prints the header and says so.
    let out = run(
        "slice",
        json!({"path": file, "ranges": [{"start": 9, "end": 20}]}),
    );
    assert_eq!(out, format!("==> {file}:9-9 (of 3, past EOF) <==\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn slice_reports_empty_missing_binary_and_keeps_vietnamese() {
    let dir = awkward_inputs("slice");
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("slice", tool_args("slice", &empty)),
        format!("{empty} is empty")
    );
    assert_unreadable_files_refused("slice", &dir);
    let vi = p(&dir, "vi.txt");
    let out = run("slice", json!({"path": vi, "ranges": [{"start": 1}]}));
    assert_eq!(
        out,
        format!("==> {vi}:1-1 (of 1) <==\n1: Tôi đang làm việc ở đây\n")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------- head

#[test]
fn head_prints_the_top_of_a_file() {
    let dir = awkward_inputs("head");
    let file = p(&dir, "ten.txt");
    std::fs::write(&file, numbered(10)).unwrap();
    // Default is 10 lines, and a short file comes back whole.
    assert_eq!(run("head", json!({"path": file})), numbered(10));
    assert_eq!(run("head", json!({"path": file, "lines": 3})), numbered(3));
    // More lines than the file holds is the file, not a notice.
    assert_eq!(
        run("head", json!({"path": file, "lines": 99})),
        numbered(10)
    );
    // Zero lines is an empty answer, not an error.
    assert_eq!(run("head", json!({"path": file, "lines": 0})), "");
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("head", tool_args("head", &empty)),
        format!("{empty} is empty")
    );
    assert_unreadable_files_refused("head", &dir);
    assert_eq!(
        run("head", tool_args("head", &p(&dir, "vi.txt"))),
        "Tôi đang làm việc ở đây\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------- tail

#[test]
fn tail_prints_the_end_of_a_file() {
    let dir = awkward_inputs("tail");
    let file = p(&dir, "ten.txt");
    std::fs::write(&file, numbered(10)).unwrap();
    assert_eq!(run("tail", json!({"path": file})), numbered(10));
    assert_eq!(
        run("tail", json!({"path": file, "lines": 2})),
        "line 9\nline 10\n"
    );
    assert_eq!(
        run("tail", json!({"path": file, "lines": 99})),
        numbered(10)
    );
    assert_eq!(run("tail", json!({"path": file, "lines": 0})), "");
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("tail", tool_args("tail", &empty)),
        format!("{empty} is empty")
    );
    assert_unreadable_files_refused("tail", &dir);
    assert_eq!(
        run("tail", tool_args("tail", &p(&dir, "vi.txt"))),
        "Tôi đang làm việc ở đây\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------------ nl

#[test]
fn nl_numbers_every_line() {
    let dir = awkward_inputs("nl");
    let file = p(&dir, "mixed.txt");
    std::fs::write(&file, "first\n\nthird\n").unwrap();
    // Blank lines are numbered too, in six columns plus a TAB.
    assert_eq!(
        run("nl", json!({"path": file})),
        format!("     1\tfirst\n     2\t\n     3\tthird\n")
    );
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("nl", tool_args("nl", &empty)),
        format!("{empty} is empty")
    );
    assert_unreadable_files_refused("nl", &dir);
    assert_eq!(
        run("nl", tool_args("nl", &p(&dir, "vi.txt"))),
        "     1\tTôi đang làm việc ở đây\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------------ wc

#[test]
fn wc_counts_lines_words_bytes_and_chars() {
    let dir = awkward_inputs("wc");
    let file = p(&dir, "two.txt");
    let body = "hello world\nsecond line here\n";
    std::fs::write(&file, body).unwrap();
    assert_eq!(
        run("wc", json!({"path": file})),
        format!(
            "{file}: 2 lines, 5 words, {} bytes, {} chars",
            body.len(),
            body.chars().count()
        )
    );
    let empty = p(&dir, "empty.txt");
    // A counting tool counts: zeroes, not a sentence about emptiness.
    assert_eq!(
        run("wc", tool_args("wc", &empty)),
        format!("{empty}: 0 lines, 0 words, 0 bytes, 0 chars")
    );
    assert_unreadable_files_refused("wc", &dir);
    // Diacritics are one char and two or three bytes each, so chars < bytes:
    // that ratio is what tells the model a file is smaller than it looks.
    let vi = p(&dir, "vi.txt");
    let body = "Tôi đang làm việc ở đây\n";
    assert_eq!(
        run("wc", tool_args("wc", &vi)),
        format!(
            "{vi}: 1 lines, 6 words, {} bytes, {} chars",
            body.len(),
            body.chars().count()
        )
    );
    assert!(
        body.chars().count() < body.len(),
        "the fixture must split bytes from chars"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ----------------------------------------------------------------------- sed

#[test]
fn sed_prints_ranges_and_accepts_the_quiet_flag() {
    let dir = temp_dir("sed-range");
    let file = p(&dir, "twenty.txt");
    std::fs::write(&file, numbered(20)).unwrap();
    let want = "line 10\nline 11\nline 12\n";
    assert_eq!(run("sed", json!({"path": file, "script": "10,12p"})), want);
    // The shell form the model used to reach for keeps working: quiet is the
    // only mode this tool has, so the flag is dropped, not refused.
    assert_eq!(
        run("sed", json!({"path": file, "script": "-n 10,12p"})),
        want
    );
    assert_eq!(
        run("sed", json!({"path": file, "script": "--quiet 10,12p"})),
        want
    );
    assert_eq!(
        run("sed", json!({"path": file, "script": "--silent 10,12p"})),
        want
    );
    // Selecting nothing is an empty answer, not an error.
    assert_eq!(run("sed", json!({"path": file, "script": "/absent/p"})), "");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sed_refuses_substitution_and_in_place_editing() {
    let dir = awkward_inputs("sed-refuse");
    let file = p(&dir, "a.txt");
    std::fs::write(&file, "a\nb\n").unwrap();
    let err = run_err("sed", json!({"path": file, "script": "s/a/b/"}));
    assert!(err.contains("substitution is not supported"), "{err}");
    // A write flag cannot smuggle a write in: refused before anything runs.
    let err = run_err("sed", json!({"path": file, "script": "s/a/b/w out.txt"}));
    assert!(err.contains("substitution is not supported"), "{err}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "a\nb\n",
        "the input is unchanged"
    );
    assert!(!dir.join("out.txt").exists(), "nothing was written");
    for script in ["-i 1p", "-i.bak 1p", "--in-place 1p", "--in-place=.bak 1p"] {
        let err = run_err("sed", json!({"path": file, "script": script}));
        assert!(err.contains("in-place"), "{script}: {err}");
        assert!(err.contains("refused"), "{script}: {err}");
        assert!(err.contains("edit tool"), "{script} points at edit: {err}");
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "a\nb\n",
            "{script} left the file alone"
        );
    }
    // Every other flag is refused too, and refused as a flag.
    let err = run_err("sed", json!({"path": file, "script": "-e 1p"}));
    assert!(err.contains("flags are not supported"), "{err}");
    assert_unreadable_files_refused("sed", &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------- outline

/// A small Rust file whose declarations sit at known line numbers, so the
/// `path:line: text` shape can be asserted exactly.
fn rust_fixture(dir: &Path) -> String {
    let file = p(dir, "engine.rs");
    std::fs::write(
        &file,
        concat!(
            "use std::fmt;\n",                        // 1
            "\n",                                     // 2
            "pub struct Widget {\n",                  // 3
            "    name: String,\n",                    // 4
            "}\n",                                    // 5
            "\n",                                     // 6
            "impl Widget {\n",                        // 7
            "    pub fn new(name: &str) -> Self {\n", // 8
            "        Widget { name: name.into() }\n", // 9
            "    }\n",                                // 10
            "}\n",                                    // 11
            "\n",                                     // 12
            "fn helper() {}\n",                       // 13
        ),
    )
    .unwrap();
    file
}

#[test]
fn outline_lists_declarations_with_line_numbers() {
    let dir = temp_dir("outline-rs");
    let file = rust_fixture(&dir);
    let out = run("outline", json!({"path": file}));
    assert_eq!(out.lines().count(), 4, "four declarations, got:\n{out}");
    assert!(
        out.contains(&format!("{file}:3: pub struct Widget")),
        "{out}"
    );
    assert!(out.contains(&format!("{file}:7: impl Widget")), "{out}");
    assert!(
        out.contains(&format!("{file}:8:     pub fn new(name: &str) -> Self")),
        "{out}"
    );
    assert!(
        out.contains(&format!("{file}:13: fn helper() {{}}")),
        "{out}"
    );
    assert!(!out.contains("use std"), "a use line is not a declaration");
    // Every entry is `path:line: text`, so it can be fed straight to slice.
    for line in out.lines() {
        let rest = line
            .strip_prefix(&format!("{file}:"))
            .unwrap_or_else(|| panic!("entry does not name the file: {line}"));
        let (number, text) = rest
            .split_once(": ")
            .unwrap_or_else(|| panic!("entry is not line: text: {line}"));
        assert!(number.parse::<usize>().is_ok(), "{line}");
        assert!(!text.trim().is_empty(), "{line}");
    }
    // maxLines keeps the first entries and says it truncated.
    let out = run("outline", json!({"path": file, "maxLines": 2}));
    assert_eq!(out.lines().count(), 3, "two entries plus the notice: {out}");
    assert!(out.contains("truncated at 2 outline lines"), "{out}");
    assert!(out.contains("maxLines 0 for all"), "{out}");
    // 0 means all, and a small default does not bite on a small file.
    assert_eq!(
        run("outline", json!({"path": file, "maxLines": 0}))
            .lines()
            .count(),
        4
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn outline_reports_empty_missing_binary_and_directories() {
    let dir = awkward_inputs("outline");
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("outline", tool_args("outline", &empty)),
        format!("no declarations found in {empty}")
    );
    assert_unreadable_files_refused("outline", &dir);
    // A directory is a caller mistake worth naming, not an empty outline.
    let err = run_err("outline", json!({"path": p(&dir, "")}));
    assert!(err.contains("outline:"), "{err}");
    assert!(err.contains("is a directory"), "{err}");
    // Vietnamese reaches the model intact, declaration line and all.
    let vi = p(&dir, "chao.rs");
    std::fs::write(
        &vi,
        "// ghi chu\nfn chao() { println!(\"Tôi đang làm việc ở đây\"); }\n",
    )
    .unwrap();
    let out = run("outline", json!({"path": vi}));
    assert!(out.contains(&format!("{vi}:2: fn chao()")), "{out}");
    assert!(out.contains("Tôi đang làm việc ở đây"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------- slice argument validation

#[test]
fn slice_validation_rejects_nonsense_ranges() {
    let cases: Vec<(&str, Value, &str)> = vec![
        ("slice", json!({"path": "a.txt"}), "must be an array"),
        (
            "slice",
            json!({"path": "a.txt", "ranges": []}),
            "must not be empty",
        ),
        (
            "slice",
            json!({"path": "a.txt", "ranges": ["1-2"]}),
            "must be an object",
        ),
        (
            "slice",
            json!({"path": "a.txt", "ranges": [{"end": 2}]}),
            "start must be an integer",
        ),
        (
            "slice",
            json!({"path": "a.txt", "ranges": [{"start": 5, "end": 2}]}),
            "end must be at or after start",
        ),
        (
            "slice",
            json!({"path": "a.txt", "ranges": [{"start": 0}]}),
            "start must be an integer",
        ),
        (
            "slice",
            json!({"path": "a.txt", "ranges": [{"start": 1, "stop": 2}]}),
            "unknown field",
        ),
        (
            "head",
            json!({"path": "a.txt", "lines": -1}),
            "non-negative integer",
        ),
        (
            "head",
            json!({"path": "a.txt", "lines": 1.5}),
            "non-negative integer",
        ),
        (
            "outline",
            json!({"path": "a.txt", "maxLines": -2}),
            "non-negative integer",
        ),
        (
            "outline",
            json!({"path": "a.txt", "maxLines": 2.5}),
            "non-negative integer",
        ),
    ];
    for (name, args, needle) in cases {
        let err = validate(name, &args).expect_err(&format!("{name} {args}"));
        assert!(err.contains(name), "{name}: {err:?} must name the tool");
        assert!(
            err.contains(needle),
            "{name}: {err:?} should mention {needle:?}"
        );
        // execute validates too, so no caller can skip it.
        assert!(execute(name, &args).is_err(), "{name} execute must reject");
    }
    // Well-formed calls pass: closed and open ranges, zero counts.
    assert!(validate(
        "slice",
        &json!({"path": "a", "ranges": [{"start": 1}, {"start": 2, "end": 4}]})
    )
    .is_ok());
    assert!(validate("head", &json!({"path": "a", "lines": 0})).is_ok());
    assert!(validate("tail", &json!({"path": "a", "lines": 7})).is_ok());
    assert!(validate("nl", &json!({"path": "a"})).is_ok());
    assert!(validate("wc", &json!({"path": "a"})).is_ok());
    assert!(validate("sed", &json!({"path": "a", "script": "1p"})).is_ok());
    assert!(validate("outline", &json!({"path": "a", "maxLines": 0})).is_ok());
}

/// A model that sends `null` for `path` or `cwd` must land in the session's
/// directory, never in the process-wide current directory: a session confined
/// to one folder cannot be steered elsewhere by a field emitted for "not set".
#[test]
fn null_path_or_cwd_still_uses_the_session_directory() {
    let dir = temp_dir("null-cwd");
    std::fs::write(dir.join("marker.txt"), "needle here\n").unwrap();
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let here = dir.file_name().unwrap().to_string_lossy().into_owned();
    // ls lists the session directory, not wherever the test binary runs.
    let out = execute_in("ls", &json!({"path": null}), &dir).expect("ls runs");
    assert!(out.contains("sub/"), "{out}");
    assert!(out.contains("marker.txt"), "{out}");
    assert!(out.contains("[2 entries"), "{out}");
    // grep and glob default to it as well.
    let out =
        execute_in("grep", &json!({"pattern": "needle", "path": null}), &dir).expect("grep runs");
    assert!(out.contains("marker.txt"), "{out}");
    let out =
        execute_in("glob", &json!({"pattern": "*.txt", "path": null}), &dir).expect("glob runs");
    assert!(out.contains("marker.txt"), "{out}");
    // bash with a null cwd runs there: ask the shell what directory it is in.
    #[cfg(windows)]
    let cmd = "cd";
    #[cfg(not(windows))]
    let cmd = "pwd";
    let out = execute_in("bash", &json!({"command": cmd, "cwd": null}), &dir).expect("bash runs");
    assert!(out.contains(&here), "{cmd} should print {here}: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A model that sends `null` for an optional field means "not given", which is
/// how the tool bodies already read it; a required field still refuses it.
#[test]
fn null_for_an_optional_argument_counts_as_absent() {
    let dir = temp_dir("null-optional");
    let file = p(&dir, "ten.txt");
    std::fs::write(&file, numbered(10)).unwrap();
    // head and tail fall back to their default of 10 lines.
    assert_eq!(
        run("head", json!({"path": file, "lines": null})),
        numbered(10)
    );
    assert_eq!(
        run("tail", json!({"path": file, "lines": null})),
        numbered(10)
    );
    // outline falls back to its default cap; a text file has no declarations.
    assert_eq!(
        run("outline", json!({"path": file, "maxLines": null})),
        format!("no declarations found in {file}")
    );
    // An `end: null` in a range runs to the end of the file.
    let out = run(
        "slice",
        json!({"path": file, "ranges": [{"start": 9, "end": null}]}),
    );
    assert_eq!(
        out,
        format!("==> {file}:9-10 (of 10) <==\n9: line 9\n10: line 10\n")
    );
    // Every optional argument across the tool set takes it.
    for (name, args) in [
        ("head", json!({"path": file, "lines": null})),
        ("tail", json!({"path": file, "lines": null})),
        ("outline", json!({"path": file, "maxLines": null})),
        (
            "slice",
            json!({"path": file, "ranges": [{"start": 1, "end": null}]}),
        ),
        ("ls", json!({"path": null})),
        (
            "grep",
            json!({"pattern": "x", "path": null, "glob": null, "ignoreCase": null,
                   "outputMode": null, "hidden": null}),
        ),
        (
            "glob",
            json!({"pattern": "*", "path": null, "hidden": null}),
        ),
        (
            "bash",
            json!({"command": "echo x", "cwd": null, "timeoutMs": null}),
        ),
    ] {
        assert!(validate(name, &args).is_ok(), "{name} {args}");
    }
    // A required argument gets no such courtesy.
    for (name, args, needle) in [
        ("read", json!({"path": null}), "must be a string"),
        (
            "slice",
            json!({"path": file, "ranges": null}),
            "must be an array",
        ),
        (
            "slice",
            json!({"path": file, "ranges": [{"start": null}]}),
            "start must be an integer",
        ),
        (
            "sed",
            json!({"path": file, "script": null}),
            "must be a string",
        ),
        ("todo", json!({"todos": null}), "must be an array"),
    ] {
        let err = validate(name, &args).expect_err(&format!("{name} {args}"));
        assert!(
            err.contains(needle),
            "{name}: {err:?} should mention {needle:?}"
        );
        assert!(execute(name, &args).is_err(), "{name} execute must reject");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
