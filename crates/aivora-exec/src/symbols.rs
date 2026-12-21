//! The outline of a source file: its declarations, one per line.
//!
//! The outline is a line scan, not a parse. A line is a declaration when the
//! language family the file's extension belongs to says the line opens one:
//!
//! - blank lines and comment lines are never declarations;
//! - a declaration has to be at the indentation its family allows, so a nested
//!   body — a method inside a method, a statement inside a function — is never
//!   mistaken for a top-level one;
//! - Rust's visibility modifier is dropped before the line is matched, so
//!   `pub(crate) fn` and `fn` are recognised the same way, while the text that
//!   comes back is the line as it was written;
//! - the text that comes back keeps the source's own indentation, has its
//!   trailing whitespace trimmed, and loses the opening brace it ends with.
//!
//! How many entries to show, how to announce a cut, and which directory to walk
//! are the caller's business: this lists one path that is already resolved.
//!
//! # Which families are here, and which are deliberately out
//!
//! Rust, Python, JavaScript and TypeScript, Go, C and C++, and Lua (with Luau) —
//! one family per shape of declaration the line scan can recognise.
//!
//! Markdown, C#, Java and Kotlin are deliberately out. Markdown is not code at
//! all: its "declarations" are headings, and telling a heading from a line inside
//! a fenced code block needs a fence-tracking scan rather than a line test. C#,
//! Java and Kotlin put annotations, attributes and modifier stacks on lines of
//! their own above a declaration, and let a signature run over several lines, so
//! a line scan either misses the declaration or lists the decoration; recognising
//! them honestly needs a scan that joins lines, which this crate does not carry.
//! A file with one of their extensions is not silently mistreated: it falls
//! through to the column-zero rule at the end of the table, which lists the
//! handful of forms that happen to be obvious and nothing else.
//!
//! A family that is added later needs a row in [`FAMILIES`] and, at most, one new
//! [`Shape`].

use std::path::Path;

use anyhow::Result;

/// One declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Symbol {
    /// Line number in the file, one-based.
    pub line: usize,
    /// The line as it is shown: the source's own indentation kept, trailing
    /// whitespace trimmed, and a trailing opening brace dropped.
    pub text: String,
}

/// List a file's declarations, in file order.
///
/// The extension comes from the path and is lowercased, so `.RS` and `.rs` behave
/// the same; an extension the table does not know, or none at all, takes the
/// column-zero rule.
///
/// A leading byte-order mark is stripped first, because otherwise it would push
/// the first line off column zero and hide whatever it declares.
///
/// The file is read as text, so a payload that looks binary is an error rather
/// than an empty outline: a caller that asked about one file has to hear that it
/// got nothing, instead of being told the file declares nothing.
pub fn list_symbols(path: &Path) -> Result<Vec<Symbol>> {
    let file = crate::text::read_text(path)?;
    let text = file.text.strip_prefix('\u{feff}').unwrap_or(&file.text);
    let rule = rule_for(path);

    let mut symbols = Vec::new();
    for (index, line) in text.lines().enumerate() {
        if is_declaration(rule, line) {
            symbols.push(Symbol {
                line: index + 1,
                text: render(line),
            });
        }
    }
    Ok(symbols)
}

/// How far a declaration may be indented and still be top level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gate {
    /// It has to start at column zero, which is where the families that lay
    /// declarations out without indentation put them.
    First,
    /// It may be indented by at most this many bytes, one of which is one tab or
    /// one space. A declaration indented further belongs to an enclosing body.
    Within(u8),
}

/// A shape a word list cannot express on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// Nothing beyond the words.
    Plain,
    /// An arrow function bound as a value: `const handler = (v) => v`. The
    /// opening word is `const`, which is not a declaration by itself, so the
    /// arrow is what decides.
    ArrowBinding,
    /// A C-family signature: the line holds a call and ends either by opening a
    /// body (`{`) or by closing its arguments (`)`). A prototype that ends in
    /// `);` matches neither and is not a definition.
    CallSignature,
}

