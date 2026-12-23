//! Changing the file system: making a directory, removing a path, copying,
//! moving, stamping a time, and filling several files with one payload.
//!
//! Six operations, one function each, taking paths the caller has already
//! decided on and answering with the text the matching command prints. Nothing
//! here parses a command line, checks a permission mode or knows what a tool is:
//! the gate decides whether a call may happen, this module performs it, and the
//! caller prefixes a failure with its own tool name and applies the shared
//! output budget.
//!
//! # What a successful call answers
//!
//! The commands behind these operations are silent when they work, and a tool
//! that answers with nothing tells the model nothing, so each function returns
//! the line (or lines) a person watching would want: the operation's word, the
//! operand in single quotes, and for a copy or a move an arrow to where the bytes
//! really landed. A path given as an argument is printed the way it was given,
//! except where the operation redirected it — a copy into an existing directory, a
//! move into one, or the directory a chain of parents was resolved to — because
//! hiding the redirection is how a caller ends up copying a second file over the
//! first.
//!
//! | call | the line |
//! |---|---|
//! | [`make_dir`] | `mkdir: created directory 'P'`, one per directory created, shallowest first |
//! | [`make_dir`] with `parents` on a directory that exists | `mkdir: directory 'P' already exists` |
//! | [`delete_path`] | `rm: removed 'P'`; a forced delete of a path that is not there answers nothing |
//! | [`copy_path`] | `cp: 'FROM' -> 'TO'` |
//! | [`move_path`] | `mv: renamed 'FROM' -> 'TO'` when a rename did it, `mv: 'FROM' -> 'TO'` when the bytes were copied and the source removed |
//! | [`stamp_path`] | `touch 'P'`, the command line that was performed; nothing when `create` is false and the path is not there |
//! | [`write_many_files`] | the content itself, once, however many files took it |
//!
//! # What a failure says
//!
//! Two shapes, both readable after a tool name: a refusal is a sentence naming
//! the path in quotes (`'P' already exists; pass overwrite to replace it`), and an
//! operating-system failure is `P: reason` — the path as given, then the reason
//! the system gave, `os error N` included. A path that is not valid UTF-8 reaches
//! the text with replacement characters, the same lossy display every other
//! reader here uses.
//!
//! # Where this deliberately differs
//!
//! * **No working directory of its own.** A relative path is resolved against
//!   [`std::env::current_dir`] for the length of one call; nothing here changes
//!   the process's directory. A caller that works inside a session passes an
//!   absolute path, which is what the tool layer does.
//! * **One operand on each side.** The commands take several sources and one
//!   destination; these functions take one of each. [`write_many_files`] is the
//!   one that still fans out, because writing one payload to several files is the
//!   operation it exists for.
//! * **`overwrite` instead of a force flag.** A command replaces a destination
//!   without asking; copying and moving here refuse an existing destination unless
//!   `overwrite` is set. The clearing of a read-only destination, which the
//!   commands do under their force flag, is kept and tied to that same flag.
//! * **An empty directory goes without recursion.** The removal command refuses
//!   every directory while its recursion flag is off and takes a separate flag for
//!   the empty case. There is one flag here, so an empty directory is removed and a
//!   directory with anything in it is refused with a sentence that names
//!   `recursive`.
//! * **A link is deleted, never followed.** Removing a link removes the link, and
//!   a link inside a tree being deleted or copied is handled as an entry of its
//!   own: deleted with the tree, skipped when copying. A link given as the *source*
//!   of a copy is read through, because that is what the command reads, and one
//!   given as the source of a move is moved as a link when both ends sit on one
//!   volume.
//! * **Timestamps.** Setting a modification time needs a handle opened for
//!   attribute writing, and a directory needs a handle opened as a directory;
//!   [`stamp_path`] asks for exactly that, so it works on a file it may not write
//!   to and on a directory that has no contents to open.
//! * **No fence around the tree.** A configured root is a property of a call and
//!   a policy of the gate, so it is not modelled here.
//!
//! # Interruption
//!
//! Every function takes the turn's flag as its last argument and answers
//! `cancelled` when it is set. The flag is polled before the first change and then
//! once per directory entry, per created directory and per file, so a call that
//! stops part-way has already done part of its work: a half-copied tree, a
//! half-emptied directory, the first three of five files written. That is the
//! state a stopped process would leave too, and finishing the job is a second
//! call.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::SystemTime;

use anyhow::{anyhow, bail, Result};

use crate::cancel;

// ---------------------------------------------------------------------------
// The six operations
// ---------------------------------------------------------------------------

/// Create a directory, and with `parents` every missing directory above it.
///
/// One line per directory that was actually created, shallowest first, as the
/// command's verbose form prints them: `mkdir: created directory 'P'`. The paths
/// are shown the way the argument was written, so `a/b/c` reports `a`, `a/b` and
/// `a/b/c` rather than three absolute paths.
///
/// With `parents` a directory that is already there is not a failure — that is
/// what the flag means — and the answer says so once:
/// `mkdir: directory 'P' already exists`. Without it, an existing entry is a
/// failure carrying the system's reason.
///
/// A last component ending in a dot or a space is refused before anything is
/// created: the file system strips the character, so the call would either fail
/// obscurely or name an entry the caller did not write.
///
/// `cancel` is the turn's flag: set, the call stops and answers `cancelled`.
pub fn make_dir(path: &Path, parents: bool, cancel: Option<&AtomicBool>) -> Result<String> {
    cancel::check(cancel)?;
    let target = resolve(path)?;
    let shown = display(path);
    if !parents {
        if ambiguous_name(path) {
            bail!("a name that ends in a dot or a space cannot be created: '{shown}'");
        }
        fs::create_dir(&target).map_err(|err| io_error(path, &err))?;
        return Ok(format!("mkdir: created directory '{shown}'\n"));
    }
    let created = missing_directories(&target);
    if created.is_empty() {
        return Ok(format!("mkdir: directory '{shown}' already exists\n"));
    }
    cancel::check(cancel)?;
    fs::create_dir_all(&target).map_err(|err| io_error(path, &err))?;
    let mut out = String::new();
    for directory in &created {
        cancel::check(cancel)?;
        out.push_str(&format!(
            "mkdir: created directory '{}'\n",
            shown_like(directory, path)
        ));
    }
    Ok(out)
}

/// Remove a file, a link or a directory, with its contents when `recursive`.
///
/// Answers `rm: removed 'P'`. A directory that still holds something is refused
/// without `recursive`, with a sentence that asks for it; a link is removed as a
/// link, never followed, whether the call named it or the walk found it inside a
/// tree being removed.
///
/// `force` turns a missing path into a success that answers nothing, which is what
/// the flag is for: a caller cleaning up does not have to know how far the last run
/// got. A path that names a root, or whose last component is `.` or `..`, is
/// refused before the disk is touched.
///
/// `cancel` is the turn's flag: set, the call stops and answers `cancelled`.
pub fn delete_path(
    path: &Path,
    recursive: bool,
    force: bool,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    cancel::check(cancel)?;
    let target = resolve(path)?;
    let shown = display(path);
    if ends_in_dot_entry(path) {
        bail!("refusing to remove a '.' or '..' entry: '{shown}'");
    }
    if target.parent().is_none() {
        bail!("refusing to remove a root directory: '{shown}'");
    }
    let meta = match fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if force {
                return Ok(String::new());
            }
            return Err(io_error(path, &err));
        }
        Err(err) => return Err(io_error(path, &err)),
    };
    if is_link(&meta) {
        remove_link(&target).map_err(|err| io_error(path, &err))?;
    } else if meta.is_dir() {
        if recursive {
            remove_tree(&target, cancel)?;
        } else {
            if has_entries(&target).map_err(|err| io_error(path, &err))? {
                bail!("'{shown}' is a directory with something in it; pass recursive to delete it");
            }
            cancel::check(cancel)?;
            remove_entry(&target, true).map_err(|err| io_error(path, &err))?;
        }
    } else {
        remove_entry(&target, false).map_err(|err| io_error(path, &err))?;
    }
    Ok(format!("rm: removed '{shown}'\n"))
}

