//! list_symbols: the definitions of a source file with their line numbers,
//! so a large file can be read in the parts that matter instead of whole.
//!
//! The matching is a heuristic, on purpose: one line at a time, against a
//! small table per extension. No parser, no brace counting, nothing that
//! can hang or disagree with the compiler: a wrong entry wastes one call on
//! the wrong lines, a missing one wastes the search this list was meant to
//! replace.
//!
//! One entry per definition, as `{path}:{lineno}: {line}`: the line as it
//! is written, indentation kept and a trailing ` {` dropped, so a method
//! reads the way it does in the file and nothing has to be interpreted.
//!
//! | extension                     | listed when the indentation is at most 4 spaces                                                                                 |
//! |-------------------------------|---------------------------------------------------------------------------------------------------------------------------------|
//! | `rs`                          | `fn`, `async fn`, `unsafe`, `const fn`, `extern`, `struct`, `enum`, `trait`, `impl`, `mod`, `macro_rules!`, `type`, `const`, `static`, each optionally behind `pub`, `pub(crate)` or `pub(super)` |
//! | `py`                          | `class`, `def`, `async def`                                                                                                       |
//! | `js jsx mjs cjs ts tsx`       | `class`, `function`, `async function`, `interface`, `type`, `enum`, `export`, and `const NAME = ... =>` arrow bindings; class methods are not listed |
//! | `go`                          | `func`, `type`                                                                                                                    |
//! | `c h cc cpp hpp`              | `class`, `struct`, plus column-0 lines shaped like a definition: they end with `{` and contain `(`                                 |
//! | `lua`                         | `function`, `type`                                                                                                                |
//! | anything else (and no extension) | column 0 only: `class`, `def`, `function`, `fn`, `struct`, followed by non-empty text                                          |
//!
//! Every family skips blank lines, `#` lines (Rust attributes, C
//! preprocessor lines), and `//`, `/*` and `*` lines (comments, including
//! doc comments). `use` is not in any set, so a `use` line is never
//! listed; `mod x;` and `mod x {` are, because `mod` is.
//!
//! Nesting shows through the source's own indentation, so the list reads
//! like the file it came from: a method sits under its `impl` because the
//! file indents it, not because anything is synthesised.
//!
//! A trailing ` {` is dropped and `{}`, `;` and `:` are kept, which is what
//! tells a one-line body from a block without opening the file. When more
//! than `maxLines` entries are found the head is kept and one in-band line
//! says how many were shown; an empty file, or one with nothing to list,
//! answers `no declarations found in {path}`.

use crate::budget;
use crate::text::{read_text, strip_cr};
use serde_json::Value;
use std::path::Path;

/// Entries listed when the caller gives no `maxLines`.
const DEFAULT_MAX_LINES: u64 = 200;
/// How far one declaration may be indented and still count: top-level
/// items and the members of one `impl` / `class` / `mod`.
const MAX_INDENT: usize = 4;

/// Hint handed to the shared budget when the list itself is too large to
/// send whole.
const HINT: &str = "Pass a smaller maxLines or a narrower file.";

/// List the definitions in `path` with their line numbers.
pub(crate) fn list_symbols(args: &Value) -> anyhow::Result<String> {
    let path = args.get("path").and_then(|v| v.as_str()).unwrap_or("");
    if path.is_empty() {
        anyhow::bail!("list_symbols: missing \"path\"");
    }
    let max_lines = args
        .get("maxLines")
        .and_then(|v| v.as_u64())
        .unwrap_or(DEFAULT_MAX_LINES) as usize;
    // A directory is a caller mistake, not an empty list: name the
    // mistake. read_text would only say it cannot read.
    if Path::new(path).is_dir() {
        anyhow::bail!("list_symbols: {path} is a directory, pass a file");
    }
    let text = read_text(path, "list_symbols")?;
    let family = family_for(Path::new(path).extension().and_then(|e| e.to_str()));

    let mut hits: Vec<String> = Vec::new();
    // Split on '\n' rather than using `lines()` so the numbering here is
    // the numbering every line-addressed tool uses: the first line is 1, a
    // final line without a newline still counts.
    for (index, raw) in text.split('\n').enumerate() {
        let line = strip_cr(raw);
        if !is_declaration(line, family) {
            continue;
        }
        hits.push(format!("{path}:{}: {}", index + 1, display_line(line)));
    }

    if hits.is_empty() {
        return Ok(budget::truncate_head(
            &format!("no declarations found in {path}"),
            HINT,
        ));
    }
    let out = if max_lines > 0 && hits.len() > max_lines {
        let mut kept = hits[..max_lines].join("\n");
        kept.push_str(&format!(
            "\n... [truncated at {max_lines} lines — pass maxLines 0 for all]"
        ));
        kept
    } else {
        hits.join("\n")
    };
    Ok(budget::truncate_head(&out, HINT))
}

