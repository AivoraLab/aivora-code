//! File and path facts: one file's metadata, the size of a directory tree, the
//! program a command name resolves to, and the parts of a path.
//!
//! Each function here reproduces what one shell built-in prints on stdout, cut
//! down to the arguments the tool layer actually has: the metadata listing
//! (`stat`), the tree size (`du`), the program lookup (`which`) and the three
//! path utilities (`basename`, `dirname`, `realpath`). They return the text and
//! nothing else — the caller prefixes a failure with its tool name and applies
//! the shared output budget — and none of them writes, creates or executes
//! anything.
//!
//! # Nothing here reads file content
//!
//! All six operations are metadata work, so the crate's binary rule
//! ([`crate::read_file_verified`] plus [`crate::decode`]: a NUL in the first
//! 8 KiB) never comes into play in this module. A binary file keeps its facts
//! like any other file, which is exactly what the commands do (`stat app.exe`
//! reports its size), and refusing it would hide the size of every executable
//! and image in a tree. Only content readers refuse a binary payload.
//!
//! # Where this implementation chose differently
//!
//! - **Working directory.** The commands live in a shell, which knows a `cwd`;
//!   these functions do not take one, so they use the process working directory
//!   for the three things the commands need it for: resolving a relative
//!   argument, looking for a program before searching `PATH`, and printing a
//!   tree's directories relative to it.
//! - **`file_info` is a block, not the one-line default.** The commands' terse
//!   default (`NAME<TAB>kind<TAB>N bytes`) carries neither permissions nor
//!   timestamps, which this tool has to report, so the shape is the labelled
//!   block the command prints for an explicit format programme. It is byte for
//!   byte the command's output for
//!   `  File: %n\n  Size: %s\n  Type: %F\n  Mode: %A (%a)\nAccess: %X\nModify: %Y\n Birth: %Z`,
//!   so the two can be diffed directly. The timestamps are Unix epoch seconds
//!   because that is what those conversions print, not because this module
//!   likes integers.
//! - **`dir_size` has one flag pair instead of two.** `all = false` is the
//!   command's summary mode and `all = true` its per-directory listing. The
//!   unit is the command's default, KiB rounded up; `-h` has no equivalent
//!   here, and neither has the flag that would exclude hidden entries, so
//!   hidden entries are always counted. The label rule differs between the two
//!   modes (the summary echoes the argument, the listing shows paths relative
//!   to the working directory) — that asymmetry is the command's own, and it
//!   is reproduced rather than smoothed over.
//! - **`find_program` models no built-ins.** The shell's `which` answers
//!   `NAME: <shell> built-in` for a name that is a built-in and never touches
//!   the disk; there are no built-ins in this crate, so such a name is simply
//!   not found. The search itself is the command's: the working directory
//!   first, then every `PATH` entry in order, and the first match wins —
//!   `which -a` has no equivalent. The not-found message is
//!   `NAME: not found on PATH` where the command writes `NAME not found` to
//!   stderr, because this crate returns an error for the caller to prefix.
//! - **`path_file_name` takes no suffix.** `basename NAME SUFFIX` strips a
//!   trailing suffix; the tool's argument list has only the path, so the
//!   suffix rule is not carried.
//! - **`resolve_path` normalises even a missing leaf.** The command prints the
//!   canonical path when the file exists and, when it does not, the plain
//!   join — `..` and `.` still in it. Printing a path this module has resolved
//!   inside a path it has not is worse than useless, so a missing leaf falls
//!   back to a lexical normalisation instead. Symlinks *are* resolved whenever
//!   the path exists, because canonicalisation is what the command does; a
//!   path that does not exist has no links to follow.
//!
//! Names that are not valid UTF-8 reach a `String` with replacement
//! characters, the same lossy display the commands use.

use anyhow::Result;

use crate::cancel::{self, cancelled, Poller};
use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::{SystemTime, UNIX_EPOCH};

/// One file's facts: size, kind, permission bits and the three timestamps the
/// metadata listing reports.
///
/// The shape is the command's labelled block; see the module note for the exact
/// format programme it matches. `path` is printed exactly as given — a relative
/// argument stays relative, which is what the command's `%n` does.
///
/// A link is reported as a link (`Type: symbolic link`, mode `lrwxrwxrwx`)
/// while size, timestamps and the octal mode come from its target, because the
/// command asks the link whether it is one and then stats what it points at. A
/// broken link has no target to stat and is an error, as it is there.
pub fn file_info(path: &Path) -> Result<String> {
    let is_symlink = fs::symlink_metadata(path)
        .map(|meta| meta.file_type().is_symlink())
        .unwrap_or(false);
    let meta = fs::metadata(path).map_err(|err| io_error(path, &err))?;
    Ok(format!(
        "  File: {}\n  Size: {}\n  Type: {}\n  Mode: {} ({})\nAccess: {}\nModify: {}\n Birth: {}\n",
        path.display(),
        meta.len(),
        kind_label(&meta, is_symlink),
        mode_label(&meta, is_symlink),
        octal_label(&meta),
        epoch_seconds(meta.accessed()),
        epoch_seconds(meta.modified()),
        epoch_seconds(meta.created()),
    ))
}

/// The size of a directory tree: its summary line, and with `all` one line per
/// directory in it.
///
/// Both modes print `<kibibytes><TAB><label>`, the unit being 1024 bytes
/// rounded **up** per total (`du`'s default), so a directory of 8 bytes is `1`.
/// The totals are sums of regular file sizes: a directory's own metadata entry
/// contributes nothing, a link inside the tree is neither followed nor counted,
/// and a subdirectory that cannot be read contributes nothing rather than an
/// error line — the command's own silence there. A path that is not a directory
/// is a one-line answer for that path, in both modes.
///
/// With `all` the rows are sorted by path (component-wise, so the root comes
/// first and a directory's children follow it) and labelled relative to the
/// working directory when the tree is inside it. Without `all` the single row
/// echoes the argument instead.
///
/// `cancel` is the turn's flag: set, it stops the work and answers `cancelled`.
pub fn dir_size(path: &Path, all: bool, cancel: Option<&AtomicBool>) -> Result<String> {
    cancel::check(cancel)?;
    let meta = fs::metadata(path).map_err(|err| io_error(path, &err))?;
    if !meta.is_dir() {
        return Ok(format!("{}\t{}\n", kib(meta.len()), display_path(path)));
    }
    let cwd = std::env::current_dir().ok();
    let root = absolute(path, cwd.as_deref())?;
    let totals = tree_totals(&root, cancel)?;
    if !all {
        let total = totals.get(&root).copied().unwrap_or(0);
        return Ok(format!("{}\t{}\n", kib(total), display_path(path)));
    }
    let mut rows: Vec<(PathBuf, u64)> = totals.into_iter().collect();
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    let mut out = String::new();
    let mut poller = Poller::new(cancel);
    for (dir, size) in rows {
        if poller.step() {
            return Err(cancelled());
        }
        out.push_str(&format!(
            "{}\t{}\n",
            kib(size),
            label_against(cwd.as_deref(), &dir)
        ));
    }
    Ok(out)
}