/// What makes a line a declaration in one language family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rule {
    /// Where the family allows a declaration to sit.
    gate: Gate,
    /// Words a declaration opens with, matched as literal prefixes.
    opens: &'static [&'static str],
    /// Words that open a line which looks like a declaration and is not one.
    except: &'static [&'static str],
    /// Shapes that make a declaration out of a line whose opening word says
    /// nothing by itself.
    shape: Shape,
    /// Whether a leading visibility modifier is dropped before matching.
    visibility: bool,
}

/// One language family: the extensions it claims and the rule that recognises its
/// declarations.
struct Family {
    extensions: &'static [&'static str],
    rule: Rule,
}

/// The Rust openers.
///
/// The combinations of `async`, `const`, `unsafe` and `fn` are all prefix tests,
/// so `const fn` and `const unsafe fn` are covered by `const `, while `async fn`
/// and `async unsafe fn` need to be listed because they do not begin with `fn `.
/// The two `impl` forms carry an angle bracket when the line is generic, which is
/// why `impl<` and `unsafe impl<` sit beside `impl ` and `unsafe impl `.
const RUST_OPENS: &[&str] = &[
    "fn ",
    "async fn ",
    "async unsafe fn ",
    "unsafe fn ",
    "extern ",
    "struct ",
    "enum ",
    "trait ",
    "unsafe trait ",
    "impl ",
    "impl<",
    "unsafe impl ",
    "unsafe impl<",
    "mod ",
    "const ",
    "static ",
    "type ",
    "macro_rules! ",
];

const PYTHON_OPENS: &[&str] = &["def ", "async def ", "class "];

const SCRIPT_OPENS: &[&str] = &[
    "export ",
    "function ",
    "async function ",
    "class ",
    "interface ",
    "type ",
    "enum ",
];

const LUA_OPENS: &[&str] = &["local function ", "function ", "export type ", "type "];

const GO_OPENS: &[&str] = &["func ", "type "];

const C_OPENS: &[&str] = &["class ", "struct ", "enum ", "namespace "];

const GENERIC_OPENS: &[&str] = &["fn ", "def ", "class ", "function ", "struct "];

/// The families this crate recognises, in the order they are looked up.
///
/// One row per family, and nothing implicit: an extension that is missing from
/// every row takes [`FALLBACK`].
const FAMILIES: &[Family] = &[
    Family {
        extensions: &["rs"],
        rule: Rule {
            gate: Gate::Within(4),
            opens: RUST_OPENS,
            except: &["use "],
            shape: Shape::Plain,
            visibility: true,
        },
    },
    Family {
        extensions: &["py", "pyi"],
        rule: Rule {
            gate: Gate::Within(4),
            opens: PYTHON_OPENS,
            except: &[],
            shape: Shape::Plain,
            visibility: false,
        },
    },
    Family {
        extensions: &["ts", "tsx", "js", "jsx", "mjs", "cjs"],
        rule: Rule {
            gate: Gate::Within(4),
            opens: SCRIPT_OPENS,
            except: &[],
            shape: Shape::ArrowBinding,
            visibility: false,
        },
    },
    Family {
        extensions: &["lua", "luau"],
        rule: Rule {
            gate: Gate::Within(4),
            opens: LUA_OPENS,
            except: &[],
            shape: Shape::Plain,
            visibility: false,
        },
    },
    Family {
        extensions: &["go"],
        rule: Rule {
            gate: Gate::First,
            opens: GO_OPENS,
            except: &[],
            shape: Shape::Plain,
            visibility: false,
        },
    },
    Family {
        extensions: &["c", "h", "cc", "cpp", "cxx", "hpp", "hxx"],
        rule: Rule {
            gate: Gate::First,
            opens: C_OPENS,
            except: &[],
            shape: Shape::CallSignature,
            visibility: false,
        },
    },
];

/// The rule for a file whose extension no family claims.
const FALLBACK: Rule = Rule {
    gate: Gate::First,
    opens: GENERIC_OPENS,
    except: &[],
    shape: Shape::Plain,
    visibility: false,
};

