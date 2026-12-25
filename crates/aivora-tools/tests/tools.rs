//! Independent behavior tests for the model-facing tools, exercised
//! through the public `execute` / `validate` / `definitions` surface.

use aivora_tools::{definitions, execute, execute_in, execute_in_cancel, validate, TOOL_NAMES};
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

// ---------------------------------------------------------------- definitions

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

// ----------------------------------------------------------------- validation

#[test]
fn validation_rejects_malformed_calls() {
    let cases: Vec<(&str, Value, &str)> = vec![
        ("nope", json!({}), "unknown tool"),
        (
            "read_file",
            json!("not an object"),
            "expected a JSON object",
        ),
        ("read_file", json!({}), "missing required argument"),
        ("read_file", json!({"path": 42}), "must be a string"),
        ("read_file", json!({"path": "  "}), "must not be empty"),
        (
            "read_file",
            json!({"path": "a.rs", "offset": 3}),
            "unknown argument",
        ),
        (
            "write_file",
            json!({"path": "a.rs"}),
            "missing required argument",
        ),
        (
            "edit_file",
            json!({"path": "a", "oldText": "x"}),
            "missing required argument",
        ),
        (
            "edit_file",
            json!({"path": "a", "oldText": "x", "old_text": "y", "newText": "z"}),
            "only one of",
        ),
        (
            "shell",
            json!({"command": "ls", "timeoutMs": 0}),
            "at least 1",
        ),
        (
            "shell",
            json!({"command": "ls", "timeoutMs": "soon"}),
            "positive integer",
        ),
        (
            "search_text",
            json!({"pattern": "x", "outputMode": "everything"}),
            "outputMode",
        ),
        (
            "search_text",
            json!({"pattern": "x", "hidden": "yes"}),
            "must be a boolean",
        ),
        (
            "update_todos",
            json!({"todos": [{"content": "x", "status": "doing"}]}),
            "status",
        ),
        (
            "update_todos",
            json!({"todos": [{"content": "", "status": "pending"}]}),
            "content",
        ),
        (
            "update_todos",
            json!({"todos": "later"}),
            "must be an array",
        ),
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
    assert!(validate("write_file", &json!({"path": "a", "content": ""})).is_ok());
    assert!(validate(
        "edit_file",
        &json!({"path": "a", "old_text": "x", "new_text": ""})
    )
    .is_ok());
    assert!(validate("list_dir", &json!({})).is_ok());
    assert!(validate("shell", &json!({"command": "ls", "timeoutMs": 5000})).is_ok());
}

// ----------------------------------------------------------------- write_file

#[test]
fn write_file_creates_parents_and_reports_create_vs_overwrite() {
    let dir = temp_dir("write_file");
    let file = p(&dir, "deep/nested/hello.txt");
    let out = run("write_file", json!({"path": file, "content": "hello"}));
    assert!(out.contains("created"), "{out}");
    assert!(out.contains("5 bytes"), "{out}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
    let out = run(
        "write_file",
        json!({"path": file, "content": "hello world"}),
    );
    assert!(out.contains("overwrote"), "{out}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello world");
    // Writing onto a directory is an error, not a panic.
    let err = run_err(
        "write_file",
        json!({"path": p(&dir, "deep"), "content": "x"}),
    );
    assert!(err.contains("directory"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------ read_file

#[test]
fn read_file_basics_empty_binary_missing() {
    let dir = temp_dir("read_file");
    std::fs::write(dir.join("a.txt"), "line one\nline two\n").unwrap();
    assert_eq!(
        run("read_file", json!({"path": p(&dir, "a.txt")})),
        "line one\nline two\n"
    );
    std::fs::write(dir.join("empty.txt"), "").unwrap();
    assert!(run("read_file", json!({"path": p(&dir, "empty.txt")})).contains("empty"));
    std::fs::write(dir.join("bin.dat"), [0x7f, b'E', b'L', b'F', 0, 1, 2]).unwrap();
    assert!(run_err("read_file", json!({"path": p(&dir, "bin.dat")})).contains("binary"));
    assert!(
        run_err("read_file", json!({"path": p(&dir, "missing.txt")}))
            .contains("read_file: cannot read"),
        "the error names the tool that failed"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_file_truncation_is_announced_with_counts() {
    let dir = temp_dir("read_file-trunc");
    let body: String = (1..=3000).map(|i| format!("line {i}\n")).collect();
    std::fs::write(dir.join("big.txt"), &body).unwrap();
    let out = run("read_file", json!({"path": p(&dir, "big.txt")}));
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

// ------------------------------------------------------------------ edit_file

#[test]
fn edit_file_exact_match_reports_line() {
    let dir = temp_dir("edit_file-exact");
    let file = p(&dir, "a.rs");
    std::fs::write(&file, "fn a() {}\nfn b() {}\nfn c() {}\n").unwrap();
    let out = run(
        "edit_file",
        json!({"path": file, "oldText": "fn b() {}", "newText": "fn b() { todo!() }"}),
    );
    assert!(out.contains("exact match at line 2"), "{out}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "fn a() {}\nfn b() { todo!() }\nfn c() {}\n"
    );
    // Empty newText deletes.
    let out = run(
        "edit_file",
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
fn edit_file_refuses_ambiguous_and_missing_and_identical() {
    let dir = temp_dir("edit_file-refuse");
    let file = p(&dir, "a.txt");
    std::fs::write(&file, "same\nsame\nsame\n").unwrap();
    let err = run_err(
        "edit_file",
        json!({"path": file, "oldText": "same", "newText": "diff"}),
    );
    assert!(err.contains("matches 3 times"), "{err}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "same\nsame\nsame\n",
        "unchanged"
    );
    let err = run_err(
        "edit_file",
        json!({"path": file, "oldText": "absent", "newText": "x"}),
    );
    assert!(err.contains("not found"), "{err}");
    let err = run_err(
        "edit_file",
        json!({"path": file, "oldText": "same", "newText": "same"}),
    );
    assert!(err.contains("identical"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edit_file_whitespace_normalized_fallback() {
    let dir = temp_dir("edit_file-fuzzy");
    let file = p(&dir, "a.rs");
    std::fs::write(&file, "fn main() {\n        println!(\"hi\");\n}\n").unwrap();
    // Model copied with wrong indentation/spacing: still lands.
    let out = run(
        "edit_file",
        json!({"path": file, "oldText": "println!(\"hi\");", "newText": "    println!(\"bye\");"}),
    );
    assert!(out.contains("whitespace-normalized"), "{out}");
    assert!(std::fs::read_to_string(&file).unwrap().contains("bye"));
    // Ambiguous after normalization is refused with line numbers.
    std::fs::write(&file, "a();\n  b();\na();\n\tb();\n").unwrap();
    let err = run_err(
        "edit_file",
        json!({"path": file, "oldText": "a();\nb();", "newText": "y();"}),
    );
    assert!(err.contains("whitespace normalization"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

// --------------------------------------------------- search_text / find_files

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
fn search_text_content_mode_skips_hidden_ignored_binary() {
    let dir = sample_tree("search_text");
    let out = run(
        "search_text",
        json!({"pattern": "TODO", "path": p(&dir, "")}),
    );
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
fn search_text_modes_case_glob_filter_and_hidden_flag() {
    let dir = sample_tree("search_text-modes");
    let root = p(&dir, "");
    let out = run(
        "search_text",
        json!({"pattern": "todo", "path": root, "ignoreCase": true,
                                 "outputMode": "files"}),
    );
    assert!(out.contains("src/nested/lib.rs"), "{out}");
    assert!(out.contains("matches in"), "{out}");
    let out = run(
        "search_text",
        json!({"pattern": "TODO", "path": root, "outputMode": "count"}),
    );
    assert!(out.contains("src/main.rs:1"), "{out}");
    let out = run(
        "search_text",
        json!({"pattern": "TODO", "path": root, "glob": "*.md"}),
    );
    assert!(out.contains("README.md"), "{out}");
    assert!(!out.contains("main.rs"), "glob filter: {out}");
    let out = run(
        "search_text",
        json!({"pattern": "TODO", "path": root, "hidden": true}),
    );
    assert!(
        out.contains(".hidden.txt"),
        "hidden=true includes dotfiles: {out}"
    );
    // Single file path, no matches, bad regex, missing path.
    let out = run(
        "search_text",
        json!({"pattern": "main", "path": p(&dir, "src/main.rs")}),
    );
    assert!(out.contains(":1:"), "{out}");
    let out = run(
        "search_text",
        json!({"pattern": "zzz-absent", "path": root}),
    );
    assert!(out.contains("no matches"), "{out}");
    assert!(
        run_err("search_text", json!({"pattern": "(", "path": root})).contains("invalid regex")
    );
    assert!(run_err(
        "search_text",
        json!({"pattern": "x", "path": p(&dir, "nope")})
    )
    .contains("does not exist"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn find_files_patterns_depth_and_hidden() {
    let dir = sample_tree("find_files");
    let root = p(&dir, "");
    let out = run("find_files", json!({"pattern": "**/*.rs", "path": root}));
    assert!(out.contains("src/main.rs"), "{out}");
    assert!(out.contains("src/nested/lib.rs"), "{out}");
    assert!(out.contains("[2 paths]"), "{out}");
    // Bare pattern matches the file name at any depth.
    let out = run("find_files", json!({"pattern": "*.md", "path": root}));
    assert!(out.contains("README.md"), "{out}");
    // Directories carry a trailing slash.
    let out = run("find_files", json!({"pattern": "src/*", "path": root}));
    assert!(out.contains("src/nested/"), "{out}");
    assert!(out.contains("src/main.rs"), "{out}");
    // Hidden and gitignored are skipped by default.
    let out = run("find_files", json!({"pattern": "**/*.txt", "path": root}));
    assert!(!out.contains(".hidden"), "{out}");
    let out = run("find_files", json!({"pattern": "*.log", "path": root}));
    assert!(out.contains("no paths match"), "gitignored: {out}");
    let out = run(
        "find_files",
        json!({"pattern": "**/*.txt", "path": root, "hidden": true}),
    );
    assert!(out.contains(".hidden.txt"), "{out}");
    assert!(run_err(
        "find_files",
        json!({"pattern": "*", "path": p(&dir, "README.md")})
    )
    .contains("not a directory"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn list_dir_dirs_first_with_sizes() {
    let dir = temp_dir("list_dir");
    std::fs::create_dir_all(dir.join("zeta")).unwrap();
    std::fs::create_dir_all(dir.join("alpha")).unwrap();
    std::fs::write(dir.join("b.txt"), "12345").unwrap();
    std::fs::write(dir.join("a.txt"), "x").unwrap();
    let out = run("list_dir", json!({"path": p(&dir, "")}));
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], "alpha/");
    assert_eq!(lines[1], "zeta/");
    assert_eq!(lines[2], "a.txt (1 bytes)");
    assert_eq!(lines[3], "b.txt (5 bytes)");
    assert!(out.contains("[4 entries"), "{out}");
    // A file path and an empty dir and a missing path.
    assert!(run("list_dir", json!({"path": p(&dir, "a.txt")})).contains("file"));
    std::fs::create_dir_all(dir.join("empty")).unwrap();
    assert!(run("list_dir", json!({"path": p(&dir, "empty")})).contains("empty"));
    assert!(run_err("list_dir", json!({"path": p(&dir, "nope")})).contains("does not exist"));
    let _ = std::fs::remove_dir_all(&dir);
}

// --------------------------------------------------------------- update_todos

#[test]
fn update_todos_echoes_plan_with_marks() {
    let out = run(
        "update_todos",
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
    assert!(run("update_todos", json!({"todos": []})).contains("cleared"));
}

// ---------------------------------------------------------------------- shell

#[test]
fn shell_output_and_exit_code() {
    let out = run("shell", json!({"command": "echo hello-aivora"}));
    assert!(out.contains("hello-aivora"), "{out}");
    assert!(out.contains("[exit 0]"), "{out}");
    // Non-zero exit is reported in-band, not as a tool error.
    let out = run("shell", json!({"command": "exit 3"}));
    assert!(out.contains("[exit 3]"), "{out}");
}

#[test]
fn shell_cwd_argument() {
    let dir = temp_dir("shell-cwd");
    std::fs::write(dir.join("marker.txt"), "x").unwrap();
    #[cfg(windows)]
    let cmd = "Get-ChildItem -Name";
    #[cfg(not(windows))]
    let cmd = "ls";
    let out = run("shell", json!({"command": cmd, "cwd": p(&dir, "")}));
    assert!(out.contains("marker.txt"), "{out}");
    let err = run_err(
        "shell",
        json!({"command": "echo x", "cwd": p(&dir, "nope")}),
    );
    assert!(err.contains("cwd"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The id of the job a timed-out `shell` call reported: the notice names it.
fn job_id(shell_result: &str) -> u64 {
    let rest = shell_result
        .split("still running as job ")
        .nth(1)
        .unwrap_or_else(|| panic!("no job in: {shell_result}"));
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits
        .parse()
        .unwrap_or_else(|_| panic!("no id in: {shell_result}"))
}

/// A command that outlives its timeout is not killed any more: it keeps running
/// as a job, and the result says so, quickly, instead of waiting it out.
#[test]
fn shell_timeout_leaves_the_command_running_as_a_job() {
    #[cfg(windows)]
    let cmd = "ping -n 6 127.0.0.1 > $null";
    #[cfg(not(windows))]
    let cmd = "sh -c 'sleep 5'";
    let started = std::time::Instant::now();
    let out = run("shell", json!({"command": cmd, "timeoutMs": 150}));
    assert!(out.contains("still running as job"), "{out}");
    assert!(!out.contains("[exit"), "nothing exited: {out}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "must not wait it out"
    );
    // And it is a job the session can end, so the test leaves nothing running.
    let id = job_id(&out);
    let stopped = run("job_stop", json!({"id": id}));
    assert!(stopped.contains("stopped"), "{stopped}");
}

#[test]
fn shell_scrubs_api_key_env_but_passes_others() {
    std::env::set_var("AIVORA_TEST_API_KEY", "sekrit-value-123");
    std::env::set_var("AIVORA_TEST_PLAIN", "visible-value-456");
    #[cfg(windows)]
    let cmd = "echo \"[$env:AIVORA_TEST_API_KEY] [$env:AIVORA_TEST_PLAIN]\"";
    #[cfg(not(windows))]
    let cmd = "echo \"[$AIVORA_TEST_API_KEY] [$AIVORA_TEST_PLAIN]\"";
    let out = run("shell", json!({"command": cmd}));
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
fn shell_large_output_tail_truncation_announced() {
    #[cfg(windows)]
    let cmd = "1..8000 | ForEach-Object { 'abcdefghij' }";
    #[cfg(not(windows))]
    let cmd = "yes abcdefghij | head -n 8000";
    let out = run("shell", json!({"command": cmd}));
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
            "read_file"
                | "search_text"
                | "find_files"
                | "list_dir"
                | "read_lines"
                | "read_start"
                | "read_end"
                | "read_numbered"
                | "count_file"
                | "list_symbols"
                | "file_info"
                | "compare_files"
                | "sort_lines"
                | "unique_lines"
                | "select_columns"
                | "translate_chars"
                | "query_json"
                | "process_fields"
                | "convert_encoding"
                | "path_file_name"
                | "path_dir_name"
                | "resolve_path"
                | "dir_size"
                | "find_program"
                | "hash_file"
                // Reading a job changes nothing; stopping one ends a process.
                | "job_output"
                | "job_list"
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

/// The twenty-five readers may run beside each other; the four tools with a side
/// effect may not, so a write never races a read that was meant to see it.
#[test]
fn the_read_only_group_runs_beside_itself_and_the_rest_run_alone() {
    use aivora_tools::{execution_mode, ExecutionMode};
    for name in [
        "read_file",
        "search_text",
        "find_files",
        "list_dir",
        "read_lines",
        "read_start",
        "read_end",
        "read_numbered",
        "count_file",
        "list_symbols",
        "file_info",
        "compare_files",
        "sort_lines",
        "unique_lines",
        "select_columns",
        "translate_chars",
        "query_json",
        "process_fields",
        "convert_encoding",
        "path_file_name",
        "path_dir_name",
        "resolve_path",
        "dir_size",
        "find_program",
        "hash_file",
    ] {
        assert_eq!(
            execution_mode(name),
            Some(ExecutionMode::Parallel),
            "{name} only reads"
        );
    }
    for name in ["write_file", "edit_file", "shell", "update_todos"] {
        assert_eq!(
            execution_mode(name),
            Some(ExecutionMode::Sequential),
            "{name} has a side effect"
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

// -------------------------------------------------- the renamed tool registry

/// The registry, read off `definitions()`: exactly the twenty-nine names this
/// build offers, in the order they are sent, and not one of the retired
/// spellings among them.
#[test]
fn the_advertised_set_is_exactly_the_registered_names() {
    const NEW: [&str; 38] = [
        "read_file",
        "write_file",
        "edit_file",
        "shell",
        "job_output",
        "job_list",
        "job_stop",
        "search_text",
        "find_files",
        "list_dir",
        "update_todos",
        "read_lines",
        "read_start",
        "read_end",
        "read_numbered",
        "count_file",
        "list_symbols",
        "file_info",
        "compare_files",
        "sort_lines",
        "unique_lines",
        "select_columns",
        "translate_chars",
        "query_json",
        "process_fields",
        "convert_encoding",
        "path_file_name",
        "path_dir_name",
        "resolve_path",
        "dir_size",
        "find_program",
        "hash_file",
        "make_dir",
        "delete_path",
        "copy_path",
        "move_path",
        "stamp_path",
        "write_many_files",
    ];
    assert_eq!(TOOL_NAMES, NEW, "the names the model is offered");
    let defs = definitions();
    assert_eq!(defs.len(), NEW.len());
    let advertised: Vec<&str> = defs
        .iter()
        .filter_map(|def| def["function"]["name"].as_str())
        .collect();
    assert_eq!(advertised, NEW.to_vec(), "advertised in TOOL_NAMES order");
    // The names this build renamed away from, and the tool it deleted, are not
    // on offer: an alias is for stored history, never for the model.
    for retired in [
        "read", "write", "edit", "bash", "grep", "glob", "ls", "todo", "sed", "slice", "head",
        "tail", "nl", "wc", "outline",
    ] {
        assert!(!advertised.contains(&retired), "{retired} must not be sent");
    }
    // Every advertised tool carries a schema a strict provider accepts and the
    // model has something to choose by.
    for def in &defs {
        let name = def["function"]["name"].as_str().expect("a name");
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
    // An invented name is still refused, and a key a tool does not take is
    // refused rather than ignored.
    assert!(validate("mystery_tool", &json!({}))
        .unwrap_err()
        .contains("unknown tool"));
    let err = validate("read_start", &json!({"path": "a.txt", "count": 3})).unwrap_err();
    assert!(err.contains("unknown argument"), "{err}");
    assert!(err.contains("count"), "names the key: {err}");
}

/// The eight tools that shipped before the rename still answer to their old
/// spelling — saved session history and old transcripts call them that way — and
/// answer byte for byte like the name they stand for.
#[test]
fn the_eight_old_names_are_aliases_of_their_new_name() {
    let pairs = [
        ("read", "read_file"),
        ("write", "write_file"),
        ("edit", "edit_file"),
        ("bash", "shell"),
        ("grep", "search_text"),
        ("glob", "find_files"),
        ("ls", "list_dir"),
        ("todo", "update_todos"),
    ];
    // validate: the same verdict and the same error text from either door, so a
    // model cannot learn the difference between an alias and its name. `path`
    // is wrong for all eight — a non-string where a path is wanted, or a key
    // the tool does not take.
    for (old, new) in pairs {
        assert_eq!(
            validate(old, &json!({"path": 7})).unwrap_err(),
            validate(new, &json!({"path": 7})).unwrap_err(),
            "{old} and {new} must refuse a call the same way"
        );
    }
    let dir = temp_dir("aliases");
    let note = p(&dir, "note.txt");
    std::fs::write(&note, "alpha\nbeta\n").unwrap();

    // read_file: the same bytes out of the same file.
    let by_new = run("read_file", json!({"path": note}));
    assert_eq!(run("read", json!({"path": note})), by_new, "read");

    // write_file: the same report and the same file on disk.
    let written = p(&dir, "written.txt");
    let args = json!({"path": written, "content": "same body"});
    let by_new = run("write_file", args.clone());
    std::fs::remove_file(&written).unwrap();
    assert_eq!(run("write", args), by_new, "write");
    assert_eq!(std::fs::read_to_string(&written).unwrap(), "same body");

    // edit_file: the same report over the same edit.
    let edited = p(&dir, "edited.txt");
    let args = json!({"path": edited, "oldText": "alpha", "newText": "gamma"});
    std::fs::write(&edited, "alpha\nbeta\n").unwrap();
    let by_new = run("edit_file", args.clone());
    std::fs::write(&edited, "alpha\nbeta\n").unwrap();
    assert_eq!(run("edit", args), by_new, "edit");
    assert_eq!(std::fs::read_to_string(&edited).unwrap(), "gamma\nbeta\n");

    // shell: the same command, the same output.
    let args = json!({"command": "echo alias-parity"});
    let by_new = run("shell", args.clone());
    assert!(by_new.contains("alias-parity"), "{by_new}");
    assert_eq!(run("bash", args), by_new, "bash");

    // search_text, find_files, list_dir: the same matches and the same listing.
    let root = p(&dir, "");
    let by_new = run("search_text", json!({"pattern": "alpha", "path": root}));
    assert!(by_new.contains("note.txt:1:"), "{by_new}");
    assert_eq!(
        run("grep", json!({"pattern": "alpha", "path": root})),
        by_new,
        "grep"
    );
    let by_new = run("find_files", json!({"pattern": "*.txt", "path": root}));
    assert!(by_new.contains("note.txt"), "{by_new}");
    assert_eq!(
        run("glob", json!({"pattern": "*.txt", "path": root})),
        by_new,
        "glob"
    );
    let by_new = run("list_dir", json!({"path": root}));
    assert_eq!(run("ls", json!({"path": root})), by_new, "ls");

    // update_todos: the same echo of the same plan.
    let plan = json!({"todos": [
        {"content": "one", "status": "completed"},
        {"content": "two", "status": "pending"}
    ]});
    let by_new = run("update_todos", plan.clone());
    assert!(by_new.contains("[x] one"), "{by_new}");
    assert_eq!(run("todo", plan), by_new, "todo");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The six readers kept their pre-rename spellings only until release, and `sed`
/// is gone altogether: each is refused by name, runs nothing, and is not given a
/// read-only execution mode by accident.
#[test]
fn the_retired_names_and_sed_are_unknown_tools() {
    use aivora_tools::{execution_mode, ExecutionMode};

    for name in ["slice", "head", "tail", "nl", "wc", "outline", "sed"] {
        let err = validate(name, &json!({"path": "a.txt"})).unwrap_err();
        assert_eq!(err, format!("unknown tool: {name}"), "{name}");
        assert!(execute(name, &json!({"path": "a.txt"})).is_err(), "{name}");
        assert_eq!(
            execution_mode(name),
            Some(ExecutionMode::Sequential),
            "{name} is unknown, so it runs alone"
        );
        assert!(!TOOL_NAMES.contains(&name), "{name} must not be offered");
    }
}

// -------------------------------------------------------- the new tool bodies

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

/// The smallest call a tool accepts for `path`; `read_lines` needs a range, so
/// the shared awkward-input checks go through here.
fn tool_args(name: &str, path: &str) -> Value {
    match name {
        "read_lines" => json!({"path": path, "ranges": [{"start": 1, "end": 2}]}),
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

// ----------------------------------------------------------------- read_lines

#[test]
fn read_lines_reads_a_middle_range_that_read_file_cannot_reach() {
    let dir = temp_dir("read_lines-middle");
    let body: String = (1..=3000)
        .map(|i| match i {
            2505 => "marker line 2505\n".to_string(),
            _ => format!("line {i}\n"),
        })
        .collect();
    let file = p(&dir, "big.txt");
    std::fs::write(&file, &body).unwrap();
    // read_file keeps the head only: line 2505 is past what it shows.
    let read_out = run("read_file", json!({"path": file}));
    assert!(
        read_out.contains("[truncated:"),
        "read_file announces the cut"
    );
    assert!(read_out.contains("of 3000 lines"), "{read_out:?}");
    assert!(
        !read_out.contains("line 2505"),
        "read_file never reaches the middle of the file"
    );
    // read_lines is the way to that middle: exact lines, exact numbers.
    let out = run(
        "read_lines",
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
fn read_lines_prints_two_ranges_with_a_blank_line_between() {
    let dir = temp_dir("read_lines-two");
    let file = p(&dir, "five.txt");
    std::fs::write(&file, "one\ntwo\nthree\nfour\nfive\n").unwrap();
    let out = run(
        "read_lines",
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
fn read_lines_clamps_ranges_at_the_end_of_the_file() {
    let dir = temp_dir("read_lines-clamp");
    let file = p(&dir, "three.txt");
    std::fs::write(&file, "a\nb\nc\n").unwrap();
    // An end past the last line stops at the last line.
    let out = run(
        "read_lines",
        json!({"path": file, "ranges": [{"start": 2, "end": 99}]}),
    );
    assert_eq!(out, format!("==> {file}:2-3 (of 3) <==\n2: b\n3: c\n"));
    // A start past the last line prints the header and says so.
    let out = run(
        "read_lines",
        json!({"path": file, "ranges": [{"start": 9, "end": 20}]}),
    );
    assert_eq!(out, format!("==> {file}:9-9 (of 3, past EOF) <==\n"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn read_lines_reports_empty_missing_binary_and_keeps_vietnamese() {
    let dir = awkward_inputs("read_lines");
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("read_lines", tool_args("read_lines", &empty)),
        format!("{empty} is empty")
    );
    assert_unreadable_files_refused("read_lines", &dir);
    let vi = p(&dir, "vi.txt");
    let out = run("read_lines", json!({"path": vi, "ranges": [{"start": 1}]}));
    assert_eq!(
        out,
        format!("==> {vi}:1-1 (of 1) <==\n1: Tôi đang làm việc ở đây\n")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ----------------------------------------------------------------- read_start

#[test]
fn read_start_prints_the_top_of_a_file() {
    let dir = awkward_inputs("read_start");
    let file = p(&dir, "ten.txt");
    std::fs::write(&file, numbered(10)).unwrap();
    // Default is 10 lines, and a short file comes back whole.
    assert_eq!(run("read_start", json!({"path": file})), numbered(10));
    assert_eq!(
        run("read_start", json!({"path": file, "lines": 3})),
        numbered(3)
    );
    // More lines than the file holds is the file, not a notice.
    assert_eq!(
        run("read_start", json!({"path": file, "lines": 99})),
        numbered(10)
    );
    // Zero lines is an empty answer, not an error.
    assert_eq!(run("read_start", json!({"path": file, "lines": 0})), "");
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("read_start", tool_args("read_start", &empty)),
        format!("{empty} is empty")
    );
    assert_unreadable_files_refused("read_start", &dir);
    assert_eq!(
        run("read_start", tool_args("read_start", &p(&dir, "vi.txt"))),
        "Tôi đang làm việc ở đây\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------- read_end

#[test]
fn read_end_prints_the_end_of_a_file() {
    let dir = awkward_inputs("read_end");
    let file = p(&dir, "ten.txt");
    std::fs::write(&file, numbered(10)).unwrap();
    assert_eq!(run("read_end", json!({"path": file})), numbered(10));
    assert_eq!(
        run("read_end", json!({"path": file, "lines": 2})),
        "line 9\nline 10\n"
    );
    assert_eq!(
        run("read_end", json!({"path": file, "lines": 99})),
        numbered(10)
    );
    assert_eq!(run("read_end", json!({"path": file, "lines": 0})), "");
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("read_end", tool_args("read_end", &empty)),
        format!("{empty} is empty")
    );
    assert_unreadable_files_refused("read_end", &dir);
    assert_eq!(
        run("read_end", tool_args("read_end", &p(&dir, "vi.txt"))),
        "Tôi đang làm việc ở đây\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// -------------------------------------------------------------- read_numbered

#[test]
fn read_numbered_numbers_every_line() {
    let dir = awkward_inputs("read_numbered");
    let file = p(&dir, "mixed.txt");
    std::fs::write(&file, "first\n\nthird\n").unwrap();
    // Blank lines are numbered too, in six columns plus a TAB.
    assert_eq!(
        run("read_numbered", json!({"path": file})),
        "     1\tfirst\n     2\t\n     3\tthird\n"
    );
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("read_numbered", tool_args("read_numbered", &empty)),
        format!("{empty} is empty")
    );
    assert_unreadable_files_refused("read_numbered", &dir);
    assert_eq!(
        run(
            "read_numbered",
            tool_args("read_numbered", &p(&dir, "vi.txt"))
        ),
        "     1\tTôi đang làm việc ở đây\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ----------------------------------------------------------------- count_file

#[test]
fn count_file_counts_lines_words_bytes_and_chars() {
    let dir = awkward_inputs("count_file");
    let file = p(&dir, "two.txt");
    let body = "hello world\nsecond line here\n";
    std::fs::write(&file, body).unwrap();
    assert_eq!(
        run("count_file", json!({"path": file})),
        format!(
            "{file}: 2 lines, 5 words, {} bytes, {} chars",
            body.len(),
            body.chars().count()
        )
    );
    let empty = p(&dir, "empty.txt");
    // A counting tool counts: zeroes, not a sentence about emptiness.
    assert_eq!(
        run("count_file", tool_args("count_file", &empty)),
        format!("{empty}: 0 lines, 0 words, 0 bytes, 0 chars")
    );
    assert_unreadable_files_refused("count_file", &dir);
    // Diacritics are one char and two or three bytes each, so chars < bytes:
    // that ratio is what tells the model a file is smaller than it looks.
    let vi = p(&dir, "vi.txt");
    let body = "Tôi đang làm việc ở đây\n";
    assert_eq!(
        run("count_file", tool_args("count_file", &vi)),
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

// --------------------------------------------------------------- list_symbols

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
fn list_symbols_lists_declarations_with_line_numbers() {
    let dir = temp_dir("list_symbols-rs");
    let file = rust_fixture(&dir);
    let out = run("list_symbols", json!({"path": file}));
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
    // Every entry is `path:line: text`, so it can be fed straight to read_lines.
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
    let out = run("list_symbols", json!({"path": file, "maxLines": 2}));
    assert_eq!(out.lines().count(), 3, "two entries plus the notice: {out}");
    assert!(out.contains("truncated at 2 lines"), "{out}");
    assert!(out.contains("maxLines 0 for all"), "{out}");
    // 0 means all, and a small default does not bite on a small file.
    assert_eq!(
        run("list_symbols", json!({"path": file, "maxLines": 0}))
            .lines()
            .count(),
        4
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn list_symbols_reports_empty_missing_binary_and_directories() {
    let dir = awkward_inputs("list_symbols");
    let empty = p(&dir, "empty.txt");
    assert_eq!(
        run("list_symbols", tool_args("list_symbols", &empty)),
        format!("no declarations found in {empty}")
    );
    assert_unreadable_files_refused("list_symbols", &dir);
    // A directory is a caller mistake worth naming, not an empty list.
    let err = run_err("list_symbols", json!({"path": p(&dir, "")}));
    assert!(err.contains("list_symbols:"), "{err}");
    assert!(err.contains("is a directory"), "{err}");
    // Vietnamese reaches the model intact, declaration line and all.
    let vi = p(&dir, "chao.rs");
    std::fs::write(
        &vi,
        "// ghi chu\nfn chao() { println!(\"Tôi đang làm việc ở đây\"); }\n",
    )
    .unwrap();
    let out = run("list_symbols", json!({"path": vi}));
    assert!(out.contains(&format!("{vi}:2: fn chao()")), "{out}");
    assert!(out.contains("Tôi đang làm việc ở đây"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

// --------------------------------------------- read_lines argument validation

#[test]
fn read_lines_validation_rejects_nonsense_ranges() {
    let cases: Vec<(&str, Value, &str)> = vec![
        ("read_lines", json!({"path": "a.txt"}), "must be an array"),
        (
            "read_lines",
            json!({"path": "a.txt", "ranges": []}),
            "must not be empty",
        ),
        (
            "read_lines",
            json!({"path": "a.txt", "ranges": ["1-2"]}),
            "must be an object",
        ),
        (
            "read_lines",
            json!({"path": "a.txt", "ranges": [{"end": 2}]}),
            "start must be an integer",
        ),
        (
            "read_lines",
            json!({"path": "a.txt", "ranges": [{"start": 5, "end": 2}]}),
            "end must be at or after start",
        ),
        (
            "read_lines",
            json!({"path": "a.txt", "ranges": [{"start": 0}]}),
            "start must be an integer",
        ),
        (
            "read_lines",
            json!({"path": "a.txt", "ranges": [{"start": 1, "stop": 2}]}),
            "unknown field",
        ),
        (
            "read_start",
            json!({"path": "a.txt", "lines": -1}),
            "non-negative integer",
        ),
        (
            "read_start",
            json!({"path": "a.txt", "lines": 1.5}),
            "non-negative integer",
        ),
        (
            "list_symbols",
            json!({"path": "a.txt", "maxLines": -2}),
            "non-negative integer",
        ),
        (
            "list_symbols",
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
        "read_lines",
        &json!({"path": "a", "ranges": [{"start": 1}, {"start": 2, "end": 4}]})
    )
    .is_ok());
    assert!(validate("read_start", &json!({"path": "a", "lines": 0})).is_ok());
    assert!(validate("read_end", &json!({"path": "a", "lines": 7})).is_ok());
    assert!(validate("read_numbered", &json!({"path": "a"})).is_ok());
    assert!(validate("count_file", &json!({"path": "a"})).is_ok());
    assert!(validate("list_symbols", &json!({"path": "a", "maxLines": 0})).is_ok());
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
    // list_dir lists the session directory, not wherever the test binary runs.
    let out = execute_in("list_dir", &json!({"path": null}), &dir).expect("list_dir runs");
    assert!(out.contains("sub/"), "{out}");
    assert!(out.contains("marker.txt"), "{out}");
    assert!(out.contains("[2 entries"), "{out}");
    // search_text and find_files default to it as well.
    let out = execute_in(
        "search_text",
        &json!({"pattern": "needle", "path": null}),
        &dir,
    )
    .expect("search_text runs");
    assert!(out.contains("marker.txt"), "{out}");
    let out = execute_in(
        "find_files",
        &json!({"pattern": "*.txt", "path": null}),
        &dir,
    )
    .expect("find_files runs");
    assert!(out.contains("marker.txt"), "{out}");
    // A shell command with a null cwd runs there: ask what directory it is in.
    // `pwd` is the same line on both hosts now that it runs in process.
    let cmd = "pwd";
    let out = execute_in("shell", &json!({"command": cmd, "cwd": null}), &dir).expect("shell runs");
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
    // read_start and read_end fall back to their default of 10 lines.
    assert_eq!(
        run("read_start", json!({"path": file, "lines": null})),
        numbered(10)
    );
    assert_eq!(
        run("read_end", json!({"path": file, "lines": null})),
        numbered(10)
    );
    // list_symbols falls back to its default cap; a text file has no declarations.
    assert_eq!(
        run("list_symbols", json!({"path": file, "maxLines": null})),
        format!("no declarations found in {file}")
    );
    // An `end: null` in a range runs to the end of the file.
    let out = run(
        "read_lines",
        json!({"path": file, "ranges": [{"start": 9, "end": null}]}),
    );
    assert_eq!(
        out,
        format!("==> {file}:9-10 (of 10) <==\n9: line 9\n10: line 10\n")
    );
    // Every optional argument across the tool set takes it.
    for (name, args) in [
        ("read_start", json!({"path": file, "lines": null})),
        ("read_end", json!({"path": file, "lines": null})),
        ("list_symbols", json!({"path": file, "maxLines": null})),
        (
            "read_lines",
            json!({"path": file, "ranges": [{"start": 1, "end": null}]}),
        ),
        ("list_dir", json!({"path": null})),
        (
            "search_text",
            json!({"pattern": "x", "path": null, "glob": null, "ignoreCase": null,
                   "outputMode": null, "hidden": null}),
        ),
        (
            "find_files",
            json!({"pattern": "*", "path": null, "hidden": null}),
        ),
        (
            "shell",
            json!({"command": "echo x", "cwd": null, "timeoutMs": null}),
        ),
    ] {
        assert!(validate(name, &args).is_ok(), "{name} {args}");
    }
    // A required argument gets no such courtesy.
    for (name, args, needle) in [
        ("read_file", json!({"path": null}), "must be a string"),
        (
            "read_lines",
            json!({"path": file, "ranges": null}),
            "must be an array",
        ),
        (
            "read_lines",
            json!({"path": file, "ranges": [{"start": null}]}),
            "start must be an integer",
        ),
        ("update_todos", json!({"todos": null}), "must be an array"),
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

// ------------------------------------------------------- the reader's cache

/// A same-length rewrite can leave the size and the timestamp a cached read
/// recorded exactly as they were, so the writers drop the cached bytes. This
/// walks 100 rewrites through `write_file`, each read back through
/// `read_lines`, and demands the body just written every time — and never the
/// one before it.
#[test]
fn a_same_length_write_is_never_read_stale() {
    let dir = temp_dir("cache-write");
    let file = p(&dir, "body.txt");
    let mut previous = String::new();
    for round in 0..100 {
        let body = format!("round {round:03} body");
        run(
            "write_file",
            json!({"path": file, "content": format!("{body}\n")}),
        );
        let out = run(
            "read_lines",
            json!({"path": file, "ranges": [{"start": 1}]}),
        );
        assert!(out.contains(&body), "round {round} is stale: {out}");
        if !previous.is_empty() {
            assert!(
                !out.contains(&previous),
                "round {round} served the body written before it: {out}"
            );
        }
        previous = body;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The same guarantee through `edit_file`, whose replacement is the same
/// length as the text it replaces, so only the content tells the two apart.
#[test]
fn a_same_length_edit_is_never_read_stale() {
    let dir = temp_dir("cache-edit");
    let file = p(&dir, "body.txt");
    run(
        "write_file",
        json!({"path": file, "content": "edit 000 body\n"}),
    );
    for round in 0..100 {
        let old = format!("edit {round:03} body");
        let new = format!("edit {:03} body", round + 1);
        assert_eq!(old.len(), new.len(), "the replacement must not resize");
        run(
            "edit_file",
            json!({"path": file, "oldText": old, "newText": new}),
        );
        let out = run(
            "read_lines",
            json!({"path": file, "ranges": [{"start": 1}]}),
        );
        assert!(out.contains(&new), "round {round} is stale: {out}");
        assert!(
            !out.contains(&old),
            "round {round} served the text the edit replaced: {out}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The stale read the audit found needs two things at once: an entry older than
/// the core's 2-second racy window, and a rewrite that leaves the signature —
/// length plus modification time — exactly as the entry recorded it. Only then
/// is the cached bytes trusted, and this is the case `invalidate` closes: the
/// timestamp is put back deliberately so the signature still verifies.
///
/// Without the writers' `invalidate` call this test fails: the reader serves the
/// body written before the rewrite.
#[test]
fn a_rewrite_that_keeps_the_size_and_the_mtime_is_not_served_stale() {
    let dir = temp_dir("cache-racy");
    let file = p(&dir, "body.txt");
    run(
        "write_file",
        json!({"path": file, "content": "first body\n"}),
    );
    let first = run(
        "read_lines",
        json!({"path": file, "ranges": [{"start": 1}]}),
    );
    assert!(first.contains("first body"), "{first}");
    // The signature the cached entry now records.
    let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();
    // Age the entry past the racy window, so a matching signature is trusted.
    std::thread::sleep(std::time::Duration::from_millis(2_100));
    run(
        "write_file",
        json!({"path": file, "content": "other body\n"}),
    );
    assert_eq!(
        std::fs::metadata(&file).unwrap().len(),
        "first body\n".len() as u64,
        "the rewrite must not resize the file"
    );
    let handle = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
    handle.set_modified(stamp).unwrap();
    drop(handle);
    let out = run(
        "read_lines",
        json!({"path": file, "ranges": [{"start": 1}]}),
    );
    assert!(out.contains("other body"), "served stale bytes: {out}");
    assert!(!out.contains("first body"), "served stale bytes: {out}");
    let _ = std::fs::remove_dir_all(&dir);
}

// --------------------------------------------- what the crate makes of bytes

/// The readers decode what the crate's decoder decodes, and refuse only what it
/// calls binary:
///
/// - a file whose bytes are not UTF-8 (`caf` + a Latin-1 `é`) comes back as
///   text with one U+FFFD where the byte was;
/// - a file behind a UTF-16 byte-order mark comes back as its own text;
/// - a binary sample — a NUL in the crate's window — is refused with the tool's
///   name and the path, as it always was.
///
/// All six readers answer that way, so none of them can disagree about what a
/// readable file is.
#[test]
fn the_readers_decode_lossily_and_refuse_only_a_binary_sample() {
    let dir = temp_dir("decoding");
    let latin1 = p(&dir, "latin1.txt");
    std::fs::write(
        &latin1,
        [
            b'c', b'a', b'f', 0xe9, b' ', b'a', b'u', b' ', b'l', b'a', b'i', b't', b'\n',
        ],
    )
    .unwrap();
    let utf16 = p(&dir, "utf16.txt");
    std::fs::write(&utf16, [0xff, 0xfe, b'a', 0x00, b'b', 0x00, b'\n', 0x00]).unwrap();
    let binary = p(&dir, "bin.dat");
    std::fs::write(&binary, [0x7f, b'E', b'L', b'F', 0, 1, 2]).unwrap();

    let readers = [
        "read_lines",
        "read_start",
        "read_end",
        "read_numbered",
        "count_file",
        "list_symbols",
    ];
    for name in readers {
        // Not UTF-8: replacement characters, never an error.
        let out = run(name, tool_args(name, &latin1));
        match name {
            "count_file" => assert!(out.contains("bytes"), "{name}: {out}"),
            "list_symbols" => assert!(out.contains("no declarations found"), "{name}: {out}"),
            _ => assert!(
                out.contains('\u{FFFD}'),
                "{name} keeps the replacement character: {out}"
            ),
        }
        // Behind a UTF-16 mark: its text, never an error.
        let out = run(name, tool_args(name, &utf16));
        match name {
            "count_file" => assert!(out.contains("bytes"), "{name}: {out}"),
            "list_symbols" => assert!(out.contains("no declarations found"), "{name}: {out}"),
            _ => assert!(out.contains("ab"), "{name} reads the UTF-16 text: {out}"),
        }
        // A binary sample is still refused, and the message says so.
        let err = run_err(name, tool_args(name, &binary));
        assert!(err.contains(&format!("{name}:")), "{name}: {err}");
        assert!(err.contains(&binary), "{name}: {err}");
        assert!(err.contains("looks like a binary file"), "{name}: {err}");
    }
}

// ------------------------------------------------ the day-3 read-only tools

/// The fifteen day-3 readers are registered like the rest: a minimal call
/// validates, their one-string arguments are held to one character, and the two
/// closed sets (`algorithm`, and `convert_encoding`'s `from`) name what they
/// accept instead of failing somewhere inside the crate.
#[test]
fn the_fifteen_new_readers_validate_their_arguments() {
    let minimal = [
        ("file_info", json!({"path": "a.txt"})),
        ("compare_files", json!({"left": "a", "right": "b"})),
        ("sort_lines", json!({"path": "a"})),
        ("unique_lines", json!({"path": "a"})),
        (
            "select_columns",
            json!({"path": "a", "fields": "1", "delimiter": ",", "outputDelimiter": "\t"}),
        ),
        (
            "translate_chars",
            json!({"path": "a", "from": "x", "to": "y"}),
        ),
        ("query_json", json!({"path": "a", "filter": ".x"})),
        (
            "process_fields",
            json!({"path": "a", "program": "{print $1}", "fieldSeparator": ","}),
        ),
        (
            "convert_encoding",
            json!({"path": "a", "from": "latin1", "to": "utf-8"}),
        ),
        ("path_file_name", json!({"path": "a/b.txt"})),
        ("path_dir_name", json!({"path": "a/b.txt"})),
        ("resolve_path", json!({"path": "a/b.txt"})),
        ("dir_size", json!({"path": "a", "all": true})),
        ("find_program", json!({"name": "cargo"})),
        ("hash_file", json!({"path": "a", "algorithm": "sha256"})),
    ];
    for (name, args) in minimal {
        assert!(validate(name, &args).is_ok(), "{name} {args}");
        assert!(TOOL_NAMES.contains(&name), "{name} is advertised");
    }

    // `hash_file` names the algorithms the crate hashes with.
    let err = validate("hash_file", &json!({"path": "a", "algorithm": "crc32"})).unwrap_err();
    assert!(err.contains("unknown algorithm"), "{err}");
    for supported in aivora_exec::algorithm_names() {
        assert!(err.contains(supported), "{err} should name {supported}");
    }
    assert!(
        validate("hash_file", &json!({"path": "a"})).is_err(),
        "algorithm is required"
    );

    // `convert_encoding` names the encodings the crate converts between.
    let err = validate(
        "convert_encoding",
        &json!({"path": "a", "from": "ebcdic", "to": "utf-8"}),
    )
    .unwrap_err();
    for supported in aivora_exec::encoding_names() {
        assert!(err.contains(supported), "{err} should name {supported}");
    }

    // A separator is one character, not a string.
    for (name, args) in [
        (
            "select_columns",
            json!({"path": "a", "fields": "1", "delimiter": ",,"}),
        ),
        (
            "process_fields",
            json!({"path": "a", "program": "p", "fieldSeparator": "::"}),
        ),
    ] {
        let err = validate(name, &args).unwrap_err();
        assert!(err.contains("single character"), "{name}: {err}");
    }
}

// ------------------------------------------- the day-3 readers, end to end

/// Every day-3 tool reaches the crate through the dispatcher: the JSON
/// arguments are mapped onto the crate's own types, and the crate's answer is
/// what comes back. A wiring mistake — an argument renamed, a default dropped,
/// a struct field swapped — fails here rather than in a caller's hands.
#[test]
fn the_day3_readers_call_the_crate() {
    let dir = temp_dir("day3");
    let body = p(&dir, "body.txt");
    std::fs::write(&body, "beta\nalpha\nbeta\n").unwrap();
    let json_file = p(&dir, "doc.json");
    std::fs::write(&json_file, "{\"a\": 7, \"b\": \"two\"}\n").unwrap();
    let latin1 = p(&dir, "latin1.txt");
    std::fs::write(&latin1, [b'c', b'a', b'f', 0xe9, b'\n']).unwrap();
    let root = p(&dir, "");

    // Path facts, no file needed.
    assert!(run("path_file_name", json!({"path": body})).contains("body.txt"));
    assert!(!run("path_dir_name", json!({"path": body})).is_empty());
    assert!(run("resolve_path", json!({"path": body})).contains("body.txt"));

    // File facts and the line filters.
    assert!(!run("file_info", json!({"path": body})).is_empty());
    let sorted = run("sort_lines", json!({"path": body}));
    assert!(sorted.starts_with("alpha"), "sorted: {sorted}");
    let counted = run("unique_lines", json!({"path": body, "count": true}));
    assert!(counted.contains("beta"), "counted: {counted}");
    assert!(
        run("select_columns", json!({"path": body, "fields": "1"})).contains("alpha"),
        "columns"
    );
    assert!(
        run(
            "translate_chars",
            json!({"path": body, "from": "a", "to": "A"})
        )
        .contains("AlphA"),
        "translated"
    );

    // Digests, sizes and programs.
    let digest = run("hash_file", json!({"path": body, "algorithm": "sha256"}));
    let first = digest.split_whitespace().next().expect("a digest line");
    assert_eq!(first.len(), 64, "a sha256 digest: {digest}");
    assert!(
        first.chars().all(|c| c.is_ascii_hexdigit()),
        "hex only: {digest}"
    );
    assert!(
        digest.contains("body.txt"),
        "and the file it hashed: {digest}"
    );
    assert!(!run("dir_size", json!({"path": root, "all": true})).is_empty());
    let program = run("find_program", json!({"name": "cargo"}));
    assert!(program.to_lowercase().contains("cargo"), "{program}");

    // The two that take their own little languages.
    let query = run("query_json", json!({"path": json_file, "filter": ".a"}));
    assert!(query.contains('7'), "query: {query}");
    let fields = run(
        "process_fields",
        json!({"path": body, "program": "{print $1}", "fieldSeparator": "a"}),
    );
    assert!(fields.contains("bet"), "fields: {fields}");

    // Conversion reads one encoding and prints another.
    let converted = run(
        "convert_encoding",
        json!({"path": latin1, "from": "latin1", "to": "utf-8"}),
    );
    assert!(converted.contains("café"), "converted: {converted}");

    // Comparing a file with itself is a run, not an error.
    let _ = run("compare_files", json!({"left": body, "right": body}));

    let _ = std::fs::remove_dir_all(&dir);
}

/// `read_file` reads the way the six readers do, so the whole-file tool and the
/// ranged ones cannot disagree about the same bytes:
///
/// - text that is not UTF-8 comes back with one U+FFFD per invalid sequence,
///   and no error;
/// - a file behind a UTF-16 byte-order mark comes back as its own text;
/// - the binary sample is still refused, with the file's size in the message.
#[test]
fn read_file_decodes_lossily_and_refuses_only_a_binary_sample() {
    let dir = temp_dir("read_file-decoding");
    let latin1 = p(&dir, "latin1.txt");
    std::fs::write(
        &latin1,
        [
            b'c', b'a', b'f', 0xe9, b' ', b'a', b'u', b' ', b'l', b'a', b'i', b't', b'\n',
        ],
    )
    .unwrap();
    let out = run("read_file", json!({"path": latin1}));
    assert!(out.contains('\u{FFFD}'), "a replacement character: {out}");
    assert!(out.contains("lait"), "and the rest of the line: {out}");

    let utf16 = p(&dir, "utf16.txt");
    std::fs::write(&utf16, [0xff, 0xfe, b'a', 0x00, b'b', 0x00, b'\n', 0x00]).unwrap();
    assert_eq!(
        run("read_file", json!({"path": utf16})),
        "ab\n",
        "a marked UTF-16 file is its text"
    );

    let binary = p(&dir, "bin.dat");
    std::fs::write(&binary, [0x7f, b'E', b'L', b'F', 0, 1, 2]).unwrap();
    let err = run_err("read_file", json!({"path": binary}));
    assert!(err.contains("read_file:"), "names the tool: {err}");
    assert!(err.contains(&binary), "names the path: {err}");
    assert!(
        err.contains("looks like a binary file (7 bytes)"),
        "and the size: {err}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------- the session directory and the flag

/// Every path argument resolves against the session's folder, including the two
/// a comparison carries: given as bare names, `left` and `right` must find the
/// files that exist in the session directory. Without that, the crate would look
/// for them in the process directory, where these names do not exist.
#[test]
fn compare_files_resolves_each_side_against_the_session_directory() {
    let dir = temp_dir("compare-cwd");
    std::fs::write(dir.join("left.txt"), "one\ntwo\n").unwrap();
    std::fs::write(dir.join("right.txt"), "one\nthree\n").unwrap();
    let out = execute_in(
        "compare_files",
        &json!({"left": "left.txt", "right": "right.txt"}),
        &dir,
    )
    .expect("both sides resolve in the session directory");
    assert!(out.contains("two"), "the left side was read: {out}");
    assert!(out.contains("three"), "and the right one: {out}");

    // The same bare names with no session directory land in the process folder,
    // which holds nothing by these names: the call fails rather than quietly
    // comparing something else.
    let err = execute(
        "compare_files",
        &json!({"left": "aivora-no-such-left.txt", "right": "aivora-no-such-right.txt"}),
    )
    .expect_err("no session directory, no such files");
    assert!(err.to_string().contains("cannot read"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The cancel flag is threaded into the crate, not merely accepted: a flag that
/// is already set makes the work stop with `cancelled`, and the same calls with
/// a flag that is not set do the work.
#[test]
fn a_cancelled_call_stops_inside_the_crate() {
    use std::sync::atomic::AtomicBool;

    let dir = temp_dir("cancel-flag");
    let file = p(&dir, "body.txt");
    std::fs::write(&file, "beta\nalpha\n").unwrap();

    let set = AtomicBool::new(true);
    for (tool, args) in [
        ("sort_lines", json!({"path": file})),
        ("hash_file", json!({"path": file, "algorithm": "sha256"})),
    ] {
        let err = execute_in_cancel(tool, &args, &dir, Some(&set))
            .expect_err("a set flag stops the work");
        assert!(err.to_string().contains("cancelled"), "{tool}: {err}");
    }

    let clear = AtomicBool::new(false);
    let sorted = execute_in_cancel("sort_lines", &json!({"path": file}), &dir, Some(&clear))
        .expect("a flag that is not set lets the work run");
    assert!(sorted.starts_with("alpha"), "{sorted}");
    let digest = execute_in_cancel(
        "hash_file",
        &json!({"path": file, "algorithm": "sha256"}),
        &dir,
        Some(&clear),
    )
    .expect("the hash runs too");
    assert_eq!(
        digest.split_whitespace().next().unwrap_or("").len(),
        64,
        "{digest}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------- the write tools

/// The six tools that change the file system, through the dispatcher: each one
/// reaches its kernel and the changes are there afterwards.
#[test]
fn the_six_write_tools_do_their_work() {
    let dir = temp_dir("write-tools");
    // make_dir, with parents that do not exist yet.
    run(
        "make_dir",
        json!({"path": p(&dir, "deep/inside"), "parents": true}),
    );
    assert!(dir.join("deep").join("inside").is_dir());

    // write_many_files: two paths, one content, echoed back.
    let one = p(&dir, "one.txt");
    let two = p(&dir, "two.txt");
    let out = run(
        "write_many_files",
        json!({"paths": [one, two], "content": "shared line\n"}),
    );
    assert!(out.contains("shared line"), "the content is echoed: {out}");
    assert_eq!(std::fs::read_to_string(&one).unwrap(), "shared line\n");
    assert_eq!(std::fs::read_to_string(&two).unwrap(), "shared line\n");
    // …and `append` adds instead of replacing.
    run(
        "write_many_files",
        json!({"paths": [one], "content": "second\n", "append": true}),
    );
    assert_eq!(
        std::fs::read_to_string(&one).unwrap(),
        "shared line\nsecond\n"
    );

    // copy_path, then move_path, then stamp_path on a new file.
    let copy = p(&dir, "copy.txt");
    run("copy_path", json!({"from": one, "to": copy}));
    assert_eq!(
        std::fs::read_to_string(&copy).unwrap(),
        "shared line\nsecond\n"
    );
    let moved = p(&dir, "moved.txt");
    run("move_path", json!({"from": copy, "to": moved}));
    assert!(!std::path::Path::new(&copy).exists(), "the source is gone");
    assert!(std::path::Path::new(&moved).exists());
    run(
        "stamp_path",
        json!({"path": p(&dir, "fresh.txt"), "create": true}),
    );
    assert!(dir.join("fresh.txt").exists());

    // delete_path: a file, then an empty directory.
    run("delete_path", json!({"path": two}));
    assert!(!std::path::Path::new(&two).exists());
    let folder = p(&dir, "made");
    run("make_dir", json!({"path": folder}));
    run("delete_path", json!({"path": folder}));
    assert!(!dir.join("made").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A write tool resolves a relative path in the session's folder, never in the
/// process directory — the same rule every reader follows.
#[test]
fn the_write_tools_resolve_relative_paths_in_the_session_directory() {
    let session = temp_dir("write-cwd");
    let process_dir = std::env::current_dir().expect("a process directory");

    execute_in(
        "make_dir",
        &json!({"path": "sub", "parents": true}),
        &session,
    )
    .expect("make_dir in the session");
    execute_in(
        "write_many_files",
        &json!({"paths": ["one.txt", "sub/two.txt"], "content": "x\n"}),
        &session,
    )
    .expect("write_many_files in the session");
    execute_in(
        "copy_path",
        &json!({"from": "one.txt", "to": "sub/copied.txt"}),
        &session,
    )
    .expect("copy_path in the session");
    execute_in(
        "move_path",
        &json!({"from": "sub/copied.txt", "to": "moved.txt"}),
        &session,
    )
    .expect("move_path in the session");
    execute_in("delete_path", &json!({"path": "one.txt"}), &session)
        .expect("delete_path in the session");

    assert!(
        session.join("sub").is_dir(),
        "the relative directory landed"
    );
    assert!(session.join("sub/two.txt").exists());
    assert!(session.join("moved.txt").exists());
    assert!(!session.join("sub/copied.txt").exists());
    assert!(!session.join("one.txt").exists());
    // And none of it landed beside the test binary.
    for name in ["sub", "one.txt", "moved.txt"] {
        assert!(
            !process_dir.join(name).exists(),
            "{name} was written in the process directory"
        );
    }
    let _ = std::fs::remove_dir_all(&session);
}

/// A directory with something in it is refused without `recursive`, and nothing
/// is removed when it is.
#[test]
fn delete_path_refuses_a_non_empty_directory_without_recursive() {
    let dir = temp_dir("delete-recursive");
    let folder = p(&dir, "kept");
    run("make_dir", json!({"path": folder}));
    let inside = p(&dir, "kept/inside.txt");
    run(
        "write_many_files",
        json!({"paths": [inside], "content": "x\n"}),
    );
    let err = run_err("delete_path", json!({"path": folder}));
    assert!(err.contains("recursive"), "{err}");
    assert!(dir.join("kept").join("inside.txt").exists(), "still there");

    run("delete_path", json!({"path": folder, "recursive": true}));
    assert!(!dir.join("kept").exists(), "gone with recursive");
    let _ = std::fs::remove_dir_all(&dir);
}

// -------------------------------------------------------------------- shell

/// A line the crate can run in process does not start a shell: `tr` is not a
/// command `cmd` has, so this answer can only come from the in-process runner.
#[test]
fn shell_runs_a_posix_line_in_process() {
    let out = run("shell", json!({"command": "echo hi | tr a-z A-Z"}));
    assert_eq!(out, "HI\n[exit 0]", "{out}");
    // And a plain one keeps the shape every caller sees.
    let out = run("shell", json!({"command": "echo hi"}));
    assert_eq!(out, "hi\n[exit 0]", "{out}");
}

/// An external program still runs the old way, and its result has the shape it
/// always had.
#[test]
fn shell_still_runs_an_external_command() {
    let out = run("shell", json!({"command": "git --version"}));
    assert!(out.contains("git version"), "{out}");
    assert!(out.trim_end().ends_with("[exit 0]"), "{out}");
}

/// The environment a command sees has no credentials in it: `env` is an
/// in-process builtin, so this reads the in-process runner's own map.
#[test]
fn shell_hides_a_secret_from_an_in_process_command() {
    std::env::set_var("AIVORA_INPROC_API_KEY", "sekrit-in-proc");
    std::env::set_var("AIVORA_INPROC_PLAIN", "visible-in-proc");
    let out = run("shell", json!({"command": "env"}));
    assert!(
        !out.contains("sekrit-in-proc"),
        "the api key is not in the environment: {out}"
    );
    assert!(
        out.contains("visible-in-proc"),
        "the ordinary variable is: {out}"
    );
    std::env::remove_var("AIVORA_INPROC_API_KEY");
    std::env::remove_var("AIVORA_INPROC_PLAIN");
}

/// A write tool drops what the reader cached: the same-length rewrite it makes is
/// read back as the new bytes, even after the file's own timestamp is put back to
/// the one the cached entry recorded — which is exactly the read a stale cache
/// would answer with the old text.
#[test]
fn a_write_tool_drops_what_the_reader_cached() {
    let dir = temp_dir("write-invalidate");
    let file = p(&dir, "body.txt");
    run("write_file", json!({"path": file, "content": "aaaa\n"}));
    assert_eq!(run("read_file", json!({"path": file})), "aaaa\n");
    let stamp = std::fs::metadata(&file).unwrap().modified().unwrap();
    // Age the entry out of the crate's racy window: from here on a matching
    // signature is trusted, which is the window a write tool has to close.
    std::thread::sleep(std::time::Duration::from_millis(2_100));
    run(
        "write_many_files",
        json!({"paths": [file], "content": "bbbb\n"}),
    );
    let handle = std::fs::OpenOptions::new().write(true).open(&file).unwrap();
    handle.set_modified(stamp).unwrap();
    drop(handle);
    let out = run("read_file", json!({"path": file}));
    assert_eq!(out, "bbbb\n", "the cache was dropped by the write");
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------ the read budget

/// A file bigger than one answer is cut at the shared budget, the cut is
/// announced, and the whole of it is written to a file the next call can read
/// with `read_lines`. Nothing is lost and nothing is silently shortened.
#[test]
fn read_file_is_bounded_by_the_shared_budget_and_saves_what_it_cut() {
    let dir = temp_dir("read-budget");
    let body: String = (1..=4000)
        .map(|i| format!("line {i} of a file longer than one answer\n"))
        .collect();
    std::fs::write(dir.join("big.txt"), &body).unwrap();
    let out = run("read_file", json!({"path": p(&dir, "big.txt")}));

    // Sixteen kibibytes of content, plus the notice that says where the rest is.
    assert!(
        out.len() <= 16 * 1024 + 1_024,
        "one answer stays inside the budget, got {} bytes",
        out.len()
    );
    assert!(out.starts_with("line 1 of a file"), "{:.200}", out);
    assert!(out.contains("[truncated:"), "the cut is announced");
    assert!(out.contains("of 4000 lines"), "{:.300}", out);
    assert!(
        out.contains("read_lines tool reads any range"),
        "the notice names the tool that reads a range: {:.400}",
        out
    );
    assert!(!out.contains("line 4000 of a file"), "the tail is cut");

    // The spill file named in the notice holds every byte the file had, so the
    // next call can read the part this one could not show.
    let spill = out
        .split("The whole of it is saved to ")
        .nth(1)
        .and_then(|rest| rest.split(';').next())
        .expect("the notice names the file")
        .to_string();
    let saved = std::fs::read_to_string(&spill).expect("the spill file exists");
    assert_eq!(saved, body, "the whole of it was saved");

    // And the range it was told to read is really there.
    let middle = run(
        "read_lines",
        json!({"path": spill, "ranges": [{"start": 3998, "end": 4000}]}),
    );
    assert!(middle.contains("line 3999 of a file"), "{middle}");
    let _ = std::fs::remove_file(&spill);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file of one very long line — a minified bundle — does not fill the answer
/// with one line: the line is clipped, and the notice says so.
#[test]
fn read_file_clips_a_line_too_long_to_read() {
    let dir = temp_dir("read-minified");
    let one_line = format!("var a={};\n", "x".repeat(30_000));
    std::fs::write(dir.join("bundle.js"), &one_line).unwrap();
    let out = run("read_file", json!({"path": p(&dir, "bundle.js")}));

    assert!(
        out.len() <= 16 * 1024 + 1_024,
        "one line cannot fill the budget, got {} bytes",
        out.len()
    );
    assert!(out.contains("[line clipped]"), "{:.300}", out);
    assert!(
        out.contains("line(s) longer than 2000 characters were clipped"),
        "the notice says what was clipped: {:.500}",
        out
    );
    assert!(out.starts_with("var a=xxx"), "{:.80}", out);
    let shown = out.matches('x').count();
    assert!(
        (1_900..=2_100).contains(&shown),
        "two thousand characters of the line, and no more: {shown}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that fits is returned exactly as it is: the budget only speaks when it
/// has to, and no spill file is written for a read that was already small.
#[test]
fn read_file_that_fits_is_not_touched() {
    let dir = temp_dir("read-fits");
    let body = "alpha\nbeta\n".to_string();
    std::fs::write(dir.join("small.txt"), &body).unwrap();
    let out = run("read_file", json!({"path": p(&dir, "small.txt")}));
    assert_eq!(out, body, "nothing was cut and nothing was added");
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------- precision
//
// The two tools that rewrite and search a file have to be exact about what they
// did: a replacement that lands somewhere else, or a search that quietly reads
// half a tree, is worse than a refusal because the result looks like success.

/// A replacement that matches nowhere names the closest text and its line, so the
/// model can see what it should have sent instead of re-reading the file.
#[test]
fn edit_file_points_at_the_closest_text_when_old_text_misses() {
    // Given a file with one function that is easy to mistype.
    let dir = temp_dir("edit-suggest");
    let file = p(&dir, "a.rs");
    std::fs::write(&file, "fn a() {}\nfn b() { todo!() }\nfn c() {}\n").unwrap();

    // When the oldText is that function with one character wrong.
    let err = run_err(
        "edit_file",
        json!({"path": file, "oldText": "fn b() { todo!(0) }", "newText": "x"}),
    );

    // Then the refusal says what was tried, where the closest text is, and shows
    // it — bounded, because the point is the neighbourhood and not the file.
    assert!(err.contains("not found"), "{err}");
    assert!(err.contains("The closest text is at line 2"), "{err}");
    assert!(err.contains("fn b() { todo!() }"), "{err}");
    assert!(
        err.len() < 2_000,
        "the suggestion must stay short: {} bytes",
        err.len()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Text pasted out of a numbered listing cannot match, and the refusal says why:
/// the numbers are the tool's, not the file's.
#[test]
fn edit_file_names_the_line_number_prefix_it_was_given() {
    // Given a numbered listing of a two-line file.
    let dir = temp_dir("edit-numbered");
    let file = p(&dir, "a.txt");
    std::fs::write(&file, "alpha\nbeta\n").unwrap();

    // When that listing is sent as oldText.
    let err = run_err(
        "edit_file",
        json!({"path": file, "oldText": "     1\talpha\n     2\tbeta", "newText": "x"}),
    );

    // Then the refusal names the prefix and says to strip it.
    assert!(err.contains("line number"), "{err}");
    assert!(err.contains("strip those numbers"), "{err}");
    // And the file is untouched.
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "alpha\nbeta\n");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `replace_all` replaces every occurrence, and says how many it replaced.
#[test]
fn edit_file_replace_all_rewrites_every_occurrence() {
    // Given a line repeated three times, which a plain edit refuses as ambiguous.
    let dir = temp_dir("edit-replace-all");
    let file = p(&dir, "a.txt");
    std::fs::write(&file, "same\nsame\nsame\n").unwrap();

    // When the same edit is made with replace_all.
    let out = run(
        "edit_file",
        json!({"path": file, "oldText": "same", "newText": "diff", "replace_all": true}),
    );

    // Then all three changed, the report counts them, and nothing else moved.
    assert!(out.contains("3 occurrences"), "{out}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "diff\ndiff\ndiff\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A call with several edits is all or nothing: one that does not match leaves
/// the file byte for byte as it was.
#[test]
fn edit_file_applies_several_edits_or_none_of_them() {
    // Given a three-line file.
    let dir = temp_dir("edit-many");
    let file = p(&dir, "a.txt");
    std::fs::write(&file, "one\ntwo\nthree\n").unwrap();

    // When both edits match, both are applied.
    let out = run(
        "edit_file",
        json!({"path": file, "edits": [
            {"oldText": "one", "newText": "1"},
            {"oldText": "three", "newText": "3"}]}),
    );
    assert!(out.contains("2 replacements applied"), "{out}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "1\ntwo\n3\n");

    // When the second one matches nothing, the first must not reach the file.
    let before = std::fs::read_to_string(&file).unwrap();
    let err = run_err(
        "edit_file",
        json!({"path": file, "edits": [
            {"oldText": "two", "newText": "2"},
            {"oldText": "absent", "newText": "x"}]}),
    );
    assert!(err.contains("edits[1]"), "the failing edit is named: {err}");
    assert!(err.contains("nothing was written"), "{err}");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        before,
        "not one byte may change"
    );

    // And a call that carries both forms is refused before anything runs.
    let err = validate(
        "edit_file",
        &json!({"path": "a.txt", "oldText": "a", "newText": "b",
                "edits": [{"oldText": "a", "newText": "b"}]}),
    )
    .unwrap_err();
    assert!(err.contains("not both"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file whose lines do not all end the same way keeps every line's own ending:
/// the replacement takes the terminator of the line it replaced, and the lines
/// around it are copied as they were.
#[test]
fn edit_file_keeps_each_lines_own_ending() {
    // Given a file with one CRLF line, one LF line and one CRLF line.
    let dir = temp_dir("edit-endings");
    let file = p(&dir, "a.txt");
    std::fs::write(&file, "one\r\ntwo\nthree\r\n").unwrap();

    // When a whitespace-normalized match rebuilds the middle line (the match is
    // not exact, so the whole line is rewritten rather than substring-replaced).
    let out = run(
        "edit_file",
        json!({"path": file, "oldText": "   two", "newText": "  TWO"}),
    );
    assert!(out.contains("whitespace-normalized"), "{out}");

    // Then only that line changed, and its own terminator is still the one it had.
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "one\r\n  TWO\nthree\r\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that is not valid UTF-8 is searched and reported, not skipped in
/// silence: "no matches" for a file that was never read looks exactly like a fact.
#[test]
fn search_text_reports_the_lines_it_could_not_decode() {
    // Given a Latin-1 file (one byte, not UTF-8) that holds the pattern.
    let dir = temp_dir("search-lossy");
    std::fs::write(dir.join("latin1.txt"), b"caf\xe9 TODO\nplain TODO\n").unwrap();

    // When it is searched.
    let out = run(
        "search_text",
        json!({"pattern": "TODO", "path": p(&dir, "")}),
    );

    // Then the line is there, decoded with a replacement character, and the
    // result says how much of what it read was not UTF-8.
    assert!(out.contains("latin1.txt:1:"), "{out}");
    assert!(out.contains("caf\u{fffd}"), "{out}");
    assert!(out.contains("not valid UTF-8"), "{out}");
    assert!(
        out.contains("plain TODO"),
        "the readable line is found: {out}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// The dependency and build directories are skipped even when no `.gitignore`
/// says so: without that, a search of a small project spends its whole answer
/// inside generated files and reports nothing from the source.
#[test]
fn search_and_find_skip_dependency_directories_without_a_gitignore() {
    // Given a project with source, a build directory and a dependency directory,
    // and no `.gitignore` at all.
    let dir = temp_dir("skip-deps");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::create_dir_all(dir.join("target/debug")).unwrap();
    std::fs::create_dir_all(dir.join("node_modules/pkg")).unwrap();
    std::fs::write(dir.join("src/main.rs"), "NEEDLE in source\n").unwrap();
    std::fs::write(dir.join("target/debug/out.rs"), "NEEDLE in build output\n").unwrap();
    std::fs::write(
        dir.join("node_modules/pkg/index.js"),
        "NEEDLE in a dependency\n",
    )
    .unwrap();
    assert!(
        !dir.join(".gitignore").exists(),
        "the point is that there is none"
    );

    // When its content is searched.
    let out = run(
        "search_text",
        json!({"pattern": "NEEDLE", "path": p(&dir, "")}),
    );

    // Then the source is found and the generated trees are not.
    assert!(out.contains("src/main.rs:1:"), "{out}");
    assert!(!out.contains("target/"), "{out}");
    assert!(!out.contains("node_modules/"), "{out}");

    // The same walk answers find_files, and `hidden` is still a caller asking to
    // see what the defaults hide.
    let found = run(
        "find_files",
        json!({"pattern": "*.rs", "path": p(&dir, "")}),
    );
    assert!(found.contains("src/main.rs"), "{found}");
    assert!(!found.contains("target/"), "{found}");
    let all = run(
        "find_files",
        json!({"pattern": "*.rs", "path": p(&dir, ""), "hidden": true}),
    );
    assert!(all.contains("target/debug/out.rs"), "{all}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A core run is not told about tools it was never offered: the two descriptions
/// that name other tools name only the ones this set has.
#[test]
fn the_core_set_points_only_at_core_tools() {
    use aivora_tools::{definitions_for, ToolSet};

    // The tools a core run does not have that the full descriptions name.
    const OUTSIDE: [&str; 4] = ["read_numbered", "read_start", "read_end", "count_file"];

    // Given the definitions a core run advertises.
    let defs = definitions_for(ToolSet::Core);
    assert_eq!(defs.len(), ToolSet::Core.names().len());

    // Then no description of read_file or shell names a tool outside the set.
    for name in ["read_file", "shell"] {
        let def = defs
            .iter()
            .find(|def| def["function"]["name"] == json!(name))
            .unwrap_or_else(|| panic!("{name} is advertised"));
        let text = def["function"]["description"].as_str().unwrap();
        for outside in OUTSIDE {
            assert!(
                !text.contains(outside),
                "{name} tells a core run to use {outside}, which it does not have: {text}"
            );
        }
        // The core tools it may name are still named.
        assert!(
            text.contains("read_lines") || text.contains("search_text"),
            "{name} still points at what the set has: {text}"
        );
    }

    // And the full surface is exactly what it was: `definitions()` is that set.
    assert_eq!(definitions_for(ToolSet::Full), definitions());
    assert!(definitions_for(ToolSet::Full)
        .iter()
        .any(|def| def["function"]["description"]
            .as_str()
            .is_some_and(|text| text.contains("read_numbered"))));
}

/// A refusal names the wrong tool and the tools the session does have, so the
/// model's next call can be a real one; the first line is the shared wording.
#[test]
fn a_refusal_names_the_wrong_tool_and_the_tools_that_exist() {
    use aivora_tools::ToolSet;

    for set in [ToolSet::Full, ToolSet::Core] {
        let message = set.unknown_tool_message("mystery_tool");
        assert!(
            message.starts_with("unknown tool: mystery_tool\n"),
            "{message}"
        );
        for name in set.names() {
            assert!(message.contains(name), "{name} is missing: {message}");
        }
        if set == ToolSet::Core {
            assert!(
                !message.contains("hash_file"),
                "a core session must not offer what it does not advertise: {message}"
            );
        }
    }
    // The bare wording the agent compares exactly is unchanged.
    assert_eq!(
        aivora_tools::unknown_tool_message("hash_file"),
        "unknown tool: hash_file"
    );
}

/// A Windows command line reaches PowerShell exactly as it was written: spaces, a
/// quote, a pipe, `$_` and Vietnamese all arrive, and so does the status.
#[test]
fn a_shell_line_reaches_powershell_as_it_was_written() {
    #[cfg(windows)]
    {
        // Given a line holding everything the old `cmd /C` quoting destroyed.
        let tricky = "dấu cách \"và\" | $_ và 100% tiếng Việt";

        // When the shell prints it back from a single-quoted literal.
        let out = run(
            "shell",
            json!({"command": format!("Write-Output '{tricky}'")}),
        );

        // Then the process saw the line as it was written, byte for byte.
        assert_eq!(
            out.replace("\r\n", "\n"),
            format!("{tricky}\n[exit 0]"),
            "{out}"
        );
    }
}

/// A command PowerShell itself refuses reads as text, not as the XML container
/// its error stream arrives in.
#[test]
fn a_shell_refusal_is_text_and_not_an_xml_container() {
    #[cfg(windows)]
    {
        // The `$x` keeps the line away from the in-process engine, so this is
        // PowerShell's own "not recognized" path.
        let out = run(
            "shell",
            json!({"command": "$x = 1; aivora-command-that-does-not-exist"}),
        );
        assert!(!out.contains("CLIXML"), "{out}");
        assert!(!out.contains("<S S="), "{out}");
        assert!(out.contains("aivora-command-that-does-not-exist"), "{out}");
        assert!(
            out.contains("[exit 1]"),
            "the status is the command's: {out}"
        );
    }
}

/// A name this build does not have is refused, not fatal.
///
/// The match inside `validate` used to end in an assertion that the arms above
/// covered every case. A surface that offers tools of its own can hand a name
/// this build never had to the same function, and a library that panics on a bad
/// argument takes the process with it — including a session that was doing
/// nothing wrong.
#[test]
fn an_unknown_name_is_refused_instead_of_asserted_away() {
    let err = validate("mcp__srv__do_thing", &json!({})).unwrap_err();
    assert!(err.starts_with("unknown tool: mcp__srv__do_thing"), "{err}");

    // The same is true of a name that is merely misspelt, which is the case a
    // model reaches by itself.
    let err = validate("read_fiel", &json!({})).unwrap_err();
    assert!(err.starts_with("unknown tool: read_fiel"), "{err}");
}