/// Copy one file or one directory tree.
///
/// A directory needs `recursive`; without it the call is refused rather than
/// quietly doing nothing, because a copy that skipped a tree would look like it had
/// worked. A destination that is an existing directory receives the source under
/// its own name, which is the rule the command follows and the reason the answer
/// prints the path that was really written: `cp: 'FROM' -> 'TO'`.
///
/// An existing destination file is refused unless `overwrite` is set, and a
/// read-only destination is cleared when it is — the same clearing the commands do
/// under their force flag. A destination that is a link is never written through; a
/// link inside a source tree is skipped, so a tree holding one copies the rest of
/// itself and leaves the link's target alone.
///
/// `cancel` is the turn's flag: set, the call stops and answers `cancelled`.
pub fn copy_path(
    from: &Path,
    to: &Path,
    recursive: bool,
    overwrite: bool,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    cancel::check(cancel)?;
    let source = resolve(from)?;
    let destination = resolve(to)?;
    let from_shown = display(from);
    let meta = fs::metadata(&source).map_err(|err| io_error(from, &err))?;
    if ends_with_separator(to) && !destination.is_dir() {
        bail!("'{}' is not a directory", display(to));
    }
    let target = place(&destination, &source);
    let to_shown = shown_target(to, &destination, &target);
    if same_entry(&source, &target) {
        bail!("'{from_shown}' and '{to_shown}' are the same file");
    }
    if meta.is_dir() {
        if !recursive {
            bail!("'{from_shown}' is a directory; pass recursive to copy it");
        }
        if inside(&target, &source) {
            bail!("cannot copy '{from_shown}' into itself");
        }
        copy_tree(&source, &target, overwrite, cancel)?;
    } else {
        copy_file(&source, &target, overwrite)?;
    }
    Ok(format!("cp: '{from_shown}' -> '{to_shown}'\n"))
}

/// Move or rename a path, keeping its contents and its links.
///
/// The rename is tried first — it is the whole operation on one volume — and a
/// destination on another volume is copied and then removed, which is what the
/// command does and the reason the two cases answer differently:
/// `mv: renamed 'FROM' -> 'TO'` for the rename, `mv: 'FROM' -> 'TO'` for the copy
/// and remove. An existing destination is refused unless `overwrite` is set; a
/// read-only file is cleared when it is, so the replacement can happen.
///
/// A moving directory is refused when the destination sits inside it, since the
/// copy would walk into what it is creating. A link moves as a link on one volume;
/// across volumes it is refused rather than flattened into a copy of its target,
/// because that would change what the path means.
///
/// `cancel` is the turn's flag: set, the call stops and answers `cancelled`.
pub fn move_path(
    from: &Path,
    to: &Path,
    overwrite: bool,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    cancel::check(cancel)?;
    let source = resolve(from)?;
    let destination = resolve(to)?;
    let from_shown = display(from);
    if ends_in_dot_entry(from) {
        bail!("refusing to move a '.' or '..' entry: '{from_shown}'");
    }
    if source.parent().is_none() {
        bail!("refusing to move a root directory: '{from_shown}'");
    }
    let meta = fs::symlink_metadata(&source).map_err(|err| io_error(from, &err))?;
    let link_source = is_link(&meta);
    if ends_with_separator(to) && !destination.is_dir() {
        bail!("'{}' is not a directory", display(to));
    }
    let target = place(&destination, &source);
    let to_shown = shown_target(to, &destination, &target);
    if same_entry(&source, &target) {
        bail!("'{from_shown}' and '{to_shown}' are the same file");
    }
    if meta.is_dir() && !link_source && inside(&target, &source) {
        bail!("cannot move '{from_shown}' into itself");
    }
    if let Ok(target_meta) = fs::symlink_metadata(&target) {
        if is_link(&target_meta) {
            bail!("refusing to write through a link: '{to_shown}'");
        }
        if !overwrite {
            bail!("'{to_shown}' already exists; pass overwrite to replace it");
        }
    }
    cancel::check(cancel)?;
    match rename_over(&source, &target, overwrite) {
        Ok(()) => Ok(format!("mv: renamed '{from_shown}' -> '{to_shown}'\n")),
        Err(err) if crossed_volume(&err) && !link_source => {
            cancel::check(cancel)?;
            if meta.is_dir() {
                copy_tree(&source, &target, overwrite, cancel)?;
                remove_tree(&source, cancel)?;
            } else {
                copy_file(&source, &target, overwrite)?;
                remove_entry(&source, false).map_err(|err| io_error(from, &err))?;
            }
            Ok(format!("mv: '{from_shown}' -> '{to_shown}'\n"))
        }
        Err(err) if crossed_volume(&err) => {
            bail!("cannot move a link across volumes: '{from_shown}'")
        }
        Err(err) => Err(io_error(from, &err)),
    }
}

/// Give a path a modification time of now, creating it empty when `create` says so
/// and it is not there.
///
/// A path that exists is stamped in place — file, directory or link, a link being
/// followed the way the command follows it. A path that does not exist is created
/// as an empty file when `create` is set and its parent directory exists; without
/// `create` there is nothing to do and the answer is the empty string, the way the
/// command is silent.
///
/// The answer is the command line that was performed, `touch 'P'`, because there is
/// no other word for what happened and a caller reading tool output should be able
/// to see what it asked for.
///
/// `cancel` is the turn's flag: set, the call stops and answers `cancelled`.
pub fn stamp_path(path: &Path, create: bool, cancel: Option<&AtomicBool>) -> Result<String> {
    cancel::check(cancel)?;
    let target = resolve(path)?;
    let shown = display(path);
    match fs::symlink_metadata(&target) {
        Ok(_) => touch(&target).map_err(|err| io_error(path, &err))?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if !create {
                return Ok(String::new());
            }
            if ambiguous_name(path) {
                bail!("a name that ends in a dot or a space cannot be created: '{shown}'");
            }
            cancel::check(cancel)?;
            OpenOptions::new()
                .create(true)
                .append(true)
                .open(&target)
                .map_err(|err| io_error(path, &err))?;
            touch(&target).map_err(|err| io_error(path, &err))?;
        }
        Err(err) => return Err(io_error(path, &err)),
    }
    Ok(format!("touch '{shown}'\n"))
}