/// The rule set one extension belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    Rust,
    Python,
    Script,
    Go,
    /// `c`, `h`, `cc`, `cpp`, `hpp`.
    C,
    Lua,
    Generic,
}

/// Which rules apply to `ext` (case-insensitive, without the dot).
fn family_for(ext: Option<&str>) -> Family {
    match ext.map(|e| e.to_ascii_lowercase()).as_deref() {
        Some("rs") => Family::Rust,
        Some("py") => Family::Python,
        Some("js") | Some("jsx") | Some("mjs") | Some("cjs") | Some("ts") | Some("tsx") => {
            Family::Script
        }
        Some("go") => Family::Go,
        Some("c") | Some("h") | Some("cc") | Some("cpp") | Some("hpp") => Family::C,
        Some("lua") => Family::Lua,
        _ => Family::Generic,
    }
}

/// Does this one line declare something, under `family`'s rules?
fn is_declaration(line: &str, family: Family) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() || is_noise(trimmed) {
        return false;
    }
    // Leading whitespace is ASCII, so bytes and columns agree here even
    // for a line whose identifiers are not.
    let indent = line.len() - trimmed.len();
    match family {
        Family::Rust => indent <= MAX_INDENT && starts_with_word(strip_visibility(trimmed), RUST),
        Family::Python => indent <= MAX_INDENT && starts_with_word(trimmed, PYTHON),
        Family::Script => indent <= MAX_INDENT && script_declaration(trimmed),
        Family::Go => indent <= MAX_INDENT && starts_with_word(trimmed, GO),
        Family::Lua => indent <= MAX_INDENT && starts_with_word(trimmed, LUA),
        Family::C => {
            (indent <= MAX_INDENT && starts_with_word(trimmed, C_FAMILY)) || c_definition(trimmed)
        }
        Family::Generic => indent == 0 && starts_with_word(trimmed, GENERIC),
    }
}

/// Attributes, preprocessor lines and comments: never declarations, and
/// confusing when listed (`#[derive(Debug)]` above a struct that is
/// already listed).
fn is_noise(trimmed: &str) -> bool {
    trimmed.starts_with('#')
        || trimmed.starts_with("//")
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
}

const RUST: &[&str] = &[
    "fn",
    "async fn",
    "unsafe",
    "const fn",
    "extern",
    "struct",
    "enum",
    "trait",
    "impl",
    "mod",
    "macro_rules!",
    "type",
    "const",
    "static",
];
const PYTHON: &[&str] = &["class", "def", "async def"];
const SCRIPT: &[&str] = &[
    "class",
    "function",
    "async function",
    "interface",
    "type",
    "enum",
    "export",
];
const GO: &[&str] = &["func", "type"];
const LUA: &[&str] = &["function", "type"];
const C_FAMILY: &[&str] = &["class", "struct"];
const GENERIC: &[&str] = &["class", "def", "function", "fn", "struct"];

/// Drop a leading `pub`, `pub(crate)` or `pub(super)`, so a `pub fn` is
/// matched on its `fn` like every other declaration.
fn strip_visibility(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix("pub ") {
        return rest.trim_start();
    }
    if let Some(rest) = line.strip_prefix("pub(") {
        if let Some(close) = rest.find(')') {
            return rest[close + 1..].trim_start();
        }
    }
    line
}