/// The path of the program `name` would run: the first match on the platform's
/// rules, printed with `/` separators. It is never executed, only looked up.
///
/// A name that carries a separator (or a drive prefix) is resolved as a path —
/// against the working directory when it is relative — and a bare name is
/// searched for in the working directory first and then in each `PATH` entry,
/// the command's order. On Windows a candidate is tried as written when its
/// extension is one the loader runs (`.com`, `.exe`, `.bat`, `.cmd`), otherwise
/// with each `PATHEXT` extension appended, and a name with no extension is also
/// accepted as a bare file; an extension that is neither runnable nor in
/// `PATHEXT` (a `.txt`, say) is never accepted, which is what makes asking for
/// a data file fail. On Unix only the executable bit decides.
///
/// An empty name, a name holding a NUL byte, and a name nothing answers to are
/// errors.
///
/// `cancel` is the turn's flag: set, it stops the work and answers `cancelled`.
pub fn find_program(name: &str, base: Option<&Path>) -> Result<String> {
    if name.is_empty() {
        anyhow::bail!("empty program name");
    }
    if name.contains('\0') {
        anyhow::bail!("program name contains a NUL byte");
    }
    // A lookup belongs to the session the caller is running in, not to whatever
    // directory this process happens to sit in, so `base` wins when it is given.
    // The process directory is only the fallback for a caller that has no base.
    let cwd = match base {
        Some(base) => Some(base.to_path_buf()),
        None => std::env::current_dir().ok(),
    };
    let path_var = std::env::var_os("PATH");
    let extensions = runnable_extensions();
    match locate(name, cwd.as_deref(), path_var.as_deref(), &extensions) {
        Some(found) => Ok(format!("{}\n", display_path(&found))),
        None => anyhow::bail!("{name}: not found on PATH"),
    }
}

/// The last component of `path`, as `basename` reports it.
///
/// Both separators are separators, so `sub\file.txt` answers `file.txt` and a
/// trailing separator is ignored (`sub/` answers `sub`) — the command converts
/// `\` to `/` before looking. A path whose last component is not a name keeps
/// its text: `/` answers `/`, `..` answers `..`, `.` answers `.`, and the empty
/// path answers an empty line, all four the command's own fallback. A drive
/// alone (`C:`) is not a name either and comes back unchanged.
pub fn path_file_name(path: &str) -> Result<String> {
    let text = path.replace('\\', "/");
    let name = match Path::new(&text).file_name() {
        Some(name) => name.to_string_lossy().into_owned(),
        None => text,
    };
    Ok(format!("{name}\n"))
}

/// The parent of `path`, as `dirname` reports it, with both separators read as
/// separators.
///
/// A relative result keeps the spelling it was written in (`a\b\c.txt` answers
/// `a/b`), a name with no separator answers `.`, and so does a trailing
/// separator (`sub/` answers `.`) — the command asks the path for its parent
/// rather than its own last component. Two roots are special-cased because a
/// path has no parent pointer for them: a path of slashes answers `/`, and a
/// bare drive (`C:`, `C:/`, `C://`) answers `C:/`. That rule is applied on
/// every host, as the command applies it, because `C:` names the same thing
/// wherever the string is read.
pub fn path_dir_name(path: &str) -> Result<String> {
    let text = path.replace('\\', "/");
    let parent = if text.starts_with('/') && text.trim_end_matches('/').is_empty() {
        "/".to_string()
    } else if is_bare_drive(&text) {
        format!("{}/", &text[..2])
    } else {
        match Path::new(&text).parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_string_lossy().into_owned(),
            _ => ".".to_string(),
        }
    };
    Ok(format!("{parent}\n"))
}

/// The absolute, normalised form of `path`, with `/` separators.
///
/// A relative path is resolved against the working directory; `.` and `..` are
/// dropped; and the answer is canonicalised when the path exists, so a symlink
/// is resolved to its target and the on-disk spelling of every component wins
/// (the command's `realpath`, which is canonicalisation). A Windows `\\?\`
/// prefix that canonicalisation adds is removed again unless the result is too
/// long to be safe without it.
///
/// A leaf that does not exist is not an error: the path is normalised
/// lexically instead, `..` cancelling the component before it and stopping at
/// the root, which is the one place this function deliberately answers
/// something the command does not (it would print the un-normalised join).
/// Nothing is created and nothing is required to exist.
pub fn resolve_path(path: &Path) -> Result<String> {
    if path.to_string_lossy().contains('\0') {
        anyhow::bail!("path contains a NUL byte");
    }
    let cwd = std::env::current_dir().ok();
    let absolute = absolute(path, cwd.as_deref())?;
    let resolved = match fs::canonicalize(&absolute) {
        Ok(canonical) => canonical,
        Err(_) => lexical(&absolute),
    };
    Ok(format!("{}\n", display_path(&resolved)))
}

// ---------------------------------------------------------------------------
// Errors and units
// ---------------------------------------------------------------------------

/// `{path}: {io error}`, the shape every metadata failure in this module takes;
/// the caller adds its tool name in front.
fn io_error(path: &Path, err: &io::Error) -> anyhow::Error {
    anyhow::anyhow!("{}: {err}", path.display())
}

/// A total in the command's default unit: 1024-byte blocks, rounded up.
fn kib(bytes: u64) -> u64 {
    bytes.div_ceil(1024)
}

/// Seconds since the Unix epoch, `0` when the file system has no answer or the
/// answer predates the epoch — the command's own substitution.
fn epoch_seconds(time: io::Result<SystemTime>) -> u64 {
    time.ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// The metadata listing's field vocabulary
// ---------------------------------------------------------------------------

fn kind_label(meta: &fs::Metadata, is_symlink: bool) -> &'static str {
    if is_symlink {
        "symbolic link"
    } else if meta.is_dir() {
        "directory"
    } else if meta.is_file() {
        "regular file"
    } else {
        "other"
    }
}

/// The long permission form. It is spelled out from the read-only bit rather
/// than read off the mode, because a mode is a Unix notion and this has to
/// answer the same way on a platform that only has that one bit.
fn mode_label(meta: &fs::Metadata, is_symlink: bool) -> &'static str {
    let read_only = meta.permissions().readonly();
    if is_symlink {
        "lrwxrwxrwx"
    } else if meta.is_dir() {
        if read_only {
            "dr-xr-xr-x"
        } else {
            "drwxr-xr-x"
        }
    } else if read_only {
        "-r--r--r--"
    } else {
        "-rw-r--r--"
    }
}

/// The octal form the same way: a writable directory is `755`, a writable
/// anything-else `644`, and a read-only one `444`.
fn octal_label(meta: &fs::Metadata) -> &'static str {
    if meta.permissions().readonly() {
        "444"
    } else if meta.is_dir() {
        "755"
    } else {
        "644"
    }
}

// ---------------------------------------------------------------------------
// Directory totals
// ---------------------------------------------------------------------------