/// Write one payload into every named file, appending when `append` is set.
///
/// The answer is the payload itself, printed once however many files took it: the
/// point of the operation is that the content is what the caller sent, and a
/// caller reading tool output sees it echoed back. An empty list of paths writes
/// nothing and answers the payload, which is the same shape.
///
/// Every file is attempted even when one fails, so a single unusable path cannot
/// hide the four writes that would have worked; the failures come back as one
/// error, one `path: reason` line each, in the order the paths were given. A path
/// that names a directory, whose parent directory is missing or that is empty is
/// such a failure. A file that exists is replaced unless `append` is set, and a
/// link is written through to its target.
///
/// `cancel` is the turn's flag: set, the call stops and answers `cancelled`.
pub fn write_many_files(
    paths: &[PathBuf],
    content: &str,
    append: bool,
    cancel: Option<&AtomicBool>,
) -> Result<String> {
    cancel::check(cancel)?;
    let bytes = content.as_bytes();
    let mut failures: Vec<String> = Vec::new();
    for path in paths {
        cancel::check(cancel)?;
        if let Err(err) = write_one(path, bytes, append) {
            failures.push(err.to_string());
        }
    }
    if !failures.is_empty() {
        return Err(anyhow!("{}", failures.join("\n")));
    }
    Ok(content.to_string())
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// The text a path is printed with: lossy, so a name the platform allows and a
/// `String` cannot hold still reaches the caller.
fn display(path: &Path) -> String {
    path.display().to_string()
}

/// Whether the argument was written with a trailing separator, which is how a
/// caller says "this one is a directory".
fn ends_with_separator(path: &Path) -> bool {
    let text = path.to_string_lossy();
    text.ends_with('/') || text.ends_with('\\')
}

/// Whether the last component ends in a dot or a space.
///
/// The file system strips such a character from a name it is asked to create, so a
/// path carrying one either names nothing it can create or names an entry the
/// caller did not spell. Refusing is the only honest answer.
fn ambiguous_name(path: &Path) -> bool {
    match path.file_name() {
        Some(name) => {
            let text = name.to_string_lossy();
            text.ends_with('.') || text.ends_with(' ')
        }
        None => false,
    }
}

/// Whether the last component is `.` or `..`, which no operation here removes or
/// moves: both name a directory that already has its own name.
fn ends_in_dot_entry(path: &Path) -> bool {
    matches!(
        path.components().next_back(),
        Some(Component::CurDir) | Some(Component::ParentDir)
    )
}

/// Whether the argument is meant from a root rather than from the working
/// directory: an absolute path, or a path that starts at a drive, a share or a
/// separator. A path that starts at `.` is still taken from the working
/// directory, which is what the separator in front of it means.
fn rooted(path: &Path) -> bool {
    if path.is_absolute() {
        return true;
    }
    matches!(
        path.components().next(),
        Some(Component::Prefix(_)) | Some(Component::RootDir)
    )
}

/// `/d/tmp` as `D:\tmp`: a Windows path written the way a shell spells a drive is
/// read as that drive, which is what a user pasting one expects. A letter not
/// followed by a separator is an ordinary directory name, so `/docs` stays
/// `/docs`.
#[cfg(windows)]
fn posix_drive(path: &Path) -> Option<PathBuf> {
    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() >= 2
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && (bytes.len() == 2 || bytes[2] == b'/')
    {
        let letter = (bytes[1] as char).to_ascii_uppercase();
        let rest = text[2..].replace('/', "\\");
        if rest.is_empty() {
            return Some(PathBuf::from(format!("{letter}:\\")));
        }
        return Some(PathBuf::from(format!("{letter}:{rest}")));
    }
    None
}

/// The path as an absolute one, without touching the disk.
///
/// The working directory is read once per call and never changed, which is why this
/// is a resolution and not a `cd`.
fn resolve(path: &Path) -> Result<PathBuf> {
    if path.as_os_str().is_empty() {
        bail!("an empty path names nothing");
    }
    #[cfg(windows)]
    if let Some(driven) = posix_drive(path) {
        return Ok(driven);
    }
    if rooted(path) {
        return Ok(path.to_path_buf());
    }
    match std::env::current_dir() {
        Ok(cwd) => Ok(cwd.join(path)),
        Err(_) => bail!("cannot determine the current directory"),
    }
}

/// The created directory shown the way the argument was written: the working
/// directory is stripped from a path the caller gave relatively, so `a/b/c`
/// reports `a`, `a/b` and `a/b/c`.
fn shown_like(created: &Path, given: &Path) -> String {
    if !rooted(given) {
        if let Ok(cwd) = std::env::current_dir() {
            if let Ok(rest) = created.strip_prefix(&cwd) {
                return display(rest);
            }
        }
    }
    display(created)
}

/// The destination shown in a copy's or a move's answer: the argument itself when
/// the operation used it as written, and the path under an existing directory when
/// the source's own name was added to it.
fn shown_target(given: &Path, destination: &Path, target: &Path) -> String {
    if target == destination {
        display(given)
    } else {
        display(target)
    }
}

/// Where a copy or a move really writes: an existing destination directory
/// receives the source under its own name, anything else is the destination
/// itself.
fn place(destination: &Path, source: &Path) -> PathBuf {
    if destination.is_dir() {
        if let Some(name) = source.file_name() {
            return destination.join(name);
        }
    }
    destination.to_path_buf()
}

/// A path folded for comparison: lower case on Windows, where two spellings can
/// name one entry.
fn fold(path: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        path
    }
}

/// The path in a form two paths can be compared in: canonical when it exists, and
/// otherwise the canonical parent with the last name joined on, which is as close
/// as a path that does not exist yet can come.
fn comparable(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = fs::canonicalize(path) {
        return Some(fold(canonical));
    }
    let parent = path.parent()?;
    let parent = fs::canonicalize(parent).ok()?;
    Some(fold(parent.join(path.file_name()?)))
}

/// Whether two paths name one entry. A path that cannot be placed at all is not the
/// same entry as anything, which keeps the answer from being a guess.
fn same_entry(left: &Path, right: &Path) -> bool {
    match (comparable(left), comparable(right)) {
        (Some(left), Some(right)) => left == right,
        _ => false,
    }
}

/// Whether `child` sits inside `parent`, at any depth.
fn inside(child: &Path, parent: &Path) -> bool {
    match (comparable(child), comparable(parent)) {
        (Some(child), Some(parent)) => child != parent && child.starts_with(&parent),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// Entry facts
// ---------------------------------------------------------------------------

/// Whether a metadata entry is a link rather than what it points at.
///
/// Windows carries junctions and other reparse points that are not symbolic links
/// and still redirect a directory, so the reparse attribute counts too: both have
/// to be treated as entries of their own or a delete would walk into the target.
fn is_link(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        /// `FILE_ATTRIBUTE_REPARSE_POINT`, the attribute a junction and a symbolic
        /// link share.
        const REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// `path: reason`, for the caller to prefix with its tool name.
fn io_error(path: &Path, err: &io::Error) -> anyhow::Error {
    anyhow!("{}: {err}", path.display())
}

/// Whether a directory holds anything at all.
fn has_entries(directory: &Path) -> io::Result<bool> {
    let mut entries = fs::read_dir(directory)?;
    Ok(entries.next().is_some())
}

/// The missing directories of a path, shallowest first, ending with the path
/// itself when it is missing too.
///
/// A path whose ancestors cannot be examined stops the walk rather than failing:
/// creating the path is where the real error belongs, and it names the entry that
/// is in the way.
fn missing_directories(target: &Path) -> Vec<PathBuf> {
    let mut missing: Vec<PathBuf> = Vec::new();
    let mut current = Some(target);
    while let Some(path) = current {
        if fs::symlink_metadata(path).is_ok() {
            break;
        }
        missing.push(path.to_path_buf());
        current = path.parent();
    }
    missing.reverse();
    missing
}

// ---------------------------------------------------------------------------
// Removing
// ---------------------------------------------------------------------------

/// Remove a link, whichever kind it is: a file link unlinking is enough, and a
/// directory link or junction needs the directory call.
fn remove_link(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => fs::remove_dir(path),
        Err(err) => Err(err),
    }
}

/// Clear the read-only permission on a path, leaving every other bit alone.
fn make_writable(path: &Path, permissions: fs::Permissions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = permissions;
        permissions.set_mode(permissions.mode() | 0o200);
        let _ = fs::set_permissions(path, permissions);
    }
    #[cfg(not(unix))]
    {
        let mut permissions = permissions;
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        let _ = fs::set_permissions(path, permissions);
    }
}

/// Remove a file or a directory, clearing a read-only attribute when that is what
/// stands in the way.
///
/// The system's own recursive delete does this clearing; a walk written here has to
/// do it, or a tree holding one read-only file would stop half-way through.
fn remove_entry(path: &Path, directory: bool) -> io::Result<()> {
    let attempt = if directory {
        fs::remove_dir(path)
    } else {
        fs::remove_file(path)
    };
    match attempt {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            match fs::symlink_metadata(path) {
                Ok(meta) if !is_link(&meta) => make_writable(path, meta.permissions()),
                _ => return Err(err),
            }
            if directory {
                fs::remove_dir(path)
            } else {
                fs::remove_file(path)
            }
        }
        Err(err) => Err(err),
    }
}