/// The rule for a path, by its lowercased extension.
fn rule_for(path: &Path) -> &'static Rule {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default();
    FAMILIES
        .iter()
        .find(|family| family.extensions.contains(&extension.as_str()))
        .map_or(&FALLBACK, |family| &family.rule)
}

/// Whether `line` is a declaration under `rule`.
fn is_declaration(rule: &Rule, line: &str) -> bool {
    let trimmed = line.trim_start();
    if trimmed.is_empty() || is_comment(trimmed) {
        return false;
    }
    // Indentation is measured in bytes, so one tab counts as one; the gate is
    // what keeps a body's contents out of the outline.
    let indent = line.len() - trimmed.len();
    if !rule.gate.allows(indent) {
        return false;
    }
    let body = if rule.visibility {
        strip_visibility(trimmed)
    } else {
        trimmed
    };
    if rule.except.iter().any(|word| body.starts_with(word)) {
        return false;
    }
    if rule.opens.iter().any(|word| body.starts_with(word)) {
        return true;
    }
    match rule.shape {
        Shape::Plain => false,
        Shape::ArrowBinding => body.starts_with("const ") && body.contains("=>"),
        Shape::CallSignature => body.contains('(') && (body.ends_with('{') || body.ends_with(')')),
    }
}

impl Gate {
    /// Whether a declaration indented by `indent` bytes is still top level.
    fn allows(self, indent: usize) -> bool {
        match self {
            Gate::First => indent == 0,
            Gate::Within(most) => indent <= usize::from(most),
        }
    }
}

/// Whether a trimmed line is a comment, by the markers the families here use.
///
/// `#` covers Python comments, Rust attributes, shell-style text and the C
/// preprocessor; `//` covers the C-family and script comments; `--` covers Lua.
fn is_comment(trimmed: &str) -> bool {
    trimmed.starts_with("//") || trimmed.starts_with('#') || trimmed.starts_with("--")
}

/// Drop a Rust visibility modifier from the front of a trimmed line, so
/// `pub(crate) fn` and `fn` match the same openers.
///
/// `pub(crate)`, `pub(super)`, `pub(in path)` and a bare `pub` are handled. A
/// `pub` that is not followed by whitespace or `(` is part of a longer
/// identifier such as `public_field`, and is left alone.
fn strip_visibility(line: &str) -> &str {
    if let Some(rest) = line.strip_prefix("pub(") {
        if let Some(close) = rest.find(')') {
            return rest[close + 1..].trim_start();
        }
    }
    if let Some(rest) = line.strip_prefix("pub") {
        if rest.starts_with(char::is_whitespace) {
            return rest.trim_start();
        }
    }
    line
}