/// `line` begins with one of `prefixes` as a whole word, followed by
/// something: `def ` matches `def build():` but not `defacto`, and `type`
/// does not match `typeof`.
fn starts_with_word(line: &str, prefixes: &[&str]) -> bool {
    prefixes
        .iter()
        .any(|prefix| match line.strip_prefix(prefix) {
            Some(rest) => {
                !rest.trim().is_empty()
                    && !rest
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_alphanumeric() || c == '_')
            }
            None => false,
        })
}

/// The script family's keywords plus arrow-function bindings, which carry
/// no keyword of their own: `const double = (n) => n * 2;` is a top-level
/// definition in everything that reads a `.js` file.
fn script_declaration(line: &str) -> bool {
    starts_with_word(line, SCRIPT) || is_arrow_binding(line)
}

/// `const NAME = ... => ...` — a name before the `=`, and an arrow after.
fn is_arrow_binding(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("const ") else {
        return false;
    };
    let Some((name, value)) = rest.split_once('=') else {
        return false;
    };
    let name = name.trim();
    name.chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '$')
        && value.contains("=>")
}

/// A C/C++ definition at column 0: `int add(int a, int b) {`. The `{` is
/// what separates a definition from a declaration `int add(int, int);`.
fn c_definition(line: &str) -> bool {
    line.ends_with('{') && line.contains('(')
}

/// The source line as one list entry: indentation kept, trailing
/// whitespace gone, a trailing ` {` dropped so the entry reads as a
/// signature. `{}`, `;` and `:` stay — they are what distinguishes a
/// one-line body from a block.
fn display_line(line: &str) -> &str {
    let trimmed = line.trim_end();
    match trimmed.strip_suffix(" {") {
        Some(head) => head.trim_end(),
        None => trimmed,
    }
}