/// Remove a directory and everything under it, without following a link.
///
/// The walk is iterative and post-order: a directory is entered, its entries are
/// handled, and it is removed on the way back out, so a deep tree costs a vector
/// rather than a stack. Every entry is a place the flag is polled.
fn remove_tree(root: &Path, cancel: Option<&AtomicBool>) -> Result<()> {
    let mut pending: Vec<(PathBuf, bool)> = vec![(root.to_path_buf(), false)];
    while let Some((directory, entered)) = pending.pop() {
        cancel::check(cancel)?;
        if entered {
            remove_entry(&directory, true).map_err(|err| io_error(&directory, &err))?;
            continue;
        }
        pending.push((directory.clone(), true));
        let entries = fs::read_dir(&directory).map_err(|err| io_error(&directory, &err))?;
        for entry in entries {
            let entry = entry.map_err(|err| io_error(&directory, &err))?;
            let child = entry.path();
            let meta = fs::symlink_metadata(&child).map_err(|err| io_error(&child, &err))?;
            if is_link(&meta) {
                remove_link(&child).map_err(|err| io_error(&child, &err))?;
            } else if meta.is_dir() {
                pending.push((child, false));
            } else {
                remove_entry(&child, false).map_err(|err| io_error(&child, &err))?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Copying
// ---------------------------------------------------------------------------

/// Copy one file over another, refusing an existing destination unless the caller
/// asked for it.
///
/// A read-only destination is cleared when `overwrite` is set, which is the only way
/// the copy can proceed; a destination that is a link is never written through,
/// because that would write somewhere the caller did not name.
fn copy_file(source: &Path, target: &Path, overwrite: bool) -> Result<()> {
    if let Ok(meta) = fs::symlink_metadata(target) {
        let shown = display(target);
        if is_link(&meta) {
            bail!("refusing to write through a link: '{shown}'");
        }
        if meta.is_dir() {
            bail!("'{shown}' is a directory");
        }
        if !overwrite {
            bail!("'{shown}' already exists; pass overwrite to replace it");
        }
    }
    match fs::copy(source, target) {
        Ok(_) => Ok(()),
        Err(err) if overwrite && err.kind() == io::ErrorKind::PermissionDenied => {
            match fs::symlink_metadata(target) {
                Ok(meta) if !meta.is_dir() && !is_link(&meta) => {
                    make_writable(target, meta.permissions());
                }
                _ => return Err(io_error(target, &err)),
            }
            fs::copy(source, target)
                .map(|_| ())
                .map_err(|err| io_error(target, &err))
        }
        Err(err) => Err(io_error(target, &err)),
    }
}

/// Make a destination directory, refusing one that is a link: a tree copied through
/// a link would leave the destination with nothing under it.
fn create_directory(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            let shown = display(path);
            if is_link(&meta) {
                bail!("refusing to write through a link: '{shown}'");
            }
            if !meta.is_dir() {
                bail!("'{shown}' is not a directory");
            }
            Ok(())
        }
        Err(_) => fs::create_dir_all(path).map_err(|err| io_error(path, &err)),
    }
}

/// Copy a directory tree into a destination directory, creating it if needed.
///
/// Links inside the tree are skipped: copying one would either duplicate a target
/// or point the copy at something outside it, and the command skips them for the
/// same reason. Directories and files are otherwise copied whole, and every entry
/// is a place the flag is polled.
fn copy_tree(
    source: &Path,
    target: &Path,
    overwrite: bool,
    cancel: Option<&AtomicBool>,
) -> Result<()> {
    create_directory(target)?;
    let mut pending: Vec<(PathBuf, PathBuf)> = vec![(source.to_path_buf(), target.to_path_buf())];
    while let Some((from, to)) = pending.pop() {
        cancel::check(cancel)?;
        let entries = fs::read_dir(&from).map_err(|err| io_error(&from, &err))?;
        for entry in entries {
            let entry = entry.map_err(|err| io_error(&from, &err))?;
            let child = entry.path();
            let child_target = to.join(entry.file_name());
            let meta = fs::symlink_metadata(&child).map_err(|err| io_error(&child, &err))?;
            if is_link(&meta) {
                continue;
            }
            if meta.is_dir() {
                create_directory(&child_target)?;
                pending.push((child, child_target));
            } else {
                copy_file(&child, &child_target, overwrite)?;
            }
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Moving
// ---------------------------------------------------------------------------

/// Rename, clearing a read-only destination when the caller allowed replacing it.
///
/// The first attempt is the plain rename, which is the whole move on one volume. A
/// refusal caused by a read-only destination file is retried once after the
/// attribute is cleared; anything else is handed back for the caller to classify.
fn rename_over(source: &Path, target: &Path, overwrite: bool) -> io::Result<()> {
    match fs::rename(source, target) {
        Ok(()) => Ok(()),
        Err(err) if overwrite && err.kind() == io::ErrorKind::PermissionDenied => {
            match fs::symlink_metadata(target) {
                Ok(meta) if !meta.is_dir() && !is_link(&meta) => {
                    make_writable(target, meta.permissions());
                    let _ = fs::remove_file(target);
                    fs::rename(source, target)
                }
                _ => Err(err),
            }
        }
        Err(err) => Err(err),
    }
}

/// Whether a rename failed because the two ends are on different volumes, which is
/// the case a copy and a remove exist for.
///
/// Both systems that matter here report it as a plain OS error number:
/// `ERROR_NOT_SAME_DEVICE` on Windows and `EXDEV` on the Unix family.
fn crossed_volume(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(17) | Some(18))
}

// ---------------------------------------------------------------------------
// Stamping
// ---------------------------------------------------------------------------

/// Open a path for a timestamp write and nothing else.
///
/// Windows wants an attribute-writing handle, and a directory is only openable at
/// all when the call says it means to open one: both are expressed with the
/// extended options rather than with a handle that can write data.
#[cfg(windows)]
fn open_for_stamp(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    /// `FILE_WRITE_ATTRIBUTES`: enough to set a time, not enough to write data.
    const WRITE_ATTRIBUTES: u32 = 0x0100;
    /// `FILE_FLAG_BACKUP_SEMANTICS`: open a directory handle.
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    OpenOptions::new()
        .access_mode(WRITE_ATTRIBUTES)
        .custom_flags(BACKUP_SEMANTICS)
        .open(path)
}

/// A read handle is enough elsewhere: setting a time needs ownership, not a
/// writable file.
#[cfg(not(windows))]
fn open_for_stamp(path: &Path) -> io::Result<File> {
    File::open(path)
}

/// Set one path's modification time to now, leaving its contents alone.
fn touch(path: &Path) -> io::Result<()> {
    let handle = open_for_stamp(path)?;
    handle.set_modified(SystemTime::now())
}

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

/// Write a payload into one file, replacing it or appending to it.
fn write_one(path: &Path, bytes: &[u8], append: bool) -> Result<()> {
    if ends_with_separator(path) {
        bail!("'{}' is a directory", display(path));
    }
    let target = resolve(path)?;
    let mut options = OpenOptions::new();
    options.write(true);
    if append {
        options.create(true).append(true);
    } else {
        options.create(true).truncate(true);
    }
    let mut file = options.open(&target).map_err(|err| io_error(path, &err))?;
    file.write_all(bytes).map_err(|err| io_error(path, &err))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tempfile::TempDir;

    fn temp_dir() -> TempDir {
        tempfile::tempdir().expect("a temporary directory")
    }

    fn stop() -> AtomicBool {
        AtomicBool::new(true)
    }

    fn read(path: &Path) -> String {
        fs::read_to_string(path).expect("a text file")
    }

    fn write(path: &Path, body: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("the parent directory");
        }
        fs::write(path, body.as_bytes()).expect("a fixture file");
    }

    /// A link, or `false` when the host will not make one — a Windows session
    /// without the privilege still has to run the rest of the test.
    fn link(target: &Path, at: &Path, directory: bool) -> bool {
        #[cfg(unix)]
        {
            let _ = directory;
            std::os::unix::fs::symlink(target, at).is_ok()
        }
        #[cfg(windows)]
        {
            if directory {
                std::os::windows::fs::symlink_dir(target, at).is_ok()
            } else {
                std::os::windows::fs::symlink_file(target, at).is_ok()
            }
        }
    }

    /// Push a path's modification time into the past so a stamp is visible.
    fn age(path: &Path) -> SystemTime {
        let old = SystemTime::now() - Duration::from_secs(60 * 60 * 24 * 400);
        let handle = open_for_stamp(path).expect("a handle for the timestamp");
        handle.set_modified(old).expect("an old timestamp");
        old
    }

    fn modified(path: &Path) -> SystemTime {
        fs::metadata(path)
            .expect("the path's facts")
            .modified()
            .expect("a modification time")
    }

    /// The single line a one-line answer holds, without its terminator.
    fn line(text: &str) -> &str {
        text.strip_suffix('\n').unwrap_or(text)
    }

    // ---- make_dir -------------------------------------------------------

    #[test]
    fn make_dir_creates_one_directory_and_says_which() {
        let dir = temp_dir();
        let path = dir.path().join("fresh");
        let out = make_dir(&path, false, None).expect("a created directory");
        assert_eq!(
            line(&out),
            format!("mkdir: created directory '{}'", path.display())
        );
        assert!(path.is_dir());
    }

    #[test]
    fn make_dir_with_parents_reports_every_directory_it_created() {
        let dir = temp_dir();
        let path = dir.path().join("one").join("two").join("three");
        let out = make_dir(&path, true, None).expect("a created chain");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 3, "one line per created directory: {out}");
        assert_eq!(
            lines[0],
            format!(
                "mkdir: created directory '{}'",
                dir.path().join("one").display()
            )
        );
        assert_eq!(
            lines[2],
            format!("mkdir: created directory '{}'", path.display())
        );
        assert!(path.is_dir());
    }

    #[test]
    fn make_dir_with_parents_on_an_existing_directory_says_so() {
        let dir = temp_dir();
        let path = dir.path().join("here");
        fs::create_dir(&path).expect("a fixture directory");
        let out = make_dir(&path, true, None).expect("an existing directory is fine");
        assert_eq!(
            line(&out),
            format!("mkdir: directory '{}' already exists", path.display())
        );
    }

    #[test]
    fn make_dir_on_an_existing_directory_names_the_path_and_the_reason() {
        let dir = temp_dir();
        let path = dir.path().join("taken");
        fs::create_dir(&path).expect("a fixture directory");
        let error = make_dir(&path, false, None).expect_err("one directory, once");
        let text = error.to_string();
        assert!(text.starts_with(&path.display().to_string()), "{text}");
        assert!(text.to_lowercase().contains("exist"), "{text}");
    }

    #[test]
    fn make_dir_without_parents_refuses_a_missing_parent() {
        let dir = temp_dir();
        let path = dir.path().join("absent").join("leaf");
        let error = make_dir(&path, false, None).expect_err("no parent to create it in");
        let text = error.to_string();
        assert!(text.starts_with(&path.display().to_string()), "{text}");
        assert!(text.contains("os error"), "{text}");
        assert!(!dir.path().join("absent").exists());
    }

    #[test]
    fn make_dir_refuses_a_name_ending_in_a_dot() {
        let dir = temp_dir();
        let path = dir.path().join("name.");
        let error = make_dir(&path, false, None).expect_err("the system strips the dot");
        assert!(error.to_string().contains("ends in a dot"), "{error}");
    }

    #[test]
    fn make_dir_treats_a_link_to_a_directory_as_an_existing_directory() {
        let dir = temp_dir();
        let real = dir.path().join("real");
        fs::create_dir(&real).expect("a fixture directory");
        let at = dir.path().join("alias");
        if !link(&real, &at, true) {
            return;
        }
        let refused = make_dir(&at, false, None).expect_err("a link is an entry already");
        assert!(refused.to_string().to_lowercase().contains("exist"));
        let out = make_dir(&at, true, None).expect("with parents it is simply there");
        assert!(out.contains("already exists"), "{out}");
        assert!(real.is_dir(), "the target is untouched");
    }

    #[test]
    fn make_dir_creates_a_vietnamese_name() {
        let dir = temp_dir();
        let path = dir.path().join("thư mục mới");
        let out = make_dir(&path, true, None).expect("a Vietnamese directory name");
        assert_eq!(
            line(&out),
            format!("mkdir: created directory '{}'", path.display())
        );
        assert!(path.is_dir());
    }

    #[test]
    fn make_dir_creates_a_name_with_a_space() {
        let dir = temp_dir();
        let path = dir.path().join("a name with spaces").join("child");
        let out = make_dir(&path, true, None).expect("spaces are ordinary characters");
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(lines.len(), 2, "the folder and the child: {out}");
        assert_eq!(
            lines[1],
            format!("mkdir: created directory '{}'", path.display())
        );
        assert!(path.is_dir());
    }

    #[test]
    fn make_dir_stops_before_creating_when_the_flag_is_set() {
        let dir = temp_dir();
        let path = dir.path().join("never");
        let flag = stop();
        let error = make_dir(&path, true, Some(&flag)).expect_err("a stopped call");
        assert_eq!(error.to_string(), "cancelled");
        assert!(!path.exists(), "nothing was created");
    }

    #[test]
    fn make_dir_refuses_an_empty_path() {
        let error = make_dir(Path::new(""), false, None).expect_err("no path, no directory");
        assert!(error.to_string().contains("empty path"), "{error}");
    }

    // ---- delete_path ----------------------------------------------------

    #[test]
    fn delete_path_removes_a_file() {
        let dir = temp_dir();
        let path = dir.path().join("gone.txt");
        write(&path, "bye\n");
        let out = delete_path(&path, false, false, None).expect("a removed file");
        assert_eq!(line(&out), format!("rm: removed '{}'", path.display()));
        assert!(!path.exists());
    }

    #[test]
    fn delete_path_removes_an_empty_directory_without_recursion() {
        let dir = temp_dir();
        let path = dir.path().join("empty");
        fs::create_dir(&path).expect("a fixture directory");
        delete_path(&path, false, false, None).expect("an empty directory needs no flag");
        assert!(!path.exists());
    }

    #[test]
    fn delete_path_refuses_a_directory_with_something_in_it() {
        let dir = temp_dir();
        let path = dir.path().join("full");
        write(&path.join("inside.txt"), "kept\n");
        let error =
            delete_path(&path, false, false, None).expect_err("recursion was not asked for");
        assert!(error.to_string().contains("recursive"), "{error}");
        assert!(path.join("inside.txt").is_file(), "nothing was removed");
    }

    #[test]
    fn delete_path_with_recursion_removes_a_whole_tree() {
        let dir = temp_dir();
        let path = dir.path().join("tree");
        write(&path.join("a.txt"), "a\n");
        write(&path.join("deep").join("b.txt"), "b\n");
        write(&path.join("deep").join("deeper").join("c.txt"), "c\n");
        let out = delete_path(&path, true, false, None).expect("a removed tree");
        assert_eq!(line(&out), format!("rm: removed '{}'", path.display()));
        assert!(!path.exists());
    }

    #[test]
    fn delete_path_names_a_missing_path_unless_it_is_forced() {
        let dir = temp_dir();
        let path = dir.path().join("never-there.txt");
        let error = delete_path(&path, false, false, None).expect_err("nothing to remove");
        let text = error.to_string();
        assert!(text.starts_with(&path.display().to_string()), "{text}");
        assert!(text.contains("os error"), "{text}");
        assert_eq!(
            delete_path(&path, false, true, None).expect("a forced delete says nothing"),
            ""
        );
    }

    #[test]
    fn delete_path_removes_a_link_and_leaves_its_target() {
        let dir = temp_dir();
        let real = dir.path().join("real");
        write(&real.join("keep.txt"), "kept\n");
        let at = dir.path().join("alias");
        if !link(&real, &at, true) {
            return;
        }
        delete_path(&at, true, false, None).expect("a removed link");
        assert!(!at.exists(), "the link is gone");
        assert!(real.join("keep.txt").is_file(), "the target is untouched");
    }

    #[test]
    fn delete_path_does_not_follow_a_link_inside_a_tree() {
        let dir = temp_dir();
        let outside = dir.path().join("outside");
        write(&outside.join("keep.txt"), "kept\n");
        let tree = dir.path().join("tree");
        fs::create_dir(&tree).expect("a fixture directory");
        if !link(&outside, &tree.join("alias"), true) {
            return;
        }
        delete_path(&tree, true, false, None).expect("a removed tree");
        assert!(!tree.exists());
        assert!(
            outside.join("keep.txt").is_file(),
            "the outside tree survives"
        );
    }

    #[test]
    fn delete_path_removes_a_vietnamese_name() {
        let dir = temp_dir();
        let path = dir.path().join("tệp tạm.txt");
        write(&path, "tạm\n");
        let out = delete_path(&path, false, false, None).expect("a Vietnamese file name");
        assert_eq!(line(&out), format!("rm: removed '{}'", path.display()));
        assert!(!path.exists());
    }

    #[test]
    fn delete_path_removes_a_path_with_a_space() {
        let dir = temp_dir();
        let folder = dir.path().join("a folder with spaces");
        let path = folder.join("a file.txt");
        write(&path, "x\n");
        delete_path(&path, false, false, None).expect("spaces are ordinary characters");
        assert!(!path.exists());
        delete_path(&folder, true, false, None).expect("the folder too");
        assert!(!folder.exists());
    }

    #[test]
    fn delete_path_stops_before_removing_when_the_flag_is_set() {
        let dir = temp_dir();
        let path = dir.path().join("kept.txt");
        write(&path, "kept\n");
        let flag = stop();
        let error = delete_path(&path, false, false, Some(&flag)).expect_err("a stopped call");
        assert_eq!(error.to_string(), "cancelled");
        assert!(path.is_file(), "nothing was removed");
    }

    #[test]
    fn delete_path_refuses_a_root_a_dot_entry_and_an_empty_path() {
        let root = if cfg!(windows) {
            Path::new("C:\\")
        } else {
            Path::new("/")
        };
        assert!(delete_path(root, true, false, None)
            .expect_err("a root is never a subject")
            .to_string()
            .contains("root directory"));
        assert!(delete_path(Path::new(".."), true, true, None)
            .expect_err("a dot entry is never a subject")
            .to_string()
            .contains("'.' or '..'"));
        assert!(delete_path(Path::new(""), false, true, None)
            .expect_err("no path, no delete")
            .to_string()
            .contains("empty path"));
    }

    // ---- copy_path ------------------------------------------------------

    #[test]
    fn copy_path_copies_a_file_and_says_where_it_went() {
        let dir = temp_dir();
        let from = dir.path().join("from.txt");
        let to = dir.path().join("to.txt");
        write(&from, "nội dung\n");
        let out = copy_path(&from, &to, false, false, None).expect("a copied file");
        assert_eq!(
            line(&out),
            format!("cp: '{}' -> '{}'", from.display(), to.display())
        );
        assert_eq!(read(&to), "nội dung\n");
        assert!(from.is_file(), "the source stays");
    }

    #[test]
    fn copy_path_into_an_existing_directory_keeps_the_source_name() {
        let dir = temp_dir();
        let from = dir.path().join("notes.txt");
        write(&from, "kept\n");
        let into = dir.path().join("folder");
        fs::create_dir(&into).expect("a fixture directory");
        let out = copy_path(&from, &into, false, false, None).expect("a copy into a directory");
        let landed = into.join("notes.txt");
        assert_eq!(
            line(&out),
            format!("cp: '{}' -> '{}'", from.display(), landed.display())
        );
        assert_eq!(read(&landed), "kept\n");
    }

    #[test]
    fn copy_path_names_a_missing_source() {
        let dir = temp_dir();
        let from = dir.path().join("absent.txt");
        let to = dir.path().join("target.txt");
        let error = copy_path(&from, &to, false, false, None).expect_err("nothing to copy");
        let text = error.to_string();
        assert!(text.starts_with(&from.display().to_string()), "{text}");
        assert!(text.contains("os error"), "{text}");
        assert!(!to.exists());
    }

    #[test]
    fn copy_path_refuses_an_existing_target_unless_asked_to_replace_it() {
        let dir = temp_dir();
        let from = dir.path().join("from.txt");
        let to = dir.path().join("to.txt");
        write(&from, "new\n");
        write(&to, "old\n");
        let error = copy_path(&from, &to, false, false, None).expect_err("the target is taken");
        assert!(error.to_string().contains("overwrite"), "{error}");
        assert_eq!(read(&to), "old\n", "the target is untouched");
        copy_path(&from, &to, false, true, None).expect("an allowed replacement");
        assert_eq!(read(&to), "new\n");
    }

    #[test]
    fn copy_path_needs_recursion_for_a_directory() {
        let dir = temp_dir();
        let from = dir.path().join("tree");
        write(&from.join("a.txt"), "a\n");
        let to = dir.path().join("copy");
        let error =
            copy_path(&from, &to, false, false, None).expect_err("a directory was not asked for");
        assert!(error.to_string().contains("recursive"), "{error}");
        assert!(!to.exists());
        let out = copy_path(&from, &to, true, false, None).expect("a copied tree");
        assert_eq!(
            line(&out),
            format!("cp: '{}' -> '{}'", from.display(), to.display())
        );
        assert_eq!(read(&to.join("a.txt")), "a\n");
    }

    #[test]
    fn copy_path_copies_a_tree_and_skips_the_links_inside_it() {
        let dir = temp_dir();
        let outside = dir.path().join("outside.txt");
        write(&outside, "outside\n");
        let from = dir.path().join("tree");
        write(&from.join("kept.txt"), "kept\n");
        if !link(&outside, &from.join("alias.txt"), false) {
            return;
        }
        let to = dir.path().join("copy");
        copy_path(&from, &to, true, false, None).expect("a copied tree");
        assert_eq!(read(&to.join("kept.txt")), "kept\n");
        assert!(
            !to.join("alias.txt").exists(),
            "a link inside a tree is not copied"
        );
    }

    #[test]
    fn copy_path_reads_through_a_link_given_as_the_source() {
        let dir = temp_dir();
        let real = dir.path().join("real.txt");
        write(&real, "through\n");
        let at = dir.path().join("alias.txt");
        if !link(&real, &at, false) {
            return;
        }
        let to = dir.path().join("copy.txt");
        copy_path(&at, &to, false, false, None).expect("a copied link's contents");
        assert_eq!(read(&to), "through\n");
        assert!(
            !fs::symlink_metadata(&to)
                .expect("the copy")
                .file_type()
                .is_symlink(),
            "the copy is a file, not a link"
        );
    }

    #[test]
    fn copy_path_refuses_to_copy_a_directory_into_itself() {
        let dir = temp_dir();
        let from = dir.path().join("tree");
        fs::create_dir(&from).expect("a fixture directory");
        let error = copy_path(&from, &from.join("inner"), true, false, None)
            .expect_err("a tree cannot hold its own copy");
        assert!(error.to_string().contains("into itself"), "{error}");
        assert!(!from.join("inner").exists());
    }

    #[test]
    fn copy_path_refuses_the_same_file_twice() {
        let dir = temp_dir();
        let path = dir.path().join("one.txt");
        write(&path, "x\n");
        let error = copy_path(&path, &path, false, false, None).expect_err("one file, twice");
        assert!(error.to_string().contains("same file"), "{error}");
    }

    #[test]
    fn copy_path_copies_a_vietnamese_name() {
        let dir = temp_dir();
        let from = dir.path().join("bản gốc.txt");
        let to = dir.path().join("bản sao.txt");
        write(&from, "Tiếng Việt có dấu\n");
        let out = copy_path(&from, &to, false, false, None).expect("a Vietnamese pair of names");
        assert_eq!(
            line(&out),
            format!("cp: '{}' -> '{}'", from.display(), to.display())
        );
        assert_eq!(read(&to), "Tiếng Việt có dấu\n");
    }

    #[test]
    fn copy_path_copies_a_path_with_a_space() {
        let dir = temp_dir();
        let from = dir.path().join("a file with spaces.txt");
        let to = dir.path().join("another file.txt");
        write(&from, "x\n");
        copy_path(&from, &to, false, false, None).expect("spaces are ordinary characters");
        assert_eq!(read(&to), "x\n");
    }

    #[test]
    fn copy_path_stops_before_copying_when_the_flag_is_set() {
        let dir = temp_dir();
        let from = dir.path().join("from.txt");
        let to = dir.path().join("to.txt");
        write(&from, "x\n");
        let flag = stop();
        let error = copy_path(&from, &to, false, false, Some(&flag)).expect_err("a stopped call");
        assert_eq!(error.to_string(), "cancelled");
        assert!(!to.exists(), "nothing was written");
    }

    // ---- move_path ------------------------------------------------------

    #[test]
    fn move_path_renames_a_file() {
        let dir = temp_dir();
        let from = dir.path().join("from.txt");
        let to = dir.path().join("to.txt");
        write(&from, "moved\n");
        let out = move_path(&from, &to, false, None).expect("a renamed file");
        assert_eq!(
            line(&out),
            format!("mv: renamed '{}' -> '{}'", from.display(), to.display())
        );
        assert!(!from.exists());
        assert_eq!(read(&to), "moved\n");
    }

    #[test]
    fn move_path_into_an_existing_directory_keeps_the_source_name() {
        let dir = temp_dir();
        let from = dir.path().join("notes.txt");
        write(&from, "kept\n");
        let into = dir.path().join("folder");
        fs::create_dir(&into).expect("a fixture directory");
        let out = move_path(&from, &into, false, None).expect("a move into a directory");
        let landed = into.join("notes.txt");
        assert_eq!(
            line(&out),
            format!("mv: renamed '{}' -> '{}'", from.display(), landed.display())
        );
        assert!(landed.is_file());
        assert!(!from.exists());
    }

    #[test]
    fn move_path_names_a_missing_source() {
        let dir = temp_dir();
        let from = dir.path().join("absent.txt");
        let to = dir.path().join("target.txt");
        let error = move_path(&from, &to, false, None).expect_err("nothing to move");
        let text = error.to_string();
        assert!(text.starts_with(&from.display().to_string()), "{text}");
        assert!(text.contains("os error"), "{text}");
    }

    #[test]
    fn move_path_refuses_an_existing_target_unless_asked_to_replace_it() {
        let dir = temp_dir();
        let from = dir.path().join("from.txt");
        let to = dir.path().join("to.txt");
        write(&from, "new\n");
        write(&to, "old\n");
        let error = move_path(&from, &to, false, None).expect_err("the target is taken");
        assert!(error.to_string().contains("overwrite"), "{error}");
        assert_eq!(read(&to), "old\n");
        assert!(from.is_file());
        move_path(&from, &to, true, None).expect("an allowed replacement");
        assert_eq!(read(&to), "new\n");
        assert!(!from.exists());
    }

    #[test]
    fn move_path_moves_a_directory_with_its_contents() {
        let dir = temp_dir();
        let from = dir.path().join("tree");
        write(&from.join("a.txt"), "a\n");
        write(&from.join("deep").join("b.txt"), "b\n");
        let to = dir.path().join("moved");
        let out = move_path(&from, &to, false, None).expect("a renamed tree");
        assert_eq!(
            line(&out),
            format!("mv: renamed '{}' -> '{}'", from.display(), to.display())
        );
        assert!(!from.exists());
        assert_eq!(read(&to.join("deep").join("b.txt")), "b\n");
    }

    #[test]
    fn move_path_refuses_to_move_a_directory_into_itself() {
        let dir = temp_dir();
        let from = dir.path().join("tree");
        write(&from.join("a.txt"), "a\n");
        let error = move_path(&from, &from.join("inner"), false, None)
            .expect_err("a tree cannot hold itself");
        assert!(error.to_string().contains("into itself"), "{error}");
    }

    #[test]
    fn move_path_moves_a_link_as_a_link() {
        let dir = temp_dir();
        let real = dir.path().join("real.txt");
        write(&real, "kept\n");
        let at = dir.path().join("alias.txt");
        if !link(&real, &at, false) {
            return;
        }
        let to = dir.path().join("moved.txt");
        move_path(&at, &to, false, None).expect("a moved link");
        assert!(
            fs::symlink_metadata(&to)
                .expect("the moved entry")
                .file_type()
                .is_symlink(),
            "the link is still a link"
        );
        assert_eq!(read(&real), "kept\n", "the target is untouched");
    }

    #[test]
    fn move_path_moves_a_vietnamese_name() {
        let dir = temp_dir();
        let from = dir.path().join("tên cũ.txt");
        let to = dir.path().join("tên mới.txt");
        write(&from, "dời chỗ\n");
        let out = move_path(&from, &to, false, None).expect("a Vietnamese pair of names");
        assert_eq!(
            line(&out),
            format!("mv: renamed '{}' -> '{}'", from.display(), to.display())
        );
        assert_eq!(read(&to), "dời chỗ\n");
    }

    #[test]
    fn move_path_moves_a_path_with_a_space() {
        let dir = temp_dir();
        let from = dir.path().join("old name.txt");
        let to = dir.path().join("new name.txt");
        write(&from, "x\n");
        move_path(&from, &to, false, None).expect("spaces are ordinary characters");
        assert!(to.is_file());
        assert!(!from.exists());
    }

    #[test]
    fn move_path_stops_before_moving_when_the_flag_is_set() {
        let dir = temp_dir();
        let from = dir.path().join("from.txt");
        let to = dir.path().join("to.txt");
        write(&from, "x\n");
        let flag = stop();
        let error = move_path(&from, &to, false, Some(&flag)).expect_err("a stopped call");
        assert_eq!(error.to_string(), "cancelled");
        assert!(from.is_file(), "nothing moved");
        assert!(!to.exists());
    }

    #[test]
    fn move_path_refuses_a_root_and_a_dot_entry() {
        let root = if cfg!(windows) {
            Path::new("C:\\")
        } else {
            Path::new("/")
        };
        let to = std::env::temp_dir();
        assert!(move_path(root, &to, true, None)
            .expect_err("a root is never a subject")
            .to_string()
            .contains("root directory"));
        assert!(move_path(Path::new(".."), &to, true, None)
            .expect_err("a dot entry is never a subject")
            .to_string()
            .contains("'.' or '..'"));
    }

    // ---- stamp_path -----------------------------------------------------

    #[test]
    fn stamp_path_moves_a_files_time_forward() {
        let dir = temp_dir();
        let path = dir.path().join("note.txt");
        write(&path, "kept\n");
        let before = age(&path);
        let out = stamp_path(&path, false, None).expect("a stamped file");
        assert_eq!(line(&out), format!("touch '{}'", path.display()));
        assert!(modified(&path) > before, "the time moved");
        assert_eq!(read(&path), "kept\n", "the contents are untouched");
    }

    #[test]
    fn stamp_path_creates_an_empty_file_when_asked() {
        let dir = temp_dir();
        let path = dir.path().join("fresh.txt");
        let out = stamp_path(&path, true, None).expect("a created file");
        assert_eq!(line(&out), format!("touch '{}'", path.display()));
        assert!(path.is_file());
        assert_eq!(read(&path), "");
    }

    #[test]
    fn stamp_path_without_create_leaves_a_missing_path_alone() {
        let dir = temp_dir();
        let path = dir.path().join("never.txt");
        assert_eq!(
            stamp_path(&path, false, None).expect("nothing to stamp, nothing to say"),
            ""
        );
        assert!(!path.exists());
    }

    #[test]
    fn stamp_path_names_a_missing_parent_directory() {
        let dir = temp_dir();
        let path = dir.path().join("absent").join("leaf.txt");
        let error = stamp_path(&path, true, None).expect_err("no directory to create it in");
        let text = error.to_string();
        assert!(text.starts_with(&path.display().to_string()), "{text}");
        assert!(text.contains("os error"), "{text}");
    }

    #[test]
    fn stamp_path_stamps_a_directory_that_holds_something() {
        let dir = temp_dir();
        let path = dir.path().join("folder");
        write(&path.join("inside.txt"), "kept\n");
        let before = age(&path);
        stamp_path(&path, false, None).expect("a stamped directory");
        assert!(modified(&path) > before, "the directory's own time moved");
        assert_eq!(read(&path.join("inside.txt")), "kept\n");
    }

    #[test]
    fn stamp_path_follows_a_link_to_its_target() {
        let dir = temp_dir();
        let real = dir.path().join("real.txt");
        write(&real, "kept\n");
        let at = dir.path().join("alias.txt");
        if !link(&real, &at, false) {
            return;
        }
        let before = age(&real);
        stamp_path(&at, false, None).expect("a stamped link");
        assert!(modified(&real) > before, "the target's time moved");
        assert!(
            fs::symlink_metadata(&at)
                .expect("the link")
                .file_type()
                .is_symlink(),
            "the link is still a link"
        );
    }

    #[test]
    fn stamp_path_stamps_a_vietnamese_name() {
        let dir = temp_dir();
        let path = dir.path().join("ghi chú.txt");
        write(&path, "x\n");
        let before = age(&path);
        let out = stamp_path(&path, false, None).expect("a Vietnamese file name");
        assert_eq!(line(&out), format!("touch '{}'", path.display()));
        assert!(modified(&path) > before);
    }

    #[test]
    fn stamp_path_creates_a_name_with_a_space() {
        let dir = temp_dir();
        let path = dir.path().join("a file with spaces.txt");
        stamp_path(&path, true, None).expect("spaces are ordinary characters");
        assert!(path.is_file());
    }

    #[test]
    fn stamp_path_refuses_a_name_ending_in_a_dot() {
        let dir = temp_dir();
        let path = dir.path().join("name.");
        let error = stamp_path(&path, true, None).expect_err("the system strips the dot");
        assert!(error.to_string().contains("ends in a dot"), "{error}");
        assert!(!path.exists());
    }

    #[test]
    fn stamp_path_stops_before_touching_when_the_flag_is_set() {
        let dir = temp_dir();
        let path = dir.path().join("kept.txt");
        write(&path, "kept\n");
        let before = modified(&path);
        let flag = stop();
        let error = stamp_path(&path, false, Some(&flag)).expect_err("a stopped call");
        assert_eq!(error.to_string(), "cancelled");
        assert_eq!(modified(&path), before, "the time is unchanged");
    }

    // ---- write_many_files -----------------------------------------------

    #[test]
    fn write_many_files_fills_every_file_and_answers_the_content() {
        let dir = temp_dir();
        let paths = vec![dir.path().join("one.txt"), dir.path().join("two.txt")];
        let out = write_many_files(&paths, "nội dung\n", false, None).expect("two written files");
        assert_eq!(out, "nội dung\n", "the payload comes back");
        for path in &paths {
            assert_eq!(read(path), "nội dung\n");
        }
    }

    #[test]
    fn write_many_files_replaces_by_default_and_appends_when_asked() {
        let dir = temp_dir();
        let path = dir.path().join("log.txt");
        write(&path, "first\n");
        let one = std::slice::from_ref(&path);
        write_many_files(one, "second\n", false, None).expect("a replaced file");
        assert_eq!(read(&path), "second\n");
        write_many_files(one, "third\n", true, None).expect("an appended file");
        assert_eq!(read(&path), "second\nthird\n");
    }

    #[test]
    fn write_many_files_with_no_paths_answers_the_content() {
        assert_eq!(
            write_many_files(&[], "payload\n", false, None).expect("nothing to write"),
            "payload\n"
        );
    }

    #[test]
    fn write_many_files_reports_one_line_per_failed_path() {
        let dir = temp_dir();
        let good = dir.path().join("good.txt");
        let bad = dir.path().join("absent").join("bad.txt");
        let paths = vec![bad.clone(), good.clone()];
        let error = write_many_files(&paths, "x\n", false, None).expect_err("one path is unusable");
        let text = error.to_string();
        assert_eq!(
            text.lines().count(),
            1,
            "one failing path, one line: {text}"
        );
        assert!(text.starts_with(&bad.display().to_string()), "{text}");
        assert_eq!(read(&good), "x\n", "the usable path was still written");
    }

    #[test]
    fn write_many_files_refuses_a_directory() {
        let dir = temp_dir();
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).expect("a fixture directory");
        let paths = vec![folder.clone()];
        let error =
            write_many_files(&paths, "x\n", false, None).expect_err("a directory is not a file");
        assert!(
            error.to_string().starts_with(&folder.display().to_string()),
            "{error}"
        );
    }

    #[test]
    fn write_many_files_writes_through_a_link_to_its_target() {
        let dir = temp_dir();
        let real = dir.path().join("real.txt");
        write(&real, "old\n");
        let at = dir.path().join("alias.txt");
        if !link(&real, &at, false) {
            return;
        }
        let paths = vec![at.clone()];
        write_many_files(&paths, "new\n", false, None).expect("a written link");
        assert_eq!(read(&real), "new\n");
        assert!(
            fs::symlink_metadata(&at)
                .expect("the link")
                .file_type()
                .is_symlink(),
            "the link is still a link"
        );
    }

    #[test]
    fn write_many_files_writes_vietnamese_names_and_a_space() {
        let dir = temp_dir();
        let paths = vec![
            dir.path().join("tệp một.txt"),
            dir.path().join("thư mục có dấu cách").join("tệp hai.txt"),
        ];
        fs::create_dir_all(paths[1].parent().expect("a parent")).expect("a fixture directory");
        let body = "Xin chào 👋 — một dòng\n";
        write_many_files(&paths, body, false, None).expect("two Vietnamese names");
        for path in &paths {
            assert_eq!(read(path), body, "the payload is never split");
        }
    }

    #[test]
    fn write_many_files_stops_before_writing_when_the_flag_is_set() {
        let dir = temp_dir();
        let path = dir.path().join("never.txt");
        let paths = vec![path.clone()];
        let flag = stop();
        let error =
            write_many_files(&paths, "x\n", false, Some(&flag)).expect_err("a stopped call");
        assert_eq!(error.to_string(), "cancelled");
        assert!(!path.exists());
    }

    #[test]
    fn write_many_files_refuses_an_empty_path() {
        let paths = vec![PathBuf::new()];
        let error = write_many_files(&paths, "x\n", false, None).expect_err("no path, no file");
        assert!(error.to_string().contains("empty path"), "{error}");
    }

    // ---- resolution and path forms --------------------------------------

    #[test]
    fn a_relative_path_is_resolved_against_the_working_directory() {
        let cwd = std::env::current_dir().expect("the working directory");
        assert_eq!(
            resolve(Path::new("a/b.txt")).expect("a resolved path"),
            cwd.join("a").join("b.txt")
        );
        assert!(!rooted(Path::new("a/b.txt")));
        assert_eq!(
            resolve(Path::new("./a/b.txt")).expect("a resolved path"),
            cwd.join("./a/b.txt"),
            "a leading '.' still means the working directory"
        );
        assert!(!rooted(Path::new("./a/b.txt")));
    }

    #[test]
    fn a_rooted_path_is_taken_as_written() {
        let written = if cfg!(windows) {
            PathBuf::from("C:\\a\\b.txt")
        } else {
            PathBuf::from("/a/b.txt")
        };
        assert_eq!(resolve(&written).expect("a rooted path"), written);
        assert!(rooted(&written));
    }

    #[cfg(windows)]
    #[test]
    fn a_posix_drive_spelling_reaches_the_drive() {
        assert_eq!(
            resolve(Path::new("/d/tmp/x.txt")).expect("a driven path"),
            PathBuf::from("D:\\tmp\\x.txt")
        );
        assert_eq!(
            resolve(Path::new("/docs")).expect("an ordinary rooted name"),
            PathBuf::from("/docs")
        );
    }

    #[test]
    fn the_separator_and_dot_tests_read_the_last_component() {
        assert!(ends_with_separator(Path::new("a/b/")));
        assert!(!ends_with_separator(Path::new("a/b")));
        assert!(ambiguous_name(Path::new("a/b.")));
        assert!(ambiguous_name(Path::new("a/b ")));
        assert!(!ambiguous_name(Path::new("a/b")));
        assert!(ends_in_dot_entry(Path::new("a/..")));
        assert!(ends_in_dot_entry(Path::new("./")));
        assert!(!ends_in_dot_entry(Path::new("a/b")));
    }

    #[test]
    fn an_existing_destination_directory_keeps_the_source_name() {
        let dir = temp_dir();
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).expect("a fixture directory");
        // Written with the platform's own separator, because it is the file
        // name of a path that has to be read here, not a Windows path spelled on
        // a machine that has one.
        let source = Path::new("src").join("notes.txt");
        assert_eq!(place(&folder, &source), folder.join("notes.txt"));
        let missing = dir.path().join("absent");
        assert_eq!(
            place(&missing, &source),
            missing,
            "a destination that is not a directory is taken as written"
        );
    }

    #[test]
    fn a_created_directory_is_shown_the_way_the_argument_was_written() {
        let cwd = std::env::current_dir().expect("the working directory");
        assert_eq!(
            shown_like(&cwd.join("a").join("b"), Path::new("a/b")),
            display(Path::new("a").join("b").as_path()),
            "a relative argument reports a relative path"
        );
        let absolute = cwd.join("a").join("b");
        assert_eq!(
            shown_like(&absolute, &absolute),
            display(&absolute),
            "an absolute argument reports an absolute path"
        );
    }

    #[test]
    fn a_destination_is_shown_as_written_unless_it_was_redirected() {
        let given = Path::new("C:\\work\\notes.txt");
        let destination = Path::new("C:\\work\\notes.txt");
        assert_eq!(
            shown_target(given, destination, destination),
            "C:\\work\\notes.txt"
        );
        let into = Path::new("C:\\work\\folder");
        let landed = Path::new("C:\\work\\folder\\notes.txt");
        assert_eq!(
            shown_target(given, into, landed),
            "C:\\work\\folder\\notes.txt"
        );
    }

    #[test]
    fn copy_path_replaces_a_read_only_destination_when_allowed() {
        let dir = temp_dir();
        let from = dir.path().join("from.txt");
        let to = dir.path().join("to.txt");
        write(&from, "new\n");
        write(&to, "old\n");
        let mut permissions = fs::metadata(&to).expect("the target's facts").permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&to, permissions).expect("a read-only target");
        let error = copy_path(&from, &to, false, false, None).expect_err("the target is taken");
        assert!(error.to_string().contains("overwrite"), "{error}");
        copy_path(&from, &to, false, true, None).expect("the attribute is cleared to replace it");
        assert_eq!(read(&to), "new\n");
    }

    #[test]
    fn delete_path_removes_a_read_only_file() {
        let dir = temp_dir();
        let path = dir.path().join("marked.txt");
        write(&path, "kept\n");
        let mut permissions = fs::metadata(&path).expect("the file's facts").permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&path, permissions).expect("a read-only file");
        delete_path(&path, false, false, None).expect("a read-only file still goes");
        assert!(!path.exists());
    }

    #[test]
    fn a_tree_inside_another_is_recognised() {
        let dir = temp_dir();
        let outer = dir.path().join("outer");
        fs::create_dir_all(outer.join("inner")).expect("a fixture tree");
        assert!(inside(&outer.join("inner"), &outer));
        assert!(inside(&outer.join("inner").join("not-yet"), &outer));
        assert!(!inside(&outer, &outer));
        assert!(!inside(&dir.path().join("sibling"), &outer));
    }

    #[test]
    fn a_missing_chain_is_reported_shallowest_first() {
        let dir = temp_dir();
        let target = dir.path().join("one").join("two");
        assert_eq!(
            missing_directories(&target),
            vec![dir.path().join("one"), target.clone()]
        );
        fs::create_dir_all(&target).expect("a fixture tree");
        assert!(missing_directories(&target).is_empty());
    }
}