/// The line as the outline shows it.
fn render(line: &str) -> String {
    line.trim_end().trim_end_matches('{').trim_end().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::TempDir;

    fn write(dir: &TempDir, name: &str, contents: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, contents).expect("write the fixture");
        path
    }

    /// The rendered text of each declaration, in file order.
    fn texts(path: &Path) -> Vec<String> {
        list_symbols(path)
            .expect("list the symbols")
            .into_iter()
            .map(|symbol| symbol.text)
            .collect()
    }

    /// The line number of each declaration, in file order.
    fn numbers(path: &Path) -> Vec<usize> {
        list_symbols(path)
            .expect("list the symbols")
            .into_iter()
            .map(|symbol| symbol.line)
            .collect()
    }

    #[test]
    fn rust_declarations_come_back_in_file_order() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(
            &dir,
            "sample.rs",
            concat!(
                "//! module docs\n",
                "use std::path::Path;\n",
                "\n",
                "#[derive(Debug)]\n",
                "pub struct Alpha {\n",
                "    field: usize,\n",
                "}\n",
                "\n",
                "pub(crate) fn helper() -> usize {\n",
                "    1\n",
                "}\n",
                "\n",
                "impl Alpha {\n",
                "    fn method(&self) {\n",
                "        let nested = || { 2 };\n",
                "    }\n",
                "}\n",
                "\n",
                "macro_rules! shout {\n",
                "    () => {};\n",
                "}\n",
                "\n",
                "static COUNT: usize = 0;\n",
                "type Alias = Alpha;\n",
                "const LIMIT: usize = 4;\n",
                "mod inner;\n",
            )
            .as_bytes(),
        );

        assert_eq!(
            list_symbols(&path).expect("list the symbols"),
            vec![
                Symbol {
                    line: 5,
                    text: "pub struct Alpha".to_string()
                },
                Symbol {
                    line: 9,
                    text: "pub(crate) fn helper() -> usize".to_string()
                },
                Symbol {
                    line: 13,
                    text: "impl Alpha".to_string()
                },
                Symbol {
                    line: 14,
                    text: "    fn method(&self)".to_string()
                },
                Symbol {
                    line: 19,
                    text: "macro_rules! shout".to_string()
                },
                Symbol {
                    line: 23,
                    // Only a trailing brace goes, so the `;` stays.
                    text: "static COUNT: usize = 0;".to_string()
                },
                Symbol {
                    line: 24,
                    text: "type Alias = Alpha;".to_string()
                },
                Symbol {
                    line: 25,
                    text: "const LIMIT: usize = 4;".to_string()
                },
                Symbol {
                    line: 26,
                    text: "mod inner;".to_string()
                },
            ]
        );
    }

    #[test]
    fn indentation_is_counted_in_bytes_with_a_tab_as_one() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(
            &dir,
            "indent.rs",
            concat!(
                "fn top() {}\n",
                "    fn four_spaces() {}\n",
                "\tfn one_tab() {}\n",
                "\t\tfn two_tabs() {}\n",
            )
            .as_bytes(),
        );
        assert_eq!(
            list_symbols(&path).expect("list the symbols"),
            vec![
                Symbol {
                    line: 1,
                    text: "fn top() {}".to_string()
                },
                Symbol {
                    line: 2,
                    text: "    fn four_spaces() {}".to_string()
                },
                // A tab is one byte, so two tabs are two bytes: still in.
                Symbol {
                    line: 3,
                    text: "\tfn one_tab() {}".to_string()
                },
                Symbol {
                    line: 4,
                    text: "\t\tfn two_tabs() {}".to_string()
                },
            ]
        );
    }

    #[test]
    fn a_deeper_declaration_is_never_listed() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(
            &dir,
            "deep.rs",
            concat!(
                "fn visible() {}\n",
                "        fn eight_spaces() {}\n",
                "            fn twelve_spaces() {}\n",
            )
            .as_bytes(),
        );
        assert_eq!(texts(&path), vec!["fn visible() {}".to_string()]);
        assert_eq!(numbers(&path), vec![1]);

        // The same gate for the other families that allow indentation.
        let python = write(&dir, "deep.py", b"def visible():\n        def inner():\n");
        assert_eq!(texts(&python), vec!["def visible():".to_string()]);

        let script = write(
            &dir,
            "deep.ts",
            b"function visible() {\n        function inner() {\n",
        );
        assert_eq!(texts(&script), vec!["function visible()".to_string()]);

        // Go and C admit nothing but column zero.
        let go = write(
            &dir,
            "deep.go",
            b"func Visible() {}\n    func hidden() {}\n",
        );
        assert_eq!(texts(&go), vec!["func Visible() {}".to_string()]);
    }

    #[test]
    fn the_python_family_is_covered() {
        let dir = TempDir::new().expect("temporary directory");
        let body = concat!(
            "# a comment\n",
            "import os\n",
            "\n",
            "class Handler:\n",
            "    def run(self):\n",
            "        pass\n",
            "\n",
            "async def fetch():\n",
            "    pass\n",
            "\n",
            "def stub(x: int) -> int: ...\n",
        );
        for name in ["a.py", "a.pyi"] {
            let path = write(&dir, name, body.as_bytes());
            assert_eq!(
                texts(&path),
                vec![
                    "class Handler:".to_string(),
                    "    def run(self):".to_string(),
                    "async def fetch():".to_string(),
                    "def stub(x: int) -> int: ...".to_string(),
                ],
                "for {name}"
            );
            assert_eq!(numbers(&path), vec![4, 5, 8, 11], "for {name}");
        }
    }

    #[test]
    fn the_script_family_is_covered() {
        let dir = TempDir::new().expect("temporary directory");
        let body = concat!(
            "import { x } from './x';\n",
            "// a comment\n",
            "export interface Shape {\n",
            "type Id = string;\n",
            "enum Kind { A }\n",
            "const handler = (v: number) => v;\n",
            "const notAFunction = 1;\n",
            "async function load(): Promise<void> {\n",
            "function plain() {\n",
            "class Store {\n",
            "  method() {}\n",
            "}\n",
        );
        let expected = vec![
            "export interface Shape".to_string(),
            "type Id = string;".to_string(),
            "enum Kind { A }".to_string(),
            "const handler = (v: number) => v;".to_string(),
            "async function load(): Promise<void>".to_string(),
            "function plain()".to_string(),
            "class Store".to_string(),
        ];
        for name in ["a.ts", "a.tsx", "a.js", "a.jsx", "a.mjs", "a.cjs", "A.TS"] {
            let path = write(&dir, name, body.as_bytes());
            assert_eq!(texts(&path), expected, "for {name}");
            assert_eq!(numbers(&path), vec![3, 4, 5, 6, 8, 9, 10], "for {name}");
        }
    }

    #[test]
    fn the_lua_family_is_covered() {
        let dir = TempDir::new().expect("temporary directory");
        let body = concat!(
            "-- a comment\n",
            "local function helper()\n",
            "end\n",
            "\n",
            "function Module.run()\n",
            "end\n",
            "\n",
            "export type Options = { a: number }\n",
            "type Alias = string\n",
        );
        let expected = vec![
            "local function helper()".to_string(),
            "function Module.run()".to_string(),
            "export type Options = { a: number }".to_string(),
            "type Alias = string".to_string(),
        ];
        for name in ["a.lua", "a.luau"] {
            let path = write(&dir, name, body.as_bytes());
            assert_eq!(texts(&path), expected, "for {name}");
        }
    }

    #[test]
    fn the_go_family_is_covered() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(
            &dir,
            "main.go",
            concat!(
                "package main\n",
                "\n",
                "// a comment\n",
                "func main() {\n",
                "}\n",
                "\n",
                "func (s *Server) Run() error {\n",
                "}\n",
                "\n",
                "type Server struct {\n",
                "}\n",
            )
            .as_bytes(),
        );
        assert_eq!(
            texts(&path),
            vec![
                "func main()".to_string(),
                "func (s *Server) Run() error".to_string(),
                "type Server struct".to_string(),
            ]
        );
        assert_eq!(numbers(&path), vec![4, 7, 10]);
    }

    #[test]
    fn the_c_family_is_covered() {
        let dir = TempDir::new().expect("temporary directory");
        let body = concat!(
            "#include <stdio.h>\n",
            "\n",
            "namespace geo {\n",
            "class Point {\n",
            "  int area() {\n",
            "  }\n",
            "};\n",
            "\n",
            "struct Pair;\n",
            "enum Kind { A };\n",
            "int main(int argc, char **argv) {\n",
            "}\n",
            "void declared_on_one_line(void)\n",
            "void ends_with_a_semicolon(void);\n",
        );
        let expected = vec![
            "namespace geo".to_string(),
            "class Point".to_string(),
            "struct Pair;".to_string(),
            "enum Kind { A };".to_string(),
            "int main(int argc, char **argv)".to_string(),
            // A definition opens a body and a one-line signature closes its
            // arguments; a prototype ending in `);` does neither.
            "void declared_on_one_line(void)".to_string(),
        ];
        for name in ["a.c", "a.cpp", "a.cc", "a.cxx", "a.h", "a.hpp", "a.hxx"] {
            let path = write(&dir, name, body.as_bytes());
            assert_eq!(texts(&path), expected, "for {name}");
        }
    }

    #[test]
    fn an_unknown_extension_takes_the_column_zero_rule() {
        let dir = TempDir::new().expect("temporary directory");
        let body = concat!(
            "# a comment\n",
            "class Widget\n",
            "  def indented\n",
            "def plain\n",
            "function js_style\n",
            "struct Legacy\n",
            "fn rust_style\n",
            "let not_a_declaration = 1;\n",
        );
        let path = write(&dir, "noext.txt", body.as_bytes());
        assert_eq!(
            texts(&path),
            vec![
                "class Widget".to_string(),
                "def plain".to_string(),
                "function js_style".to_string(),
                "struct Legacy".to_string(),
                "fn rust_style".to_string(),
            ]
        );

        // No extension at all takes the same rule, and so does a language the
        // table deliberately leaves out.
        let makefile = write(&dir, "Makefile", b"def plain\n");
        assert_eq!(texts(&makefile), vec!["def plain".to_string()]);
        let java = write(&dir, "Widget.java", b"class Widget {\n");
        assert_eq!(texts(&java), vec!["class Widget".to_string()]);
    }

    #[test]
    fn a_file_with_no_declarations_yields_nothing() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(
            &dir,
            "quiet.rs",
            b"// only comments\nuse std::fmt;\n\n/* a block comment */\n",
        );
        assert!(list_symbols(&path).expect("list the symbols").is_empty());

        let empty = write(&dir, "empty.rs", b"");
        assert!(list_symbols(&empty).expect("list the symbols").is_empty());
    }

    #[test]
    fn a_missing_file_is_an_error() {
        let dir = TempDir::new().expect("temporary directory");
        let path = dir.path().join("nope.rs");
        let error = list_symbols(&path).expect_err("a missing file must fail");
        assert!(!format!("{error}").is_empty());
    }

    #[test]
    fn a_file_that_looks_binary_is_an_error_not_an_empty_outline() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "blob.rs", b"\x00\x01\x02\xff\xfefn main() {\n");
        assert!(
            list_symbols(&path).is_err(),
            "a payload that looks binary must be reported, not hidden"
        );
    }

    #[test]
    fn a_leading_byte_order_mark_does_not_hide_the_first_line() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(&dir, "bom.rs", "\u{feff}fn main() {\n}\n".as_bytes());
        assert_eq!(
            list_symbols(&path).expect("list the symbols"),
            vec![Symbol {
                line: 1,
                text: "fn main()".to_string()
            }]
        );
    }

    #[test]
    fn crlf_and_a_missing_final_newline_still_work() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(
            &dir,
            "crlf.rs",
            b"fn first() {\r\n}\r\n\r\nstruct Second {\r\n}\r\nfn third() {",
        );
        assert_eq!(
            list_symbols(&path).expect("list the symbols"),
            vec![
                Symbol {
                    line: 1,
                    text: "fn first()".to_string()
                },
                Symbol {
                    line: 4,
                    text: "struct Second".to_string()
                },
                Symbol {
                    line: 6,
                    text: "fn third()".to_string()
                },
            ]
        );
    }

    #[test]
    fn wide_characters_survive_intact() {
        let dir = TempDir::new().expect("temporary directory");
        let path = write(
            &dir,
            "viet.rs",
            concat!(
                "// Ghi chú: tiếng Việt có dấu\n",
                "fn xử_lý_dữ_liệu(đầu_vào: &str) -> String {\n",
                "    đầu_vào.to_string()\n",
                "}\n",
            )
            .as_bytes(),
        );
        assert_eq!(
            list_symbols(&path).expect("list the symbols"),
            vec![Symbol {
                line: 2,
                text: "fn xử_lý_dữ_liệu(đầu_vào: &str) -> String".to_string()
            }]
        );

        let python = write(
            &dir,
            "viet.py",
            "def xử_lý(tham_số):\n    return tham_số\n".as_bytes(),
        );
        assert_eq!(
            list_symbols(&python).expect("list the symbols"),
            vec![Symbol {
                line: 1,
                text: "def xử_lý(tham_số):".to_string()
            }]
        );
    }

    #[test]
    fn an_enormous_declaration_is_kept_whole() {
        let dir = TempDir::new().expect("temporary directory");
        let args = "a: u8, ".repeat(20_000);
        let huge = format!("fn big({args}z: u8) -> String {{");
        let path = write(&dir, "huge.rs", format!("{huge}\n").as_bytes());

        let symbols = list_symbols(&path).expect("list the symbols");
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0].line, 1);
        // The brace and the space before it go, and nothing else does.
        assert_eq!(symbols[0].text, format!("fn big({args}z: u8) -> String"));
        assert_eq!(symbols[0].text.len(), huge.len() - 2);
    }

    #[test]
    fn rust_visibility_is_dropped_before_matching_only() {
        assert!(is_declaration(family_rule("rs"), "fn plain() {}"));
        assert!(is_declaration(family_rule("rs"), "pub fn exported() {}"));
        assert!(is_declaration(
            family_rule("rs"),
            "pub(crate) fn shared() {}"
        ));
        assert!(is_declaration(family_rule("rs"), "pub(super) struct S;"));
        assert!(is_declaration(family_rule("rs"), "pub(in crate::x) mod m;"));
        // A `use` is not a declaration, visible or not.
        assert!(!is_declaration(family_rule("rs"), "pub use std::fmt;"));
        assert!(!is_declaration(
            family_rule("rs"),
            "pub(crate) use crate::x;"
        ));
        // The text that comes back is the line as it was written.
        assert_eq!(render("pub(crate) fn f() {"), "pub(crate) fn f()");

        // An identifier that merely starts with `pub` keeps its text.
        assert_eq!(strip_visibility("public_field: u8"), "public_field: u8");
        assert_eq!(strip_visibility("pub(crate) fn f()"), "fn f()");
        assert_eq!(strip_visibility("pub  struct S"), "struct S");
        assert_eq!(strip_visibility("pub"), "pub", "a bare pub is not a line");
    }

    #[test]
    fn blanks_and_comments_are_skipped_for_every_family() {
        for extension in ["rs", "py", "ts", "lua", "go", "c", "zzz"] {
            let rule = family_rule(extension);
            assert!(!is_declaration(rule, ""), "for {extension}");
            assert!(!is_declaration(rule, "   \t  "), "for {extension}");
            assert!(!is_declaration(rule, "// fn nope() {}"), "for {extension}");
            assert!(!is_declaration(rule, "# fn nope() {}"), "for {extension}");
            assert!(!is_declaration(rule, "-- fn nope() {}"), "for {extension}");
        }
    }

    #[test]
    fn the_table_claims_exactly_the_families_it_understands() {
        // Every claimed extension resolves to the row that claims it.
        for family in FAMILIES {
            for extension in family.extensions {
                let path = PathBuf::from(format!("file.{extension}"));
                assert_eq!(
                    rule_for(&path),
                    &family.rule,
                    "{extension} resolves to the wrong rule"
                );
            }
        }
        // An extension nothing claims takes the fallback.
        for extension in ["txt", "toml", "json", "rs2", "md", "cs", "java", "kt"] {
            let path = PathBuf::from(format!("file.{extension}"));
            assert_eq!(rule_for(&path), &FALLBACK, "{extension} must fall back");
        }
        assert_eq!(rule_for(Path::new("Makefile")), &FALLBACK);
    }

    /// The rule a file with this extension gets, for the unit-level tests.
    fn family_rule(extension: &str) -> &'static Rule {
        rule_for(Path::new(&format!("file.{extension}")))
    }

    #[test]
    fn the_gates_are_the_ones_the_families_promise() {
        assert_eq!(family_rule("rs").gate, Gate::Within(4));
        assert_eq!(family_rule("py").gate, Gate::Within(4));
        assert_eq!(family_rule("js").gate, Gate::Within(4));
        assert_eq!(family_rule("lua").gate, Gate::Within(4));
        assert_eq!(family_rule("go").gate, Gate::First);
        assert_eq!(family_rule("c").gate, Gate::First);
        assert_eq!(family_rule("zzz").gate, Gate::First);

        assert!(Gate::First.allows(0));
        assert!(!Gate::First.allows(1));
        assert!(Gate::Within(4).allows(0));
        assert!(Gate::Within(4).allows(4));
        assert!(!Gate::Within(4).allows(5));
    }
}