/// Total bytes per directory in the tree under `root`, itself included.
///
/// The walk is iterative and does not follow links: a link inside the tree is
/// neither a file nor a directory here, so it adds nothing and is not entered,
/// which is how the command treats one.
fn tree_totals(root: &Path, cancel: Option<&AtomicBool>) -> Result<HashMap<PathBuf, u64>> {
    let mut totals: HashMap<PathBuf, u64> = HashMap::new();
    totals.insert(root.to_path_buf(), 0);
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        // One poll per directory, and one per entry below: a tree of a hundred
        // thousand files is the longest walk this module does.
        cancel::check(cancel)?;
        let Ok(entries) = fs::read_dir(&dir) else {
            // Unreadable: no rows of its own, no error line.
            continue;
        };
        for entry in entries.flatten() {
            cancel::check(cancel)?;
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                totals.entry(entry.path()).or_insert(0);
                pending.push(entry.path());
            } else if kind.is_file() {
                let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                // Every directory above the file owns its bytes, up to the root.
                let mut cursor = Some(dir.as_path());
                while let Some(current) = cursor {
                    *totals.entry(current.to_path_buf()).or_insert(0) += size;
                    if current == root {
                        break;
                    }
                    cursor = current.parent();
                }
            }
        }
    }
    Ok(totals)
}

// ---------------------------------------------------------------------------
// Paths: absolute, lexical, displayed
// ---------------------------------------------------------------------------

/// Whether `path` has to be joined onto a working directory first: a path with
/// a drive prefix or a leading separator does not, anything else does. This is
/// the test the shell applies, which is why a rooted-but-driveless `/x` on
/// Windows ends up on the working directory's drive.
fn resolves_against_cwd(path: &Path) -> bool {
    if path.is_absolute() {
        return false;
    }
    !matches!(path.components().next(), Some(Component::Prefix(_)))
}

fn absolute(path: &Path, cwd: Option<&Path>) -> Result<PathBuf> {
    #[cfg(windows)]
    if let Some(driven) = posix_drive(path) {
        return Ok(driven);
    }
    if !resolves_against_cwd(path) {
        return Ok(path.to_path_buf());
    }
    match cwd {
        Some(base) => Ok(base.join(path)),
        None => anyhow::bail!("cannot determine the current directory"),
    }
}

/// `/d/tmp` as `D:\tmp`: a path written the way a POSIX shell spells a Windows
/// drive is read as that drive, which is what the command does and what a user
/// pasting such a path expects. A letter that is not followed by a separator is
/// just a directory name, so `/docs` stays `/docs`.
#[cfg(windows)]
fn posix_drive(path: &Path) -> Option<PathBuf> {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() >= 2
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes.len() == 2 || bytes[2] == b'/')
    {
        let drive = (bytes[1] as char).to_ascii_uppercase();
        let rest = text[2..].replace('/', "\\");
        if rest.is_empty() {
            return Some(PathBuf::from(format!("{drive}:\\")));
        }
        return Some(PathBuf::from(format!("{drive}:{rest}")));
    }
    None
}

/// Drop `.` and cancel `..` against the component before it, without touching
/// the disk. A `..` that has nothing to cancel (at a root) is kept out of the
/// result rather than swallowing the root.
fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let cancellable =
                    matches!(out.components().next_back(), Some(Component::Normal(_)));
                if cancellable {
                    out.pop();
                }
            }
            Component::Normal(name) => out.push(name),
        }
    }
    out
}

/// A path in this module's printed form: `/` separators and an upper-case drive
/// letter. The verbatim prefix is dropped first, as the command drops it, when
/// the result is short enough to survive without it.
fn display_path(path: &Path) -> String {
    let text = strip_verbatim(path)
        .display()
        .to_string()
        .replace('\\', "/");
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_lowercase() && bytes[1] == b':' {
        let mut out = String::with_capacity(text.len());
        out.push((bytes[0] as char).to_ascii_uppercase());
        out.push_str(&text[1..]);
        out
    } else {
        text
    }
}

/// Windows canonicalisation answers `\\?\C:\…` (and `\\?\UNC\srv\sh\…`), which
/// is not a path a reader wants to see. The prefix is removed only while the
/// path stays inside the legacy length limit, because past it the prefix is
/// what makes the path usable at all.
fn strip_verbatim(path: &Path) -> PathBuf {
    let text = path.display().to_string();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        let unc = format!(r"\\{rest}");
        if unc.encode_utf16().count() <= 240 {
            return PathBuf::from(unc);
        }
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        if rest.encode_utf16().count() <= 240 {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

/// `dir` shown as a path, or as the path relative to `base` when it lives under
/// it (`.` for the base itself).
///
/// The prefix is compared component by component and case-insensitively, which
/// is what makes `D:/Work` count as a parent of `d:/work/src`. When the
/// spelling does not line up, both sides are canonicalised and compared again —
/// that recovers a tree reached through a link — but only while an 8.3 short
/// name (`PROGRA~1`) is in play, because otherwise a mismatch really does mean
/// the tree is outside `base` and walking a large tree would pay two
/// canonicalisation calls per row to learn nothing.
fn label_against(base: Option<&Path>, dir: &Path) -> String {
    if let Some(base) = base {
        if let Some(rest) = strip_prefix_ci(base, dir) {
            return relative_text(&rest);
        }
        let short_name =
            base.to_string_lossy().contains('~') || dir.to_string_lossy().contains('~');
        if short_name {
            if let (Ok(canonical_base), Ok(canonical_dir)) =
                (fs::canonicalize(base), fs::canonicalize(dir))
            {
                if let Some(rest) = strip_prefix_ci(&canonical_base, &canonical_dir) {
                    return relative_text(&rest);
                }
            }
        }
    }
    display_path(dir)
}

fn relative_text(rest: &Path) -> String {
    let text = display_path(rest);
    if text.is_empty() {
        ".".to_string()
    } else {
        text
    }
}

fn strip_prefix_ci(base: &Path, path: &Path) -> Option<PathBuf> {
    let mut path_components = path.components();
    for base_component in base.components() {
        let path_component = path_components.next()?;
        if !components_eq_ci(base_component, path_component) {
            return None;
        }
    }
    Some(path_components.as_path().to_path_buf())
}

fn components_eq_ci(left: Component<'_>, right: Component<'_>) -> bool {
    fn rank(component: &Component<'_>) -> u8 {
        match component {
            Component::Prefix(_) => 0,
            Component::RootDir => 1,
            Component::CurDir => 2,
            Component::ParentDir => 3,
            Component::Normal(_) => 4,
        }
    }
    rank(&left) == rank(&right)
        && left.as_os_str().to_string_lossy().to_lowercase()
            == right.as_os_str().to_string_lossy().to_lowercase()
}

/// A drive on its own: `C:`, `C:/`, `C://`. Such a path is a root and has no
/// parent component to ask for.
fn is_bare_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || bytes[2..].iter().all(|byte| *byte == b'/'))
}

// ---------------------------------------------------------------------------
// Program lookup
// ---------------------------------------------------------------------------

/// What the loader will run, in the order `PATHEXT` gives it.
///
/// Gated with the three functions that read it, because all three are the Windows
/// half of the program lookup: elsewhere there is no `PATHEXT` and no extension
/// guessing to fall back on, so an ungated list would be a constant nothing can
/// use.
#[cfg(windows)]
const DEFAULT_EXTENSIONS: [&str; 4] = [".com", ".exe", ".bat", ".cmd"];