#[cfg(test)]
mod tests {
    use super::list_symbols;
    use serde_json::{json, Value};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    /// One scratch directory per test; every test removes its own at the
    /// end so a failing assertion leaves the evidence behind.
    fn temp_dir(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "aivora-symbols-test-{}-{}-{}",
            tag,
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(dir: &Path, name: &str, body: &str) -> String {
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn run(path: &str) -> String {
        match list_symbols(&json!({ "path": path })) {
            Ok(out) => out,
            Err(e) => panic!("list_symbols failed: {e:#}"),
        }
    }

    fn run_max(path: &str, max_lines: u64) -> String {
        let args: Value = json!({ "path": path, "maxLines": max_lines });
        match list_symbols(&args) {
            Ok(out) => out,
            Err(e) => panic!("list_symbols failed: {e:#}"),
        }
    }

    fn run_err(path: &str) -> String {
        match list_symbols(&json!({ "path": path })) {
            Ok(out) => panic!("list_symbols should have failed, got: {out}"),
            Err(e) => format!("{e:#}"),
        }
    }

    #[test]
    fn rust_lists_top_level_items_and_one_impl_level() {
        let dir = temp_dir("rs");
        let path = write_file(
            &dir,
            "engine.rs",
            concat!(
                "use std::fmt;\n",                                              // 1
                "\n",                                                           // 2
                "#[derive(Debug)]\n",                                           // 3
                "/// The engine that runs.\n",                                  // 4
                "pub struct Engine {\n",                                        // 5
                "    name: String,\n",                                          // 6
                "}\n",                                                          // 7
                "\n",                                                           // 8
                "impl fmt::Display for Engine {\n",                             // 9
                "    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {\n", // 10
                "        fn indented_too_far() -> usize {\n",                   // 11
                "            1\n",                                              // 12
                "        }\n",                                                  // 13
                "        f.write_str(&self.name)\n",                            // 14
                "    }\n",                                                      // 15
                "}\n",                                                          // 16
                "\n",                                                           // 17
                "const LIMIT: usize = 8;\n",                                    // 18
                "\n",                                                           // 19
                "fn noop() {}\n",                                               // 20
            ),
        );
        let out = run(&path);
        assert_eq!(out.lines().count(), 5, "expected five entries, got:\n{out}");
        assert!(
            out.contains(&format!("{path}:5: pub struct Engine")),
            "{out}"
        );
        assert!(
            out.contains(&format!("{path}:9: impl fmt::Display for Engine")),
            "{out}"
        );
        assert!(
            out.contains(&format!(
                "{path}:10:     fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result"
            )),
            "the fn at indentation 4 must be listed with its indentation kept:\n{out}"
        );
        assert!(
            out.contains(&format!("{path}:18: const LIMIT: usize = 8;")),
            "{out}"
        );
        assert!(
            out.contains(&format!("{path}:20: fn noop() {{}}")),
            "a one-line body keeps its braces:\n{out}"
        );
        assert!(
            !out.contains("indented_too_far"),
            "an fn at indentation 8 must not be listed:\n{out}"
        );
        assert!(!out.contains("use std::fmt"), "use must be skipped:\n{out}");
        assert!(
            !out.contains("derive"),
            "attributes must be skipped:\n{out}"
        );
        assert!(
            !out.contains("The engine that runs"),
            "doc comments must be skipped:\n{out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn python_lists_classes_and_one_method_level() {
        let dir = temp_dir("py");
        let path = write_file(
            &dir,
            "engine.py",
            concat!(
                "# a module comment\n",            // 1
                "import os\n",                     // 2
                "\n",                              // 3
                "class Engine:\n",                 // 4
                "    \"\"\"An engine.\"\"\"\n",    // 5
                "    def __init__(self, name):\n", // 6
                "        def hidden():\n",         // 7
                "            return 1\n",          // 8
                "        self._name = name\n",     // 9
                "\n",                              // 10
                "    def start(self):\n",          // 11
                "        return self._name\n",     // 12
                "\n",                              // 13
                "async def main():\n",             // 14
                "    return 0\n",                  // 15
            ),
        );
        let out = run(&path);
        assert_eq!(out.lines().count(), 4, "got:\n{out}");
        assert!(out.contains(&format!("{path}:4: class Engine:")), "{out}");
        assert!(
            out.contains(&format!("{path}:6:     def __init__(self, name):")),
            "{out}"
        );
        assert!(
            out.contains(&format!("{path}:11:     def start(self):")),
            "{out}"
        );
        assert!(
            out.contains(&format!("{path}:14: async def main():")),
            "{out}"
        );
        assert!(
            !out.contains("hidden"),
            "a def at indentation 8 must not be listed:\n{out}"
        );
        assert!(
            !out.contains("import os"),
            "imports must be skipped:\n{out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn javascript_lists_exports_arrows_and_not_methods() {
        let dir = temp_dir("js");
        let path = write_file(
            &dir,
            "store.js",
            concat!(
                "import fs from 'fs';\n",            // 1
                "\n",                                // 2
                "export function load(path) {\n",    // 3
                "  return fs.readFileSync(path);\n", // 4
                "}\n",                               // 5
                "\n",                                // 6
                "export class Store {\n",            // 7
                "  constructor() {\n",               // 8
                "    this.items = [];\n",            // 9
                "  }\n",                             // 10
                "  add(item) {\n",                   // 11
                "    this.items.push(item);\n",      // 12
                "  }\n",                             // 13
                "}\n",                               // 14
                "\n",                                // 15
                "const double = (n) => n * 2;\n",    // 16
                "const cache = {};\n",               // 17
                "\n",                                // 18
                "interface Row {\n",                 // 19
                "  id: number;\n",                   // 20
                "}\n",                               // 21
            ),
        );
        let out = run(&path);
        // export function, export class, the arrow binding, interface.
        assert_eq!(out.lines().count(), 4, "got:\n{out}");
        assert!(
            out.contains(&format!("{path}:3: export function load(path)")),
            "{out}"
        );
        assert!(
            out.contains(&format!("{path}:7: export class Store")),
            "{out}"
        );
        assert!(
            out.contains(&format!("{path}:16: const double = (n) => n * 2;")),
            "an arrow binding is a definition:\n{out}"
        );
        assert!(out.contains(&format!("{path}:19: interface Row")), "{out}");
        for absent in ["constructor", "add(item)", "const cache"] {
            assert!(
                !out.contains(absent),
                "{absent:?} must not be listed:\n{out}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn go_lists_funcs_and_types() {
        let dir = temp_dir("go");
        let path = write_file(
            &dir,
            "engine.go",
            concat!(
                "package main\n",                    // 1
                "\n",                                // 2
                "import \"fmt\"\n",                  // 3
                "\n",                                // 4
                "type Engine struct {\n",            // 5
                "    name string\n",                 // 6
                "}\n",                               // 7
                "\n",                                // 8
                "func New(name string) *Engine {\n", // 9
                "    return &Engine{name: name}\n",  // 10
                "}\n",                               // 11
                "\n",                                // 12
                "func (e *Engine) Start() {\n",      // 13
                "    fmt.Println(e.name)\n",         // 14
                "}\n",                               // 15
            ),
        );
        let out = run(&path);
        assert_eq!(out.lines().count(), 3, "got:\n{out}");
        assert!(out.contains(&format!("{path}:5: type Engine")), "{out}");
        assert!(
            out.contains(&format!("{path}:9: func New(name string) *Engine")),
            "{out}"
        );
        assert!(
            out.contains(&format!("{path}:13: func (e *Engine) Start()")),
            "{out}"
        );
        assert!(
            !out.contains(&format!("{path}:6:")),
            "a struct field at indentation 4 must not be listed:\n{out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn c_lists_the_definition_shape_and_types() {
        let dir = temp_dir("c");
        let path = write_file(
            &dir,
            "add.c",
            concat!(
                "#include <stdio.h>\n",               // 1
                "\n",                                 // 2
                "struct point {\n",                   // 3
                "    int x;\n",                       // 4
                "};\n",                               // 5
                "\n",                                 // 6
                "class Shape {\n",                    // 7
                "};\n",                               // 8
                "\n",                                 // 9
                "int add(int a, int b) {\n",          // 10
                "    return a + b;\n",                // 11
                "}\n",                                // 12
                "\n",                                 // 13
                "int declared_only(int a, int b);\n", // 14
            ),
        );
        let out = run(&path);
        assert_eq!(out.lines().count(), 3, "got:\n{out}");
        assert!(
            out.contains(&format!("{path}:10: int add(int a, int b)")),
            "a column-0 definition ending in {{ and containing ( must be listed:\n{out}"
        );
        assert!(out.contains(&format!("{path}:3: struct point")), "{out}");
        assert!(out.contains(&format!("{path}:7: class Shape")), "{out}");
        for absent in ["#include", "int x;", "declared_only"] {
            assert!(
                !out.contains(absent),
                "{absent:?} must not be listed:\n{out}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unknown_extension_uses_the_generic_column_zero_set() {
        let dir = temp_dir("generic");
        let path = write_file(
            &dir,
            "script.widget",
            concat!(
                "class Widget:\n",    // 1
                "def build(path)\n",  // 2
                "    fn nested()\n",  // 3
                "import os\n",        // 4
                "function run() {\n", // 5
                "struct Node {\n",    // 6
                "defacto\n",          // 7
            ),
        );
        let out = run(&path);
        assert_eq!(out.lines().count(), 4, "got:\n{out}");
        assert!(out.contains(&format!("{path}:1: class Widget:")), "{out}");
        assert!(out.contains(&format!("{path}:2: def build(path)")), "{out}");
        assert!(out.contains(&format!("{path}:5: function run()")), "{out}");
        assert!(out.contains(&format!("{path}:6: struct Node")), "{out}");
        for absent in ["nested", "import os", "defacto"] {
            assert!(
                !out.contains(absent),
                "{absent:?} must not be listed:\n{out}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_without_declarations_says_so() {
        let dir = temp_dir("none");
        let path = write_file(
            &dir,
            "empty.rs",
            concat!(
                "// only comments here\n",
                "use std::fmt;\n",
                "\n",
                "#[cfg(test)]\n",
            ),
        );
        assert_eq!(run(&path), format!("no declarations found in {path}"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_file_says_no_declarations_found() {
        let dir = temp_dir("empty");
        let path = write_file(&dir, "blank.rs", "");
        assert_eq!(run(&path), format!("no declarations found in {path}"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn binary_file_is_refused_by_read_text() {
        let dir = temp_dir("binary");
        let target = dir.join("blob.rs");
        std::fs::write(&target, [0x66, 0x6e, 0x00, 0x01, 0xff, 0xfe]).unwrap();
        let path = target.to_string_lossy().into_owned();
        let err = run_err(&path);
        assert!(err.contains("binary"), "error should mention binary: {err}");
        assert!(
            err.starts_with("list_symbols: "),
            "error should name the tool: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_is_an_error_not_an_empty_list() {
        let dir = temp_dir("missing");
        let path = dir.join("nope.rs").to_string_lossy().into_owned();
        let err = run_err(&path);
        assert!(err.contains("cannot read"), "{err}");
        assert!(err.contains(&path), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn vietnamese_identifiers_survive_intact() {
        let dir = temp_dir("vi");
        let path = write_file(
            &dir,
            "dong_co.rs",
            concat!(
                "// Động cơ hơi nước, chạy bằng than\n",   // 1
                "pub struct ĐộngCơ {\n",                   // 2
                "    tên: String,\n",                      // 3
                "}\n",                                     // 4
                "\n",                                      // 5
                "impl ĐộngCơ {\n",                         // 6
                "    pub fn mới(tên: &str) -> Self {\n",   // 7
                "        Self { tên: tên.to_string() }\n", // 8
                "    }\n",                                 // 9
                "}\n",                                     // 10
            ),
        );
        let out = run(&path);
        assert_eq!(out.lines().count(), 3, "got:\n{out}");
        assert!(
            out.contains(&format!("{path}:2: pub struct ĐộngCơ")),
            "{out}"
        );
        assert!(out.contains(&format!("{path}:6: impl ĐộngCơ")), "{out}");
        assert!(
            out.contains(&format!("{path}:7:     pub fn mới(tên: &str) -> Self")),
            "the declaration line must come back whole:\n{out}"
        );
        assert!(
            !out.contains("Động cơ hơi nước"),
            "a comment must be skipped even in UTF-8:\n{out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn max_lines_truncates_with_the_exact_summary() {
        let dir = temp_dir("max");
        let mut src = String::new();
        for i in 0..8 {
            src.push_str(&format!("fn f{i}() {{\n    let _ = {i};\n}}\n\n"));
        }
        let path = write_file(&dir, "many.rs", &src);
        let out = run_max(&path, 5);
        assert_eq!(
            out.lines().count(),
            6,
            "five entries plus a summary:\n{out}"
        );
        assert!(
            out.contains(&format!("{path}:1: fn f0()")),
            "the head is kept:\n{out}"
        );
        assert!(out.contains("fn f4()"), "{out}");
        assert!(!out.contains("fn f5()"), "the tail is cut:\n{out}");
        assert!(
            out.ends_with("... [truncated at 5 lines — pass maxLines 0 for all]"),
            "wrong or missing summary line:\n{out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn max_lines_zero_lists_everything() {
        let dir = temp_dir("max0");
        let mut src = String::new();
        for i in 0..8 {
            src.push_str(&format!("fn f{i}() {{\n    let _ = {i};\n}}\n\n"));
        }
        let path = write_file(&dir, "many.rs", &src);
        let out = run_max(&path, 0);
        assert_eq!(out.lines().count(), 8, "got:\n{out}");
        assert!(out.contains("fn f7()"), "{out}");
        assert!(!out.contains("truncated"), "nothing was cut:\n{out}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_is_an_error_that_says_pass_a_file() {
        let dir = temp_dir("dir");
        let sub = dir.join("src");
        std::fs::create_dir_all(&sub).unwrap();
        let path = sub.to_string_lossy().into_owned();
        let err = run_err(&path);
        assert_eq!(
            err,
            format!("list_symbols: {path} is a directory, pass a file")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crlf_and_a_missing_final_newline_keep_their_line_numbers() {
        let dir = temp_dir("crlf");
        let path = write_file(
            &dir,
            "windows.rs",
            "use std::fmt;\r\n\r\npub fn first() {\r\n}\r\n\r\npub fn second() {}",
        );
        let out = run(&path);
        assert_eq!(out.lines().count(), 2, "got:\n{out}");
        assert!(out.contains(&format!("{path}:3: pub fn first()")), "{out}");
        assert!(
            out.contains(&format!("{path}:6: pub fn second() {{}}")),
            "{out}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