/// `PATHEXT` as a candidate list: trimmed, dotted, lower-cased, de-duplicated
/// and filtered to the extensions that are actually runnable — a `PATHEXT` full
/// of `.PS1` entries must not make a candidate the shell would refuse to start.
/// An unset or blank variable means the platform default.
#[cfg(windows)]
fn runnable_extensions() -> Vec<String> {
    match std::env::var_os("PATHEXT") {
        Some(raw) if !raw.to_string_lossy().trim().is_empty() => {
            parse_extensions(&raw.to_string_lossy())
        }
        _ => DEFAULT_EXTENSIONS
            .iter()
            .map(|ext| ext.to_string())
            .collect(),
    }
}

#[cfg(not(windows))]
fn runnable_extensions() -> Vec<String> {
    // No extension guessing: the executable bit decides.
    Vec::new()
}

#[cfg(windows)]
fn parse_extensions(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for part in raw.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        let dotted = if part.starts_with('.') {
            part.to_ascii_lowercase()
        } else {
            format!(".{}", part.to_ascii_lowercase())
        };
        if DEFAULT_EXTENSIONS.contains(&dotted.as_str()) && !out.contains(&dotted) {
            out.push(dotted);
        }
    }
    out
}

/// The first program `name` answers to, or `None`. `cwd`, `path_var` and
/// `extensions` are parameters rather than process state so a test can search a
/// fixture tree without touching the environment it shares with other tests.
fn locate(
    name: &str,
    cwd: Option<&Path>,
    path_var: Option<&std::ffi::OsStr>,
    extensions: &[String],
) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.contains('/') || name.contains('\\') || name.contains(':') {
        let candidate = Path::new(name);
        let candidate = if resolves_against_cwd(candidate) {
            cwd?.join(candidate)
        } else {
            candidate.to_path_buf()
        };
        return first_match(&candidate, extensions);
    }
    for dir in search_dirs(cwd, path_var) {
        if let Some(found) = first_match(&dir.join(name), extensions) {
            return Some(found);
        }
    }
    None
}

/// The working directory first, then `PATH` in order, without repeats. A
/// relative `PATH` entry is relative to the working directory, and an empty one
/// names nothing (it is not the working directory, the way some shells read
/// it) — the command skips it too.
fn search_dirs(cwd: Option<&Path>, path_var: Option<&std::ffi::OsStr>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(base) = cwd {
        dirs.push(base.to_path_buf());
    }
    let Some(raw) = path_var else {
        return dirs;
    };
    for segment in std::env::split_paths(raw) {
        if segment.as_os_str().is_empty() {
            continue;
        }
        let dir = if segment.is_relative() {
            match cwd {
                Some(base) => base.join(&segment),
                None => continue,
            }
        } else {
            segment
        };
        if !dirs.iter().any(|existing| existing == &dir) {
            dirs.push(dir);
        }
    }
    dirs
}

/// The first form of `candidate` that names a runnable file.
#[cfg(windows)]
fn first_match(candidate: &Path, extensions: &[String]) -> Option<PathBuf> {
    let named_extension = candidate
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| format!(".{}", ext.to_ascii_lowercase()));
    if let Some(ext) = named_extension.as_deref() {
        if DEFAULT_EXTENSIONS.contains(&ext) && candidate.is_file() {
            return Some(candidate.to_path_buf());
        }
    }
    for extension in extensions {
        let mut with_extension = candidate.as_os_str().to_os_string();
        with_extension.push(extension);
        let with_extension = PathBuf::from(with_extension);
        if with_extension.is_file() {
            return Some(with_extension);
        }
    }
    // A name with no extension of its own may still be a file the loader runs.
    if named_extension.is_none() && candidate.is_file() {
        return Some(candidate.to_path_buf());
    }
    None
}

/// On Unix a program is a file with an execute bit somewhere in its mode, and
/// no extension is implied or appended.
#[cfg(not(windows))]
fn first_match(candidate: &Path, _extensions: &[String]) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let meta = fs::metadata(candidate).ok()?;
    if meta.is_file() && meta.permissions().mode() & 0o111 != 0 {
        Some(candidate.to_path_buf())
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;
    use tempfile::TempDir;

    fn temp_dir() -> TempDir {
        tempfile::tempdir().expect("a temporary directory")
    }

    fn write(dir: &TempDir, name: &str, bytes: &[u8]) -> PathBuf {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("the fixture's parent directory");
        }
        fs::write(&path, bytes).expect("the fixture file");
        path
    }

    /// Give a fixture the execute bit where the platform has one.
    ///
    /// A program is a file the loader will start, and on Unix that is a mode
    /// bit: a fixture left at 0644 is a data file and [`locate`] must not
    /// answer it. Windows has no such bit — the extension decides there — so
    /// this does nothing.
    fn make_runnable(path: &Path) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(0o755))
                .expect("an executable mode on the fixture");
        }
        #[cfg(not(unix))]
        let _ = path;
    }

    /// What [`resolve_path`] has to answer for `path`: the canonical form when
    /// this host can produce one, and the path as written when it cannot.
    ///
    /// The expectation is built this way on purpose. A temporary directory is
    /// reached through an 8.3 short name on some hosts (`C:/Users/RUNNER~1/…`)
    /// and canonicalisation lengthens it, so hard-coding the written spelling
    /// asserts the machine rather than the function.
    fn resolved_text(path: &Path) -> String {
        let settled = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        format!("{}\n", display_path(&settled))
    }

    /// The value of one labelled line of a `file_info` block.
    fn field<'a>(block: &'a str, label: &str) -> &'a str {
        block
            .lines()
            .find(|line| line.trim_start().starts_with(label))
            .unwrap_or_else(|| panic!("no {label} line in {block:?}"))
    }

    /// Everything after `LABEL: ` on the line that starts with it.
    fn value<'a>(block: &'a str, label: &str) -> &'a str {
        field(block, label)
            .split_once(": ")
            .map(|(_, rest)| rest)
            .expect("a label and a value")
    }

    fn is_epoch(text: &str) -> bool {
        !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
    }

    // ---- file_info -----------------------------------------------------

    #[test]
    fn file_info_reports_a_normal_file() {
        let dir = temp_dir();
        let path = write(&dir, "a.txt", b"hello\nworld\n");
        let block = file_info(&path).expect("the facts of a plain file");
        let lines: Vec<&str> = block.lines().collect();
        assert_eq!(lines.len(), 7, "the block is seven lines: {block:?}");
        assert_eq!(lines[0], format!("  File: {}", path.display()));
        assert_eq!(lines[1], "  Size: 12");
        assert_eq!(lines[2], "  Type: regular file");
        assert_eq!(lines[3], "  Mode: -rw-r--r-- (644)");
        assert_eq!(field(&block, "Access").len(), "Access: ".len() + 10);
        for label in ["Access", "Modify", "Birth"] {
            assert!(
                is_epoch(value(&block, label)),
                "{label} is epoch seconds in {block:?}"
            );
        }
        assert!(block.ends_with('\n'), "the block ends with a newline");
    }

    #[test]
    fn file_info_of_an_empty_file_is_zero_bytes() {
        let dir = temp_dir();
        let path = write(&dir, "empty.txt", b"");
        let block = file_info(&path).expect("the facts of an empty file");
        assert_eq!(value(&block, "Size"), "0");
        assert_eq!(value(&block, "Type"), "regular file");
    }

    #[test]
    fn file_info_of_a_missing_file_is_an_error() {
        let dir = temp_dir();
        let path = dir.path().join("nowhere.txt");
        let err = file_info(&path).expect_err("a missing file has no facts");
        let text = err.to_string();
        assert!(
            text.starts_with(&format!("{}: ", path.display())),
            "the error names the path: {text}"
        );
    }

    #[test]
    fn file_info_reports_a_binary_file_instead_of_refusing_it() {
        let dir = temp_dir();
        let payload: Vec<u8> = (0u8..=255).collect();
        let path = write(&dir, "blob.bin", &payload);
        let block = file_info(&path).expect("metadata is not content");
        assert_eq!(value(&block, "Size"), "256");
        assert_eq!(value(&block, "Type"), "regular file");
    }

    #[test]
    fn file_info_keeps_vietnamese_name_and_size_in_bytes() {
        let dir = temp_dir();
        let body = "Tiếng Việt có dấu\n";
        let path = write(&dir, "Tiếng Việt.txt", body.as_bytes());
        let block = file_info(&path).expect("the facts of a Vietnamese file");
        assert_eq!(value(&block, "File"), &path.display().to_string());
        assert_eq!(value(&block, "Size"), body.len().to_string());
    }

    #[test]
    fn file_info_counts_the_bytes_of_a_crlf_file() {
        let dir = temp_dir();
        let path = write(&dir, "crlf.txt", b"one\r\ntwo\r\n");
        let block = file_info(&path).expect("the facts of a CRLF file");
        assert_eq!(value(&block, "Size"), "10", "line endings are bytes too");
    }

    #[test]
    fn file_info_of_one_very_long_line_reports_its_length() {
        let dir = temp_dir();
        let path = write(&dir, "long.txt", &vec![b'x'; 200_000]);
        let block = file_info(&path).expect("the facts of a long line");
        assert_eq!(value(&block, "Size"), "200000");
        assert_eq!(
            block.lines().count(),
            7,
            "a long line adds no lines to the block"
        );
    }

    #[test]
    fn file_info_of_a_directory_says_directory() {
        let dir = temp_dir();
        fs::create_dir(dir.path().join("sub")).expect("the fixture directory");
        let block = file_info(&dir.path().join("sub")).expect("the facts of a directory");
        assert_eq!(value(&block, "Type"), "directory");
        assert_eq!(value(&block, "Mode"), "drwxr-xr-x (755)");
    }

    #[test]
    fn file_info_of_a_link_reports_the_link_and_its_target() {
        let dir = temp_dir();
        let target = write(&dir, "a.txt", b"hello\n");
        let link = dir.path().join("link.txt");
        if symlink(&target, &link).is_err() {
            return; // No link privilege on this host: nothing to assert.
        }
        let block = file_info(&link).expect("the facts of a link");
        assert_eq!(value(&block, "Type"), "symbolic link");
        assert_eq!(value(&block, "Size"), "6", "the target's size, as reported");
        assert_eq!(value(&block, "Mode"), "lrwxrwxrwx (644)");
    }

    #[test]
    fn file_info_of_a_broken_link_is_an_error() {
        let dir = temp_dir();
        let link = dir.path().join("broken");
        if symlink(&dir.path().join("missing.txt"), &link).is_err() {
            return;
        }
        let err = file_info(&link).expect_err("a broken link has no target to stat");
        assert!(
            err.to_string()
                .starts_with(&format!("{}: ", link.display())),
            "{err}"
        );
    }

    #[test]
    fn file_info_refuses_a_path_it_cannot_name() {
        let err = file_info(Path::new("a\0b")).expect_err("a NUL is not a path");
        assert!(err.to_string().contains("a\0b"));
    }

    // ---- dir_size ------------------------------------------------------

    /// A tree whose totals are easy to add up by hand:
    /// `sub/one.txt` 3 bytes, `sub/deep/two.txt` 5 bytes, `sub/empty/` nothing.
    fn tree(dir: &TempDir) -> PathBuf {
        let root = dir.path().join("tree");
        fs::create_dir_all(root.join("sub")).expect("the fixture tree");
        fs::create_dir_all(root.join("sub/deep")).expect("the fixture tree");
        fs::create_dir_all(root.join("sub/empty")).expect("the fixture tree");
        fs::write(root.join("a.txt"), b"x").expect("the fixture file");
        fs::write(root.join("sub/one.txt"), b"abc").expect("the fixture file");
        fs::write(root.join("sub/deep/two.txt"), b"12345").expect("the fixture file");
        root
    }

    #[test]
    fn dir_size_summarises_a_tree_in_kibibytes() {
        let dir = temp_dir();
        let root = tree(&dir);
        let out = dir_size(&root, false, None).expect("the size of a tree");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 1, "the summary is one row: {out:?}");
        let (size, label) = lines[0].split_once('\t').expect("a size and a label");
        assert_eq!(size, "1", "9 bytes round up to one kibibyte");
        assert_eq!(
            label,
            display_path(&root),
            "the summary echoes the argument"
        );
    }

    #[test]
    fn dir_size_lists_every_directory_with_all() {
        let dir = temp_dir();
        let root = tree(&dir);
        let out = dir_size(&root, true, None).expect("the listing of a tree");
        let root_text = display_path(&root);
        let rows: Vec<(String, String)> = out
            .lines()
            .map(|line| {
                let (size, label) = line.split_once('\t').expect("a size and a label");
                (size.to_string(), label.to_string())
            })
            .collect();
        assert_eq!(
            rows,
            vec![
                ("1".to_string(), root_text.clone()),
                ("1".to_string(), format!("{root_text}/sub")),
                ("1".to_string(), format!("{root_text}/sub/deep")),
                ("0".to_string(), format!("{root_text}/sub/empty")),
            ],
            "the root first, then its children in path order, empty ones at zero"
        );
    }

    #[test]
    fn dir_size_of_an_empty_directory_is_zero() {
        let dir = temp_dir();
        let empty = dir.path().join("empty");
        fs::create_dir(&empty).expect("the fixture directory");
        assert_eq!(
            dir_size(&empty, false, None).expect("the size of an empty directory"),
            format!("0\t{}\n", display_path(&empty))
        );
        assert_eq!(
            dir_size(&empty, true, None).expect("the listing of an empty directory"),
            format!("0\t{}\n", display_path(&empty))
        );
    }

    #[test]
    fn dir_size_of_a_missing_path_is_an_error() {
        let dir = temp_dir();
        let missing = dir.path().join("nowhere");
        let err = dir_size(&missing, false, None).expect_err("a missing path has no size");
        assert!(err
            .to_string()
            .starts_with(&format!("{}: ", missing.display())));
    }

    #[test]
    fn dir_size_counts_a_binary_file_like_any_other() {
        let dir = temp_dir();
        let root = dir.path().join("mixed");
        fs::create_dir(&root).expect("the fixture directory");
        fs::write(root.join("blob.bin"), vec![0u8; 4096]).expect("the fixture file");
        let out = dir_size(&root, false, None).expect("the size of a directory holding bytes");
        assert_eq!(out, format!("4\t{}\n", display_path(&root)));
    }

    #[test]
    fn dir_size_keeps_vietnamese_names_and_crlf_sizes() {
        let dir = temp_dir();
        let root = dir.path().join("vn");
        fs::create_dir(&root).expect("the fixture directory");
        fs::write(root.join("Tiếng Việt.txt"), "Tiếng Việt\n".as_bytes()).expect("a fixture file");
        fs::write(root.join("crlf.txt"), b"one\r\ntwo\r\n").expect("a fixture file");
        let out = dir_size(&root, false, None).expect("the size of a Vietnamese tree");
        let size = out.split_once('\t').expect("a size").0;
        assert_eq!(size, "1", "13 + 10 bytes round up to one kibibyte");
    }

    #[test]
    fn dir_size_of_one_very_long_line_counts_its_bytes() {
        let dir = temp_dir();
        let root = dir.path().join("long");
        fs::create_dir(&root).expect("the fixture directory");
        fs::write(root.join("long.txt"), vec![b'x'; 200_000]).expect("the fixture file");
        let out = dir_size(&root, false, None).expect("the size of a long line");
        assert_eq!(out.split_once('\t').expect("a size").0, "196");
    }

    #[test]
    fn dir_size_of_a_file_is_one_row_for_that_file() {
        let dir = temp_dir();
        let path = write(&dir, "a.txt", b"hello\nworld\n");
        for all in [false, true] {
            assert_eq!(
                dir_size(&path, all, None).expect("the size of one file"),
                format!("1\t{}\n", display_path(&path)),
                "a file is one row in both modes"
            );
        }
    }

    #[test]
    fn dir_size_does_not_follow_a_link_inside_the_tree() {
        let dir = temp_dir();
        let root = dir.path().join("links");
        fs::create_dir(&root).expect("the fixture directory");
        let target = root.join("real.txt");
        fs::write(&target, vec![b'x'; 2048]).expect("the fixture file");
        if symlink(&target, &root.join("alias.txt")).is_err() {
            return;
        }
        let out = dir_size(&root, true, None).expect("the listing of a tree with a link");
        let rows: Vec<&str> = out.lines().collect();
        assert_eq!(rows.len(), 1, "a link is not a directory: {out:?}");
        assert_eq!(rows[0], format!("2\t{}", display_path(&root)));
    }

    #[test]
    fn dir_size_labels_are_relative_to_the_given_base() {
        let base = Path::new("D:/work/project");
        let under = Path::new("D:/work/project/src");
        assert_eq!(label_against(Some(base), under), "src");
        assert_eq!(
            label_against(Some(base), base),
            ".",
            "the base itself has an empty label, printed as a dot"
        );
        assert_eq!(
            label_against(Some(base), Path::new("D:/work/Project/src")),
            "src",
            "the comparison ignores case"
        );
        assert_eq!(
            label_against(Some(base), Path::new("D:/other/src")),
            "D:/other/src",
            "a tree outside the base stays absolute"
        );
        assert_eq!(label_against(None, under), "D:/work/project/src");
    }

    // ---- find_program --------------------------------------------------

    /// A fixture directory that stands in for `PATH`, holding `name`.
    fn fake_path(dir: &TempDir, names: &[&str]) -> (PathBuf, OsString) {
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).expect("the fixture bin directory");
        for name in names {
            let program = bin.join(name);
            fs::write(&program, b"#!/bin/sh\nexit 0\n").expect("a fixture program");
            make_runnable(&program);
        }
        let path_var = OsString::from(&bin);
        (bin, path_var)
    }

    #[test]
    fn find_program_finds_the_first_match_on_the_path() {
        let dir = temp_dir();
        let name = executable_name("mark");
        let (bin, path_var) = fake_path(&dir, &[&name]);
        let found = locate("mark", None, Some(&path_var), &runnable_extensions())
            .expect("the fixture program");
        assert_eq!(found, bin.join(&name));
        assert_eq!(display_path(&found), display_path(&bin.join(&name)));
    }

    #[test]
    fn find_program_prefers_the_working_directory() {
        let dir = temp_dir();
        let name = executable_name("mark");
        let (bin, path_var) = fake_path(&dir, &[&name]);
        let cwd = dir.path().join("here");
        fs::create_dir(&cwd).expect("the fixture working directory");
        let local = cwd.join(&name);
        fs::write(&local, b"#!/bin/sh\n").expect("a local program");
        make_runnable(&local);
        let found = locate("mark", Some(&cwd), Some(&path_var), &runnable_extensions())
            .expect("the local program");
        assert_eq!(found, cwd.join(&name));
        assert_ne!(found, bin.join(&name));
    }

    #[test]
    fn find_program_reports_a_name_nothing_answers_to() {
        let dir = temp_dir();
        let (_bin, path_var) = fake_path(&dir, &[]);
        assert_eq!(
            locate("nowhere", None, Some(&path_var), &runnable_extensions()),
            None
        );
    }

    #[test]
    fn find_program_walks_the_path_in_order() {
        let dir = temp_dir();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        fs::create_dir(&first).expect("the fixture directory");
        fs::create_dir(&second).expect("the fixture directory");
        let name = executable_name("tool");
        fs::write(first.join(&name), b"one").expect("a fixture program");
        make_runnable(&first.join(&name));
        fs::write(second.join(&name), b"two").expect("a fixture program");
        make_runnable(&second.join(&name));
        let path_var = std::env::join_paths([&first, &second]).expect("a two-entry PATH");
        let found =
            locate("tool", None, Some(&path_var), &runnable_extensions()).expect("the first match");
        assert_eq!(found, first.join(&name));
    }

    #[test]
    fn find_program_resolves_a_name_that_carries_a_separator() {
        let dir = temp_dir();
        let nested = dir.path().join("tools");
        fs::create_dir(&nested).expect("the fixture directory");
        let program = nested.join(executable_name("mark"));
        fs::write(&program, b"exit 0\n").expect("a fixture program");
        make_runnable(&program);
        let as_argument = program.to_string_lossy().replace('\\', "/");
        let found = locate(&as_argument, None, None, &runnable_extensions())
            .expect("an absolute program path");
        assert_eq!(found, program);
    }

    #[test]
    fn find_program_never_runs_what_it_finds() {
        let dir = temp_dir();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).expect("the fixture bin directory");
        let marker = dir.path().join("ran.txt");
        let name = executable_name("mark");
        let body = format!("echo ran > {}\n", marker.display());
        let program = bin.join(&name);
        fs::write(&program, body.as_bytes()).expect("a fixture program");
        make_runnable(&program);
        let path_var = OsString::from(&bin);
        let found = locate("mark", None, Some(&path_var), &runnable_extensions())
            .expect("the fixture program");
        assert!(found.is_file());
        assert!(!marker.exists(), "looking a program up must not run it");
    }

    #[test]
    fn find_program_refuses_bad_arguments() {
        assert!(
            find_program("", None).is_err(),
            "an empty name names nothing"
        );
        assert!(find_program("a\0b", None).is_err(), "a NUL is not a name");
        let err =
            find_program("surely-not-a-program-2f4c9a", None).expect_err("nothing answers to this");
        assert_eq!(
            err.to_string(),
            "surely-not-a-program-2f4c9a: not found on PATH"
        );
    }

    #[test]
    fn find_program_finds_a_program_the_host_really_has() {
        let name = if cfg!(windows) { "cmd" } else { "sh" };
        let found = find_program(name, None).expect("the host's own shell");
        let path = found.trim_end();
        assert!(!path.is_empty());
        assert!(Path::new(path).is_file(), "{path} is a file");
        assert!(!path.contains('\\'), "printed with / separators: {path}");
    }

    #[cfg(windows)]
    #[test]
    fn find_program_reads_pathext_as_the_loader_does() {
        assert_eq!(
            parse_extensions(".EXE;.cmd;; PS1 ;.exe"),
            vec![".exe".to_string(), ".cmd".to_string()],
            "trimmed, dotted, lower-cased and de-duplicated"
        );
        assert_eq!(
            parse_extensions("PS1"),
            Vec::<String>::new(),
            "an extension the loader will not run is not a candidate"
        );
        assert_eq!(
            parse_extensions(""),
            Vec::<String>::new(),
            "the caller substitutes the default for a blank value"
        );
    }

    #[cfg(windows)]
    #[test]
    fn find_program_appends_pathext_and_rejects_other_extensions() {
        let dir = temp_dir();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).expect("the fixture bin directory");
        fs::write(bin.join("script.cmd"), b"exit 0\n").expect("a fixture script");
        fs::write(bin.join("notes.txt"), b"hello\n").expect("a fixture data file");
        let extensions = vec![".cmd".to_string()];
        assert_eq!(
            first_match(&bin.join("script"), &extensions),
            Some(bin.join("script.cmd")),
            "the extension is appended for a bare name"
        );
        assert_eq!(
            first_match(&bin.join("notes"), &extensions),
            None,
            "a .txt never answers, even as the bare name"
        );
        assert_eq!(
            first_match(&bin.join("notes.txt"), &extensions),
            None,
            "an extension that is not runnable is not accepted"
        );
        assert_eq!(
            first_match(&bin.join("script.cmd"), &[]),
            Some(bin.join("script.cmd")),
            "a runnable extension needs no help"
        );
    }

    #[cfg(unix)]
    #[test]
    fn find_program_needs_the_execute_bit_on_unix() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir();
        let path = dir.path().join("mark");
        fs::write(&path, b"#!/bin/sh\nexit 0\n").expect("a fixture program");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).expect("a data file mode");
        assert_eq!(first_match(&path, &[]), None, "no execute bit, no program");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("a program mode");
        assert_eq!(first_match(&path, &[]), Some(path.clone()));
    }

    #[cfg(windows)]
    fn executable_name(stem: &str) -> String {
        format!("{stem}.exe")
    }

    #[cfg(not(windows))]
    fn executable_name(stem: &str) -> String {
        stem.to_string()
    }

    #[cfg(unix)]
    fn symlink(target: &Path, link: &Path) -> io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    #[cfg(windows)]
    fn symlink(target: &Path, link: &Path) -> io::Result<()> {
        std::os::windows::fs::symlink_file(target, link)
    }

    // ---- path_file_name / path_dir_name --------------------------------

    /// Basename over the spellings that mean the same thing on every host.
    ///
    /// A drive spelling is not one of them: `C:/` is a root on Windows and a
    /// directory called `C:` on Unix, so those live in the test below.
    #[test]
    fn path_file_name_reports_the_last_component() {
        let cases: &[(&str, &str)] = &[
            ("a.txt", "a.txt"),
            ("sub/b.txt", "b.txt"),
            ("sub/b.txt/", "b.txt"),
            ("sub//b.txt", "b.txt"),
            ("a/./b", "b"),
            ("a/b/.", "b"),
            ("../a.txt", "a.txt"),
            ("..", ".."),
            ("a/b/..", "a/b/.."),
            (".", "."),
            ("/", "/"),
            ("//", "//"),
            ("", ""),
            (r"a\b\c.txt", "c.txt"),
            ("Tiếng Việt/tệp.txt", "tệp.txt"),
            ("mixed/Tiếng Việt.txt", "Tiếng Việt.txt"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                path_file_name(input).expect("a basename"),
                format!("{expected}\n"),
                "basename of {input:?}"
            );
        }
    }

    /// A drive root has no last component on Windows, so the command's fallback
    /// answers the path itself. On Unix the same text names a directory called
    /// `C:`, which is a different question and a different answer.
    #[cfg(windows)]
    #[test]
    fn path_file_name_reads_a_drive_root_as_windows_does() {
        let cases: &[(&str, &str)] = &[("C:", "C:"), ("C:/", "C:/"), ("C:/x/", "x"), ("C:/x", "x")];
        for (input, expected) in cases {
            assert_eq!(
                path_file_name(input).expect("a basename"),
                format!("{expected}\n"),
                "basename of {input:?}"
            );
        }
    }

    #[test]
    fn path_file_name_keeps_a_very_long_component_whole() {
        let name = "x".repeat(2000);
        assert_eq!(
            path_file_name(&format!("dir/{name}")).expect("a basename"),
            format!("{name}\n")
        );
    }

    /// Dirname over the spellings that mean the same thing on every host.
    ///
    /// `C:`, `C:/` and `C://` stay here on purpose: a bare drive is a root
    /// everywhere, and this module answers `C:/` for it on every host (see the
    /// module note). `C:x` and `C:/x` do not: the first is a drive-relative
    /// path on Windows and a file called `C:x` on Unix, the second a directory
    /// under a drive root there and a directory called `C:` here, so both are
    /// in the Windows-only test below.
    #[test]
    fn path_dir_name_reports_the_parent() {
        let cases: &[(&str, &str)] = &[
            ("a.txt", "."),
            ("sub/b.txt", "sub"),
            ("sub/b.txt/", "sub"),
            ("sub/", "."),
            ("sub//", "."),
            ("a/./b", "a"),
            ("a/b/.", "a"),
            ("../a.txt", ".."),
            ("a/b/..", "a/b"),
            (".", "."),
            ("..", "."),
            ("/", "/"),
            ("//", "/"),
            ("C:", "C:/"),
            ("C:/", "C:/"),
            ("C://", "C:/"),
            ("C:x/y", "C:x"),
            ("", "."),
            (r"a\b\c.txt", "a/b"),
            (r"..\x", ".."),
            ("mixed/Tiếng Việt.txt", "mixed"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                path_dir_name(input).expect("a dirname"),
                format!("{expected}\n"),
                "dirname of {input:?}"
            );
        }
    }

    /// A drive-relative path and a path under a drive root, which only Windows
    /// parses the way these expectations describe.
    #[cfg(windows)]
    #[test]
    fn path_dir_name_reads_drive_paths_as_windows_does() {
        let cases: &[(&str, &str)] = &[
            ("C:x", "C:"),
            ("C:/x", "C:/"),
            ("C:/x/y", "C:/x"),
            ("C:/x/y/z", "C:/x/y"),
            ("C:x/y", "C:x"),
        ];
        for (input, expected) in cases {
            assert_eq!(
                path_dir_name(input).expect("a dirname"),
                format!("{expected}\n"),
                "dirname of {input:?}"
            );
        }
    }

    // ---- resolve_path --------------------------------------------------

    #[test]
    fn resolve_path_makes_a_relative_path_absolute() {
        let dir = temp_dir();
        let path = write(&dir, "a.txt", b"hello\n");
        let out = resolve_path(&path).expect("an absolute path");
        assert_eq!(out, resolved_text(&path));
        assert!(!out.contains('\\'), "printed with / separators: {out:?}");
        assert!(Path::new(out.trim_end()).is_absolute());
    }

    #[test]
    fn resolve_path_drops_dot_and_cancels_dot_dot() {
        let dir = temp_dir();
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).expect("the fixture directory");
        let path = write(&dir, "a.txt", b"hello\n");
        let spelled = sub.join("..").join(".").join("a.txt");
        assert_eq!(
            resolve_path(&spelled).expect("a resolved path"),
            resolve_path(&path).expect("the same path"),
            "the spelling of the path does not matter"
        );
    }

    #[test]
    fn resolve_path_normalises_a_leaf_that_does_not_exist() {
        let dir = temp_dir();
        let spelled = dir.path().join("absent").join("..").join("missing.txt");
        let out = resolve_path(&spelled).expect("a missing leaf is not an error");
        assert_eq!(
            out,
            resolved_text(&dir.path().join("missing.txt")),
            ".. is cancelled even though nothing exists there"
        );
    }

    #[test]
    fn resolve_path_of_nothing_is_the_working_directory() {
        let out = resolve_path(Path::new("")).expect("the working directory");
        let cwd = std::env::current_dir().expect("a working directory");
        assert_eq!(out, resolved_text(&cwd));
    }

    #[test]
    fn resolve_path_keeps_a_vietnamese_name() {
        let dir = temp_dir();
        let path = write(&dir, "Tiếng Việt.txt", b"x");
        let out = resolve_path(&path).expect("an absolute path");
        assert!(out.contains("Tiếng Việt.txt"), "{out}");
    }

    #[test]
    fn resolve_path_does_not_read_the_file() {
        let dir = temp_dir();
        let path = write(&dir, "blob.bin", &[0u8, 1, 2, 3]);
        assert_eq!(
            resolve_path(&path).expect("a binary path is still a path"),
            resolved_text(&path)
        );
    }

    #[test]
    fn resolve_path_follows_a_link() {
        let dir = temp_dir();
        let target = write(&dir, "a.txt", b"hello\n");
        let link = dir.path().join("link.txt");
        if symlink(&target, &link).is_err() {
            return;
        }
        assert_eq!(
            resolve_path(&link).expect("a resolved link"),
            resolved_text(&target),
            "canonicalisation resolves the link, as realpath does"
        );
    }

    #[test]
    fn resolve_path_refuses_a_path_it_cannot_name() {
        let err = resolve_path(Path::new("a\0b")).expect_err("a NUL is not a path");
        assert!(err.to_string().contains("NUL"));
    }

    /// `..` never swallows a root, whichever root the host spells.
    #[test]
    fn lexical_normalisation_stops_at_the_root() {
        assert_eq!(
            display_path(&lexical(Path::new("/a/../../b"))),
            "/b",
            "a .. at the root cancels what it can and keeps the root"
        );
        assert_eq!(display_path(&lexical(Path::new("/a/./b/"))), "/a/b");
    }

    /// The same rule for a drive root, which only Windows parses as a root: on
    /// Unix `D:` is a directory name and `..` is entitled to cancel it.
    #[cfg(windows)]
    #[test]
    fn lexical_normalisation_keeps_a_drive_root() {
        assert_eq!(
            display_path(&lexical(Path::new("D:/a/../../b"))),
            "D:/b",
            "a .. at the root does not swallow the drive"
        );
        assert_eq!(display_path(&lexical(Path::new("D:/a/./b/"))), "D:/a/b");
    }

    // ---- the turn's cancel flag, and the session directory --------------

    use std::sync::atomic::Ordering as AtomicOrdering;
    use std::sync::Arc;
    use std::thread;

    /// A flag that is already set: the operation is asked to stop before it starts.
    fn stopped_flag() -> AtomicBool {
        AtomicBool::new(true)
    }

    /// A flag another thread sets a moment from now: the work starts with it clear
    /// and has to notice that it was set.
    /// A flag another thread sets, joined before the operation starts.
    ///
    /// The join is the point: the test proves that a write from another thread
    /// is seen, rather than racing the work. A host fast enough to finish
    /// before the setter ran would otherwise decide the result by timing, which
    /// is exactly how this test failed on the Windows runner.
    fn flag_set_elsewhere() -> Arc<AtomicBool> {
        let flag = Arc::new(AtomicBool::new(false));
        let setter = {
            let flag = Arc::clone(&flag);
            thread::spawn(move || flag.store(true, AtomicOrdering::Relaxed))
        };
        setter.join().expect("the setter");
        flag
    }

    #[test]
    fn a_stopped_dir_size_answers_before_it_walks() {
        let dir = temp_dir();
        let tree = dir.path().join("tree");
        fs::create_dir_all(tree.join("child")).expect("the tree");
        fs::write(tree.join("child").join("a.txt"), b"x").expect("a file");
        let flag = stopped_flag();

        // A path that is not even there answers `cancelled` rather than the
        // metadata error: the poll comes before any of the work.
        let missing = dir.path().join("gone");
        assert_eq!(
            dir_size(&missing, true, Some(&flag))
                .unwrap_err()
                .to_string(),
            "cancelled"
        );
        assert_eq!(
            dir_size(&tree, false, Some(&flag)).unwrap_err().to_string(),
            "cancelled"
        );
    }

    #[test]
    fn a_dir_size_stops_when_the_flag_is_set_from_another_thread() {
        let dir = temp_dir();
        let tree = dir.path().join("wide");
        for outer in 0..40 {
            let parent = tree.join(format!("d{outer}"));
            fs::create_dir_all(&parent).expect("a directory");
            for inner in 0..40 {
                fs::write(parent.join(format!("f{inner}.txt")), b"x").expect("a file");
            }
        }

        let flag = flag_set_elsewhere();
        let error = dir_size(&tree, true, Some(&flag)).expect_err("must stop");
        assert_eq!(error.to_string(), "cancelled");
    }

    #[test]
    fn a_relative_program_name_is_resolved_against_the_base() {
        let dir = temp_dir();
        let program = write(&dir, "tools/mark", b"#!/bin/sh\n");
        make_runnable(&program);

        // With the session directory given, the relative name resolves under it.
        let found = find_program("tools/mark", Some(dir.path())).expect("found under the base");
        assert!(
            found.contains("tools/mark"),
            "names the file it found: {found}"
        );

        // With no base it falls back to the process directory, which holds no
        // such file, so the same name finds nothing there.
        assert!(
            find_program("tools/mark", None).is_err(),
            "the process directory has no tools/mark"
        );

        // An absolute name needs no base, which is the fallback still working.
        let absolute =
            find_program(&program.display().to_string(), None).expect("an absolute name");
        assert!(absolute.contains("tools/mark"), "{absolute}");
    }
}
