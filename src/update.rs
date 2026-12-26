//! Updating the installed executable: comparing a release tag against this
//! build's version, checking a download against the published checksums,
//! taking the executable out of the release archive, replacing the running
//! file on Windows, and remembering when that was last asked.
//!
//! Nothing here opens a socket. The request belongs to `main.rs`, where the
//! client, the timeout and the wording the reader sees live; this module is
//! the part that decides what an answer *means*, and every part of it can be
//! exercised without a server. That split is what makes the dangerous step —
//! writing over the executable a process is running from — testable with three
//! files in a temporary directory instead of a real installation.
//!
//! The order of the steps is the design, and it only moves in one direction:
//!
//! 1. compare the tag with this build's version, so a release that is not
//!    newer costs nothing beyond one request;
//! 2. verify the downloaded bytes against the digest the release publishes,
//!    because a file that arrived wrong is worse than a file that did not
//!    arrive: the second leaves a working installation behind;
//! 3. take the one executable out of the archive, because the archive is a
//!    container the release builder chose, not a thing to run;
//! 4. and only then replace the file, through the one sequence Windows allows
//!    while the old image is still mapped.
//!
//! Each step refuses rather than guesses. The tag must be three numbers, the
//! digest must match exactly, the archive must hold one executable named for the
//! release and no second one to choose between. A caller that gets a refusal has
//! installed nothing, which is the only outcome this module can promise; a
//! caller that gets `Ok` has a new executable at the path it named, or the old
//! one exactly where it was.
//!
//! The 24-hour record exists because a version check is the one thing an
//! interactive program does that a user never asked for. One line of text,
//! read at every start, written once per check: a start that finds a fresh
//! record says nothing and asks nothing, and a record that cannot be read is
//! treated as no record rather than as an error, so a stale or hand-edited
//! file can only cost one request, never a failed start.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};

use zip::ZipArchive;

// ---------------------------------------------------------------------------
// Versions
// ---------------------------------------------------------------------------

/// A release version: major.minor.patch, as a tag spells it.
///
/// The numbers are held as numbers, and that is the whole point of the type:
/// compared as text, `"0.10.0"` sorts before `"0.9.0"`, which is exactly the
/// pair a release table gets wrong the first time a minor number reaches two
/// digits. The ordering the derives give is the ordering of the fields, so the
/// declaration order — major, then minor, then patch — is the comparison, and
/// must not be rearranged.
///
/// There is no field for a pre-release or for build metadata, because nothing
/// this type is asked decides anything with them: `parse` drops the suffix, so
/// `0.3.1`, `0.3.1-rc.1` and `0.3.1+build.7` are one version here and compare
/// equal. A pre-release is a label the publisher puts on an artifact that is
/// already at that version's number; treating it as lower would hide it, and
/// treating it as higher would offer a beta of the same version as an update
/// over the release.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct Version {
    major: u64,
    minor: u64,
    patch: u64,
}

impl Version {
    /// `v0.3.1`, `0.3.1`, `v0.3.1-beta.2+build` — the numeric triple is what
    /// counts.
    ///
    /// The leading `v` is what makes a version a tag, so a tag is accepted with
    /// and without it and the number is stored either way; a tag that reaches
    /// this function from the releases endpoint always has it. Everything from
    /// the first `-` or `+` onwards is a suffix the release process adds for
    /// its own reasons, and is dropped before the numbers are read.
    ///
    /// `None` for anything that is not exactly three numbers, including a
    /// fourth component: a version with a part this type has no place for
    /// cannot be compared with one that has three, and quietly ignoring the
    /// extra part would compare the wrong pair and answer with confidence. A
    /// build whose own version fails here is a build that was packaged wrong,
    /// and the caller is expected to say so rather than update on a guess.
    pub(crate) fn parse(text: &str) -> Option<Version> {
        let text = text.trim();
        let text = text.strip_prefix('v').unwrap_or(text);
        // A suffix starts at the first `-` or `+`, whichever comes first;
        // `v0.3.1-beta.2+build` cuts at the `-`.
        let core = text.split(['-', '+']).next().unwrap_or(text);
        let mut numbers = core.split('.');
        let major = numbers.next()?.parse().ok()?;
        let minor = numbers.next()?.parse().ok()?;
        let patch = numbers.next()?.parse().ok()?;
        if numbers.next().is_some() {
            return None;
        }
        Some(Version {
            major,
            minor,
            patch,
        })
    }

    /// The tag this version is published under: `v0.3.1`.
    ///
    /// The `v` is added rather than remembered, so a version parsed from a tag
    /// without one still prints the form the endpoint and the archive names
    /// use. This is the only way a version is turned back into text, which is
    /// what keeps `Version::parse` and this function inverse to each other for
    /// every tag without a suffix.
    pub(crate) fn tag(&self) -> String {
        let Version {
            major,
            minor,
            patch,
        } = *self;
        format!("v{major}.{minor}.{patch}")
    }
}

// ---------------------------------------------------------------------------
// The release, as the endpoint states it
// ---------------------------------------------------------------------------

/// What the releases endpoint said, as far as an update needs it.
///
/// A release body carries more than this — an author, dates, prose, download
/// counts, the commit it was built from — and none of it is read. Every field
/// kept is one more thing whose absence has to be handled, so the fields that
/// are kept are the four an update cannot do without: the tag it was published
/// under, that tag as a version, the page to point a reader at, and the files
/// the release carries.
#[derive(Debug, Clone)]
pub(crate) struct Release {
    pub tag: String,
    pub version: Version,
    pub html_url: String,
    pub assets: Vec<Asset>,
}

/// One file a release carries: the archive for a platform, the checksums file,
/// sometimes a signature beside them.
#[derive(Debug, Clone)]
pub(crate) struct Asset {
    pub name: String,
    pub url: String,
}

/// The release body as JSON, read into a `Release`. No network, no assumptions
/// about the order of the fields.
///
/// Fields are looked up by name in the parsed document rather than deserialized
/// into a struct with derived names. A struct would be shorter, but it would
/// also pin the shape: a body that carries an unexpected member, or lists the
/// members in another order, or has one of the optional fields absent would
/// become a parse error instead of a release, and the one field the decision
/// rests on — the tag — would be lost with all the others.
///
/// The tag is required and must be a version: it is the input to the comparison,
/// and there is no useful answer to "is this newer" without it. `html_url` and
/// `assets` fall back to nothing, because a body that omitted them still names a
/// release: the page link appears in a message, and a release with no assets is
/// reported by [`asset_named`] as one this build cannot install. An asset that
/// lists no name or no URL is dropped instead of kept half-formed, since neither
/// can be selected or fetched.
pub(crate) fn release_from_json(body: &str) -> Result<Release> {
    let document: serde_json::Value =
        serde_json::from_str(body).context("the release body is not JSON")?;
    let object = document
        .as_object()
        .context("the release body is not a JSON object")?;
    let tag = object
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .context("the release body names no tag")?;
    let version =
        Version::parse(tag).with_context(|| format!("the release tag `{tag}` is not a version"))?;
    let html_url = object
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_string();
    let assets = object
        .get("assets")
        .and_then(serde_json::Value::as_array)
        .map(|listed| {
            listed
                .iter()
                .filter_map(|asset| {
                    let asset = asset.as_object()?;
                    let name = asset.get("name")?.as_str()?;
                    // The body offers the same file twice: `url` is the
                    // endpoint that needs an accept header to hand back the
                    // bytes, and `browser_download_url` is the file itself. A
                    // plain GET can fetch the second, so it is preferred, and
                    // the first is the fallback for a body that omits it.
                    let url = asset
                        .get("browser_download_url")
                        .or_else(|| asset.get("url"))?
                        .as_str()?;
                    Some(Asset {
                        name: name.to_string(),
                        url: url.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Release {
        tag: tag.to_string(),
        version,
        html_url,
        assets,
    })
}

/// The asset whose name ends with `suffix`, exactly.
///
/// One release lists the archive for every platform, the checksums file, and
/// sometimes a signature beside each of them, so the caller asks for the tail of
/// the name it wants: the whole `aivora-v0.3.1-x86_64-pc-windows-msvc.zip`, or
/// just `SHA256SUMS.txt`. The comparison is exact at the end of the name and
/// case-sensitive; there is no fuzzy matching, because "close enough" here means
/// installing another platform's build over this executable.
///
/// A name that matches one asset exactly wins outright — that is the ordinary
/// case, and it must not be affected by anything else in the list. Otherwise a
/// single asset ending with the suffix is taken, and two or more are not: two
/// assets with the same tail are two different builds, and nothing in the body
/// says which of them this machine runs, so the honest answer is that the file
/// this build needs is not here.
pub(crate) fn asset_named<'a>(release: &'a Release, name: &str) -> Option<&'a Asset> {
    if let Some(exact) = release.assets.iter().find(|asset| asset.name == name) {
        return Some(exact);
    }
    let mut ending = release
        .assets
        .iter()
        .filter(|asset| asset.name.ends_with(name));
    let only = ending.next()?;
    if ending.next().is_some() {
        return None;
    }
    Some(only)
}

// ---------------------------------------------------------------------------
// Checksums
// ---------------------------------------------------------------------------

/// `SHA256SUMS.txt`: one `<hex>  <name>` per line. Names map to lowercase hex.
///
/// The format is the one `sha256sum` writes: the digest, two spaces, then the
/// file name it belongs to. A line written in binary mode marks the name with a
/// `*` where the single space would be — `sha256sum -b` writes that — and is
/// read here as the same line, because the flag records how the digest was
/// taken from a file, not what the file is, and both digests cover the same
/// bytes. Names with spaces in them survive: the name is everything after the
/// digest, trimmed, not a single whitespace-delimited token.
///
/// Lines that cannot be read are skipped, never fatal. The file is machine
/// output assembled by a release script, and what it may contain besides the
/// pairs — a blank line, a signature block, a note appended by hand — has no
/// bearing on whether a digest is a digest. Skipping is safe because the caller
/// does not trust this function to be complete: it looks up the one name it
/// downloaded and refuses to install when that name is absent, so a file that
/// lost a line installs nothing it cannot verify, and a file that gained a note
/// still verifies everything it names.
///
/// Keys are the names as written. Values are lowercased so that a file which
/// spells its digests in capitals compares equal to the hash this build
/// computes, which is always lowercase.
pub(crate) fn parse_sums(text: &str) -> BTreeMap<String, String> {
    let mut sums = BTreeMap::new();
    // `lines` strips the `\r` of a CRLF file, which is what a checksums file
    // produced on Windows arrives with, so the name never ends in one.
    for line in text.lines() {
        let Some((digest, rest)) = line.split_once(char::is_whitespace) else {
            continue;
        };
        let digest = digest.trim();
        if !is_sha256_hex(digest) {
            continue;
        }
        let name = rest.trim_start().trim_start_matches('*').trim_end();
        if name.is_empty() {
            continue;
        }
        sums.insert(name.to_string(), digest.to_ascii_lowercase());
    }
    sums
}

/// Whether `text` is a SHA-256 digest spelled in hex: 64 characters, nothing
/// else.
///
/// Checked before a line is believed, so a header line, a PGP armour line or a
/// comment that happens to contain two tokens cannot enter the map as a digest
/// that will then never match anything and be reported as a corrupted download.
fn is_sha256_hex(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Check `bytes` against a hex digest; `Err` names both digests.
///
/// The hash comes from `aivora_gate::sha256_hex`, the SHA-256 the workspace
/// already carries for the gate's argument fingerprints. That is one
/// implementation with its own known-answer tests, used here rather than a
/// checksum crate added for a code path that runs once per update, and it
/// keeps the number of ways this workspace can compute a SHA-256 at one.
///
/// The comparison ignores case, because the digest travels through a text file
/// that may spell it either way, and trims surrounding whitespace, because the
/// expected value usually arrives with a newline. Neither is a weakening: a
/// digest is 64 hex digits, and case is not part of what it means.
///
/// A mismatch is not a warning to be printed and moved past. The caller's only
/// use for this answer is the decision whether to replace a working executable,
/// so the error carries both digests — the published one and the one the bytes
/// actually have — and the caller decides what to tell the reader. Nothing is
/// unpacked and nothing is replaced on this path.
pub(crate) fn verify_sha256(bytes: &[u8], expected: &str) -> Result<()> {
    let actual = aivora_gate::sha256_hex(bytes);
    let expected = expected.trim();
    if !actual.eq_ignore_ascii_case(expected) {
        bail!(
            "checksum mismatch: the release publishes {expected}, the download hashes to {actual}"
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// The archive
// ---------------------------------------------------------------------------

/// The name of the executable inside the release archive.
///
/// A literal `.exe`, not the binary's name plus this platform's suffix: the
/// archive the updater fetches is the Windows build — `UPDATE_ARCHIVE` names it
/// in `release.rs` — so the file it holds is named this way whichever platform
/// unpacks it. Written here rather than derived from `current_exe`, which under
/// `cargo test` is the harness and not the file an update replaces.
const ARCHIVE_EXE: &str = "aivora.exe";

/// The last component of an entry's path, with either separator treated as one.
///
/// Zip entries are written with `/`, but a packer that ran on Windows has been
/// known to write `\`; both spell a directory, and which directory is the
/// packaging script's business rather than this function's.
fn entry_file_name(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

/// Whether an entry's name marks it as a program rather than content travelling
/// beside one: a file name ending in `.exe`.
///
/// `.exe` and nothing else, because the archive this reads is built for Windows
/// whichever machine is looking at it, so the extension is the marker the
/// release process actually uses. Case is ignored: a Windows file name is not
/// case sensitive, and a packer that wrote `AIVORA.EXE` shipped the same binary.
fn looks_like_a_program(file_name: &str) -> bool {
    file_name.to_ascii_lowercase().ends_with(".exe")
}

/// The names an entry list is reported by, quoted, so a refused archive says
/// what it found instead of only what it wanted.
fn quoted_list(names: &[String]) -> String {
    names
        .iter()
        .map(|name| format!("`{name}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The executable inside the release archive.
///
/// The archive is a container the release builder writes, and it may carry the
/// documentation that ships with the same release; what it must carry is
/// [`ARCHIVE_EXE`]. Everything else in it is content: ignored, whatever it is
/// named. A release that put `README.md` beside the binary is not a wrong
/// archive, and refusing it because it has more than one entry would leave every
/// machine that runs the previous version unable to update — the reason this
/// reads names instead of counting entries.
///
/// Exactly one program, and a refusal rather than a ranking. An archive holding
/// `aivora.exe` and a second `.exe` is not a corrupted download — the digest has
/// already tied these bytes to the release by the time this runs — it is a shape
/// this code cannot read with confidence. Which of the two an update should
/// install is the packaging script's decision, and picking here, from whatever
/// order the packer happened to write, would mean overwriting a running binary
/// with a guess. Refusing costs the reader one manual download; guessing costs
/// them an installation. The same refusal from the other side covers an archive
/// whose only program is named something else: a file called `aivora-setup.exe`
/// is not this program, and installing it would replace the app with the
/// installer.
///
/// An entry below a directory is taken by its file name alone, so `bin/aivora.exe`
/// is the program just as `aivora.exe` at the top is. A zip carries names, not
/// directories: `bin/` is a prefix on one entry, nothing here writes a tree out,
/// and nothing else in the update reads the name — the bytes go straight to the
/// path the running image occupies. Requiring the root would be a second
/// convention kept in this function rather than in the script that decides it.
pub(crate) fn exe_from_zip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).context("the download is not a zip archive")?;
    // Every entry is classified first and the chosen one read afterwards: opening
    // an entry borrows the archive, so the pass that reads the bytes cannot be
    // the pass that decides which entry they are in.
    let mut programs: Vec<(usize, String)> = Vec::new();
    let mut content: Vec<String> = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index_data(index)
            .context("read the archive's entry list")?;
        if entry.is_dir() {
            continue;
        }
        // A name the archive cannot spell is not the executable and is not
        // reported as candidate content either: it is unreadable, and neither
        // answer depends on it.
        let Ok(name) = entry.name() else {
            continue;
        };
        let name = name.into_owned();
        if looks_like_a_program(entry_file_name(&name)) {
            programs.push((index, name));
        } else {
            content.push(name);
        }
    }
    let (index, name) = match programs.len() {
        0 if content.is_empty() => bail!(
            "the archive holds no executable: it has no file in it at all, and no `{ARCHIVE_EXE}`"
        ),
        0 => bail!(
            "the archive holds no executable: its files are {} and none of them is `{ARCHIVE_EXE}`",
            quoted_list(&content)
        ),
        1 => programs.remove(0),
        count => {
            let names: Vec<String> = programs.into_iter().map(|(_, name)| name).collect();
            bail!(
                "the archive holds {count} executables ({}), so which one to install is not a \
                 question this update can answer",
                quoted_list(&names)
            )
        }
    };
    if !entry_file_name(&name).eq_ignore_ascii_case(ARCHIVE_EXE) {
        bail!("the archive's only executable is `{name}`, not `{ARCHIVE_EXE}`");
    }
    let mut entry = archive
        .by_index(index)
        .context("open the executable in the archive")?;
    let mut executable = Vec::new();
    entry
        .read_to_end(&mut executable)
        .with_context(|| format!("read `{name}` out of the archive"))?;
    Ok(executable)
}

// ---------------------------------------------------------------------------
// Replacing the running executable
// ---------------------------------------------------------------------------

/// Put `bytes` where the running executable is: the current file moves aside to
/// `<exe>.old`, the new one takes its path, and a failure puts the old one back.
///
/// Windows will not let a process overwrite the image it is running from. A
/// write handle on that path fails with a sharing violation for as long as the
/// image is mapped, and an update that opened the file would therefore fail on
/// every machine that is actually running the program being updated. It does
/// allow that same file to be *renamed*: the image stays mapped, the bytes do
/// not move, only the name by which the directory finds them changes. So the new
/// version is installed through the directory instead of through the file:
///
/// 1. the bytes are written to `<exe>.new`, in the target's own directory,
///    because a rename cannot cross a volume and that directory is the one the
///    file has to end up in anyway;
/// 2. `<exe>` is renamed to `<exe>.old` — the step Windows allows on a running
///    image. The installation is briefly in two pieces, which is why step 3 must
///    not be able to fail silently;
/// 3. `<exe>.new` is renamed to `<exe>`, which publishes the new version under
///    the exact path every shortcut, service entry and `PATH` lookup already
///    points at. The old image goes on running from the file now called
///    `<exe>.old` until this process exits, which is what makes an in-place
///    update of a running program possible at all.
///
/// If step 3 fails — the directory is read-only for this account, a scanner has
/// the temporary file open, a permission allowed the first rename but not the
/// second — `<exe>.old` is renamed back to `<exe>` and the temporary file is
/// removed before the error is returned. That puts the installation back exactly
/// as it was found. A failed update that left no executable at the path would be
/// a broken installation, and the reader would have to work out how to recover
/// from a message about a rename; a failed update that leaves the old executable
/// in place is a message and a retry.
///
/// Any `<exe>.old` left by an earlier update is removed first, which is
/// ordinarily [`cleanup_old`]'s job at startup. It happens here as well because
/// a rename onto an existing name fails on Windows, so a leftover from an
/// earlier run that never reached its own cleanup would otherwise make every
/// later update fail.
///
/// Nothing is fsynced. The window a flush would close is a power cut between the
/// write and the rename; what a reader would find then is the previous
/// executable, either still at `<exe>` or already at `<exe>.old`, and both are
/// states this function already recovers from by being run again. Paying for a
/// flush of tens of megabytes on every update, to shorten one window that has a
/// recovery path, buys nothing a user would notice.
pub(crate) fn swap_binary(exe: &Path, bytes: &[u8]) -> Result<()> {
    let fresh = sibling(exe, "new");
    let old = sibling(exe, "old");
    std::fs::write(&fresh, bytes)
        .with_context(|| format!("write the new executable to {}", fresh.display()))?;
    // A rename does not overwrite on Windows, and whatever is at `.old` is the
    // version being replaced.
    let _ = std::fs::remove_file(&old);
    if let Err(error) = std::fs::rename(exe, &old) {
        // Nothing has moved: the target could not be set aside, so the
        // temporary copy is only litter.
        let _ = std::fs::remove_file(&fresh);
        return Err(error).with_context(|| format!("move {} aside", exe.display()));
    }
    if let Err(error) = std::fs::rename(&fresh, exe) {
        // The installation is in two pieces at this point. Put the old file
        // back under its own name before reporting, so the failure leaves a
        // runnable program behind.
        let _ = std::fs::rename(&old, exe);
        let _ = std::fs::remove_file(&fresh);
        return Err(error).with_context(|| format!("move the new executable to {}", exe.display()));
    }
    Ok(())
}

/// Remove the `<exe>.old` and `<exe>.new` a previous update left behind. `true`
/// when there was one.
///
/// An update can rename the old image aside but cannot delete it, because the
/// process that is running it is still running. The file therefore outlives the
/// update and is deleted at the start of the next run, which is the first moment
/// nothing has it mapped. Leaving it is not harmless either: it is a whole
/// previous copy of the program sitting next to it, and a reader who went looking
/// for a fallback would find one that is already older than the version being
/// replaced, with nothing about the name saying so.
///
/// `<exe>.new` is the other half of the same story: it is the copy written before
/// the rename, and a run that died between writing it and renaming it in leaves it
/// exactly there. Nothing else ever looks at that name — the next update writes
/// its own copy over it, and a rename onto an existing file fails on Windows — so
/// without this it would sit in the installation directory for ever, as a whole
/// second executable that no version of the program will ever run.
///
/// Neither name is the image this process is running: that is `<exe>` itself, and
/// the old one only becomes readable-in-place once the process that held it has
/// exited, which is why both are only touched here, at startup.
///
/// The answer is "there was one", not "it is gone". A removal can still fail —
/// something else may hold the file — and reporting that as "there was nothing"
/// would be a false statement about the state of the directory that is harder to
/// read in a log than a leftover that the following run tries again.
pub(crate) fn cleanup_old(exe: &Path) -> bool {
    let mut found = false;
    for suffix in ["old", "new"] {
        let leftover = sibling(exe, suffix);
        if !leftover.exists() {
            continue;
        }
        found = true;
        let _ = std::fs::remove_file(&leftover);
    }
    found
}

/// `<exe>` with `.old` or `.new` appended: `aivora.exe` becomes
/// `aivora.exe.old`.
///
/// The suffix is appended to the file name rather than replacing the extension,
/// because both files have to stay recognisable as what they are: `aivora.old` is
/// a different name in the same directory, and nothing about it says which
/// executable it used to be.
///
/// Shared with `uninstall`, which has to delete the very file this leaves aside:
/// one rule for the name, so the file an uninstall removes is the file an update
/// left.
pub(crate) fn sibling(exe: &Path, suffix: &str) -> PathBuf {
    let mut name = match exe.file_name() {
        Some(name) => name.to_os_string(),
        // A path with no file name is a volume root or an empty path, neither of
        // which `current_exe` returns. Appending to the whole path keeps the
        // function total rather than claiming this branch produces something
        // useful.
        None => exe.as_os_str().to_os_string(),
    };
    name.push(".");
    name.push(suffix);
    exe.with_file_name(name)
}

// ---------------------------------------------------------------------------
// The 24-hour record
// ---------------------------------------------------------------------------

/// The 24-hour record of the last check, and of the one-time lines a start may
/// already have shown.
///
/// The file is one line of plain text, `<unix seconds> <tag>`, and not JSON or
/// TOML. It is read at every start of the program, before anything else has been
/// loaded, and written once per check; a document format would mean a parser,
/// a dependency and an error type, for four fields that have no nesting and no
/// strings that need quoting. Whitespace-separated tokens is a format a person
/// can read and fix in an editor, which is also the reason a file that does not
/// parse is treated as no file at all rather than as an error.
///
/// Everything past the tag is a `key=value` field, and that is what keeps a file
/// written by a build that knew only the first two tokens readable here: a line
/// that ends after the tag is a record that has said nothing yet, which is the
/// truth about it. A field this build does not know is skipped for the same
/// reason: it belongs to a build that will read this file better than this one
/// does, and re-asking because of it would spend a request on nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckCache {
    pub checked_at: u64,
    pub latest: Version,
    /// The release a start has already named, when this installation does not
    /// update itself: one hint per release, not one per start.
    pub notified_version: Option<Version>,
    /// Whether the single line that says auto-update is on has been shown. Never
    /// shown twice, because a notice a reader cannot stop being shown is one they
    /// stop reading.
    pub announced: bool,
}

impl CheckCache {
    /// The record of a start that has never checked: nothing known, nothing said.
    ///
    /// What a missing file behaves like, so that the code that reads the record
    /// answers the same way whether the file is absent or empty-handed. `0` as the
    /// timestamp is what makes such a record stale by definition, which is the one
    /// thing it has to say: ask.
    pub(crate) fn unchecked() -> CheckCache {
        CheckCache {
            checked_at: 0,
            latest: Version {
                major: 0,
                minor: 0,
                patch: 0,
            },
            notified_version: None,
            announced: false,
        }
    }

    /// The record at `path`, or `None` for anything that is not one.
    ///
    /// Every failure answers the same way: a missing file, a file written by an
    /// older build in another shape, a line edited by hand, a write cut short by
    /// a power loss. The only consequence of "no record" is one request the
    /// program was going to make anyway, so an error type here would exist only
    /// to be converted back into silence at every call site. A tag that does not
    /// parse counts as no record too: a record whose version cannot be compared
    /// answers no question.
    ///
    /// The fields after the tag are read one token at a time, and a token that is
    /// not `key=value` refuses the whole record: that is the shape of a file
    /// something else has written into — a second line, a note beside the tag — and
    /// a record nobody meant to be there should cost one request rather than be
    /// half believed. A `notified` tag that does not parse is the one soft failure:
    /// it means "not told yet", which can cost a repeated hint and cannot cost a
    /// wrong one.
    pub(crate) fn read(path: &Path) -> Option<CheckCache> {
        let text = std::fs::read_to_string(path).ok()?;
        // `split_whitespace` takes the newline the writer leaves with the file,
        // wherever it falls.
        let mut tokens = text.split_whitespace();
        let checked_at = tokens.next()?.parse().ok()?;
        let latest = Version::parse(tokens.next()?)?;
        let mut notified_version = None;
        let mut announced = false;
        for token in tokens {
            let (key, value) = token.split_once('=')?;
            match key {
                "notified" => notified_version = Version::parse(value),
                // Anything but an explicit `0`: a build that wrote this field had a
                // line to show, and there is no second spelling of "not yet".
                "announced" => announced = value != "0",
                _ => {}
            }
        }
        Some(CheckCache {
            checked_at,
            latest,
            notified_version,
            announced,
        })
    }

    /// Whether a check `ttl` seconds old is still worth trusting.
    ///
    /// The bound is exclusive, so a record exactly `ttl` old is stale: at that
    /// point the answer is as old as the rule allows, and the next start asks
    /// again rather than showing a version that may already have been replaced.
    ///
    /// A clock that moved backwards — `now` before `checked_at`, which happens
    /// after a timezone-and-clock correction or a dual-boot machine — saturates
    /// to zero instead of wrapping. Wrapping would make the record look
    /// centuries old and cost a request at every start until the system clock
    /// caught up with the file; treating it as just-checked costs at most one
    /// day of staleness and heals itself.
    pub(crate) fn is_fresh(&self, now: u64, ttl: u64) -> bool {
        now.saturating_sub(self.checked_at) < ttl
    }

    /// Write the record: `<unix seconds> <tag>`, then a field for each notice that
    /// has been shown, then a newline.
    ///
    /// A field is written only when it says something, so a record with nothing to
    /// report is still the two tokens the previous build wrote — the shortest form
    /// of the file is the form an older build already reads.
    ///
    /// The parent directory is created if it is missing, because the first run
    /// of a fresh installation has none, and a write that failed for that reason
    /// would cost the next start the request this file exists to save. The write
    /// is neither atomic nor fsynced: a half-written file reads back as no
    /// record, which is exactly the state before the write, and the next check
    /// rewrites it.
    pub(crate) fn write(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            if !dir.as_os_str().is_empty() {
                std::fs::create_dir_all(dir)
                    .with_context(|| format!("create {}", dir.display()))?;
            }
        }
        let mut line = format!("{} {}", self.checked_at, self.latest.tag());
        if let Some(notified) = self.notified_version {
            line.push_str(&format!(" notified={}", notified.tag()));
        }
        if self.announced {
            line.push_str(" announced=1");
        }
        line.push('\n');
        std::fs::write(path, line).with_context(|| format!("write {}", path.display()))
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use zip::write::SimpleFileOptions;
    use zip::{CompressionMethod, ZipWriter};

    /// A version is written down the way a tag spells it, and a pre-release or
    /// build suffix is dropped rather than refused.
    ///
    /// The three spellings a release actually uses have to agree with each
    /// other, because the tag from the endpoint and this build's own version are
    /// parsed by the same function and compared as numbers. The suffixes are
    /// listed because they are the ones the release process produces: a
    /// pre-release, a build metadata tail, and both at once.
    #[test]
    fn parse_reads_the_number_out_of_a_tag() {
        let expected = Version {
            major: 0,
            minor: 3,
            patch: 1,
        };
        assert_eq!(Version::parse("v0.3.1"), Some(expected), "a published tag");
        assert_eq!(Version::parse("0.3.1"), Some(expected), "without the v");
        assert_eq!(
            Version::parse("v1.0.0"),
            Some(Version {
                major: 1,
                minor: 0,
                patch: 0
            }),
            "the first release"
        );
        assert_eq!(
            Version::parse("v0.3.1-beta.2"),
            Some(expected),
            "a pre-release is the same number"
        );
        assert_eq!(
            Version::parse("0.3.1+build.7"),
            Some(expected),
            "build metadata names the build, not the version"
        );
        assert_eq!(
            Version::parse(" v0.3.1-beta.2+build.7 "),
            Some(expected),
            "both suffixes, and the whitespace a line of a file carries"
        );
    }

    /// Four ways a string is not a version, and each gets no answer rather than
    /// a guess.
    ///
    /// A shorter or longer number cannot be compared with three numbers, and a
    /// tag whose parts are words is not a version at all. Refusing is what makes
    /// the caller able to say "this build was packaged wrong" instead of
    /// updating on a number it made up.
    #[test]
    fn parse_refuses_what_is_not_three_numbers() {
        assert_eq!(Version::parse("v0.3"), None, "two numbers");
        assert_eq!(Version::parse("v0.3.1.4"), None, "four numbers");
        assert_eq!(Version::parse("v"), None, "the prefix and nothing else");
        assert_eq!(
            Version::parse("release-one-two-three"),
            None,
            "words where the numbers should be"
        );
        assert_eq!(Version::parse(""), None, "nothing at all");
    }

    /// Comparison is the numbers, in that order, and equal versions are equal.
    ///
    /// These are the pairs that text comparison gets wrong: `0.10.0` against
    /// `0.9.0` is the one a release table reaches first, and `v0.3.1+a` against
    /// `v0.3.1` is what build metadata must not disturb. The tag a version
    /// prints is the form the archive names and the endpoint use.
    #[test]
    fn ordering_is_numeric_across_all_three_parts() {
        let older = Version::parse("v0.9.0").expect("a version");
        let newer = Version::parse("v0.10.0").expect("a version");
        assert!(newer > older, "0.10.0 is after 0.9.0");
        assert!(
            Version::parse("v0.3.2").expect("a version")
                > Version::parse("v0.3.1").expect("a version"),
            "a later patch is later"
        );
        assert!(
            Version::parse("v0.4.0").expect("a version")
                > Version::parse("v0.3.9").expect("a version"),
            "a later minor is later whatever the patch says"
        );
        assert!(
            Version::parse("v1.0.0").expect("a version")
                > Version::parse("v0.99.99").expect("a version"),
            "a later major is later whatever the rest says"
        );
        let same = Version::parse("v0.3.1").expect("a version");
        let also_same = Version::parse("v0.3.1").expect("a version");
        assert!(!(same > also_same), "a version is not newer than itself");
        assert_eq!(
            Version::parse("v0.3.1+a").expect("a version"),
            same,
            "build metadata is not part of the comparison"
        );
        assert_eq!(same.tag(), "v0.3.1", "the tag a version prints");
        assert_eq!(
            Version::parse("0.3.1").expect("a version").tag(),
            "v0.3.1",
            "a tag without the v prints with it"
        );
    }

    /// A realistic release body, read into the four fields an update needs.
    ///
    /// The body below is shaped like the endpoint's answer: unrelated members
    /// before the tag, the tag after them, two assets in the order a release
    /// carries them. Nothing about the order or the extra members may matter.
    #[test]
    fn release_from_json_reads_the_tag_and_the_assets() {
        let body = r#"{
            "url": "https://example.invalid/releases/1",
            "id": 1,
            "draft": false,
            "tag_name": "v0.3.1",
            "html_url": "https://example.invalid/releases/tag/v0.3.1",
            "assets": [
                {
                    "name": "aivora-v0.3.1-x86_64-pc-windows-msvc.zip",
                    "browser_download_url": "https://example.invalid/dl/archive.zip",
                    "size": 4194304
                },
                {
                    "name": "SHA256SUMS.txt",
                    "url": "https://example.invalid/api/assets/2",
                    "browser_download_url": "https://example.invalid/dl/SHA256SUMS.txt"
                }
            ]
        }"#;
        let release = release_from_json(body).expect("a release");
        assert_eq!(release.tag, "v0.3.1");
        assert_eq!(
            release.version,
            Version::parse("v0.3.1").expect("a version")
        );
        assert_eq!(
            release.html_url,
            "https://example.invalid/releases/tag/v0.3.1"
        );
        assert_eq!(release.assets.len(), 2, "both assets are kept");
        assert_eq!(
            release.assets[0].name,
            "aivora-v0.3.1-x86_64-pc-windows-msvc.zip"
        );
        assert_eq!(
            release.assets[0].url, "https://example.invalid/dl/archive.zip",
            "the download URL is preferred over the API one"
        );
        assert_eq!(
            release.assets[1].url,
            "https://example.invalid/dl/SHA256SUMS.txt"
        );
    }

    /// A body that is not a JSON object, and one with no tag, are refusals.
    ///
    /// The tag is the only field the comparison rests on, so its absence is not
    /// something to default: a release read without a version would compare as
    /// nothing and install nothing. A body of the wrong shape is refused for the
    /// same reason, before any field is looked for.
    #[test]
    fn release_from_json_refuses_what_it_cannot_read() {
        assert!(
            release_from_json(r#"["v0.3.1"]"#).is_err(),
            "an array is not a release"
        );
        assert!(
            release_from_json("not json at all").is_err(),
            "text is not a release"
        );
        let no_tag = r#"{"html_url": "https://example.invalid/releases/tag/v0.3.1"}"#;
        let error = release_from_json(no_tag).expect_err("a body with no tag is not a release");
        assert!(
            error.to_string().contains("no tag"),
            "the error says which field is missing: {error}"
        );
        let not_a_version = r#"{"tag_name": "nightly"}"#;
        assert!(
            release_from_json(not_a_version).is_err(),
            "a tag that is not a version cannot be compared"
        );
    }

    /// An asset is found by the tail of its name, one character short is not a
    /// match, and two candidates are no answer at all.
    ///
    /// The caller passes the whole file name, which matches exactly. A suffix is
    /// accepted because the release is the side that decides the prefix. The
    /// near miss is what a fuzzy comparison would wrongly accept, and the
    /// ambiguous list is what would have this build install another platform's
    /// executable.
    #[test]
    fn asset_named_matches_the_end_of_the_name_only() {
        let release = Release {
            tag: "v0.3.1".to_string(),
            version: Version::parse("v0.3.1").expect("a version"),
            html_url: String::new(),
            assets: vec![
                Asset {
                    name: "aivora-v0.3.1-x86_64-pc-windows-msvc.zip".to_string(),
                    url: "https://example.invalid/msvc.zip".to_string(),
                },
                Asset {
                    name: "SHA256SUMS.txt".to_string(),
                    url: "https://example.invalid/sums".to_string(),
                },
            ],
        };
        let whole = asset_named(&release, "aivora-v0.3.1-x86_64-pc-windows-msvc.zip")
            .expect("the archive, by its whole name");
        assert_eq!(whole.url, "https://example.invalid/msvc.zip");
        let sums =
            asset_named(&release, "SHA256SUMS.txt").expect("the checksums, by their whole name");
        assert_eq!(sums.url, "https://example.invalid/sums");
        assert_eq!(
            asset_named(&release, "x86_64-pc-windows-msvc.zip").map(|asset| asset.name.as_str()),
            Some("aivora-v0.3.1-x86_64-pc-windows-msvc.zip"),
            "a tail of the name finds the one asset that ends with it"
        );
        assert!(
            asset_named(&release, "aivora-v0.3.1-x86_64-pc-windows-msvc.zi").is_none(),
            "one character short is not the name"
        );
        assert!(
            asset_named(&release, "aivora-v0.3.1-aarch64-pc-windows-msvc.zip").is_none(),
            "another platform's archive is not in this release"
        );
        assert!(
            asset_named(&release, "sha256sums.txt").is_none(),
            "the comparison is exact, not case-insensitive"
        );
    }

    /// Ambiguity is not a choice: two assets with the same tail are two builds.
    ///
    /// A release that lists both architectures under one suffix leaves nothing
    /// in the body saying which one this machine is, so the update refuses
    /// instead of installing whichever the packer listed first.
    #[test]
    fn asset_named_refuses_two_assets_with_the_same_tail() {
        let release = Release {
            tag: "v0.3.1".to_string(),
            version: Version::parse("v0.3.1").expect("a version"),
            html_url: String::new(),
            assets: vec![
                Asset {
                    name: "aivora-v0.3.1-x86_64-pc-windows-msvc.zip".to_string(),
                    url: "https://example.invalid/x86_64.zip".to_string(),
                },
                Asset {
                    name: "aivora-v0.3.1-aarch64-pc-windows-msvc.zip".to_string(),
                    url: "https://example.invalid/aarch64.zip".to_string(),
                },
            ],
        };
        assert!(
            asset_named(&release, "pc-windows-msvc.zip").is_none(),
            "two candidates, so no answer"
        );
        assert!(
            asset_named(&release, "aivora-v0.3.1-x86_64-pc-windows-msvc.zip").is_some(),
            "the whole name is still an exact match"
        );
    }

    /// The checksums file is read line by line: the ordinary form, the
    /// binary-mode form, capitals, and the lines that are not digests.
    ///
    /// The blank line and the trailing note are the lines a real file grows; a
    /// name with spaces in it is what Windows installers produce. None of them
    /// may throw away the pairs that do parse, and no line that is not a digest
    /// may enter the map as one.
    #[test]
    fn parse_sums_reads_pairs_and_skips_the_rest() {
        let digest_zip = aivora_gate::sha256_hex(b"the archive");
        let digest_sums = aivora_gate::sha256_hex(b"the checksums");
        let text = format!(
            "{digest_zip}  aivora-v0.3.1-x86_64-pc-windows-msvc.zip\n\
             {digest_sums} *SHA256SUMS.txt\n\
             \n\
             {}  Aivora Setup 0.3.1.exe\n\
             not a digest  ignored.txt\n\
             {digest_sums}  uppercase.toml\n",
            digest_zip.to_ascii_uppercase()
        );
        let sums = parse_sums(&text);
        assert_eq!(
            sums.get("aivora-v0.3.1-x86_64-pc-windows-msvc.zip"),
            Some(&digest_zip),
            "the two-space form"
        );
        assert_eq!(
            sums.get("SHA256SUMS.txt"),
            Some(&digest_sums),
            "the binary-mode asterisk is not part of the name"
        );
        assert_eq!(
            sums.get("Aivora Setup 0.3.1.exe"),
            Some(&digest_zip),
            "a name with spaces survives, and capitals are stored lowercase"
        );
        assert_eq!(
            sums.get("uppercase.toml"),
            Some(&digest_sums),
            "a digest spelled in capitals is stored lowercase"
        );
        assert_eq!(
            sums.len(),
            4,
            "the blank line and the non-digest line are skipped"
        );
        assert!(
            sums.values()
                .all(|digest| digest == &digest.to_ascii_lowercase()),
            "every stored digest is lowercase hex"
        );
    }

    /// A known input hashes to the digest the workspace's SHA-256 gives for it,
    /// and a wrong digest reports both.
    ///
    /// The expected value is computed here with the same helper rather than
    /// pasted, so the assertion is about the plumbing — that `verify_sha256`
    /// compares what it says it compares — and not about a constant nobody can
    /// check. The mismatch case asserts the message names the published digest
    /// and the computed one, because those two are what a reader needs to tell a
    /// corrupted download from a wrong file.
    #[test]
    fn verify_sha256_compares_and_names_both_digests() {
        let bytes = b"the bytes a release publishes";
        let expected = aivora_gate::sha256_hex(bytes);
        assert!(
            verify_sha256(bytes, &expected).is_ok(),
            "the digest of these bytes"
        );
        assert!(
            verify_sha256(bytes, &expected.to_ascii_uppercase()).is_ok(),
            "a digest spelled in capitals is the same digest"
        );
        assert!(
            verify_sha256(bytes, &format!("{expected}\n")).is_ok(),
            "the newline a line of a text file carries"
        );

        let wrong = aivora_gate::sha256_hex(b"other bytes");
        let error = verify_sha256(bytes, &wrong).expect_err("a different digest is a mismatch");
        let message = error.to_string();
        assert!(
            message.contains(&wrong) && message.contains(&expected),
            "the error names the published digest and the computed one: {message}"
        );
    }

    /// The executable is found beside the documentation the same release ships,
    /// and the bytes come back decompressed.
    ///
    /// The entry is deflated, which is what a release archive uses and what the
    /// enabled feature of the `zip` dependency has to be able to read. The
    /// documentation is the case a real archive has: `README.md` travelling with
    /// the binary is content, not a second program, and an update that refused
    /// the archive for holding it would refuse every archive the release builds.
    /// Then the two shapes that are not this build's, a download that is not a
    /// zip and an archive whose only program is named something else: both are
    /// refused rather than picked from.
    #[test]
    fn exe_from_zip_finds_the_executable_beside_its_documentation() {
        let executable = b"MZ\x90\x00 the packaged executable".to_vec();
        let archive = zip_of(&[
            ("README.md", b"notes".as_slice()),
            (ARCHIVE_EXE, executable.as_slice()),
        ]);
        assert_eq!(
            exe_from_zip(&archive).expect("the executable beside its documentation"),
            executable,
            "the bytes inside the archive, decompressed"
        );

        let not_a_zip = b"this is not a zip file, however much it would like to be";
        assert!(
            exe_from_zip(not_a_zip).is_err(),
            "a download that is not an archive is refused before anything is read"
        );

        let installer = zip_of(&[("aivora-setup.exe", b"the installer".as_slice())]);
        let error = exe_from_zip(&installer).expect_err("a setup executable is not the program");
        let message = error.to_string();
        assert!(
            message.contains("aivora-setup.exe") && message.contains(ARCHIVE_EXE),
            "the refusal names the program it found and the one it wanted: {message}"
        );
    }

    /// An archive that holds no program at all is refused, and the message says
    /// what it does hold.
    ///
    /// This is the shape that made an update install nothing: a release that
    /// packed its documentation and not the binary. Its digest matches, so no
    /// earlier step notices, and this is the only place that can say so.
    #[test]
    fn exe_from_zip_refuses_an_archive_of_documentation_only() {
        let archive = zip_of(&[
            ("README.md", b"notes".as_slice()),
            ("LICENSE", b"the licence".as_slice()),
        ]);
        let error = exe_from_zip(&archive).expect_err("no executable at all");
        let message = error.to_string();
        assert!(
            message.contains("README.md") && message.contains("LICENSE"),
            "the refusal names the files it found instead: {message}"
        );
        assert!(
            message.contains(ARCHIVE_EXE),
            "and the file it was looking for: {message}"
        );
    }

    /// Two programs is a question this code refuses to answer, and it says which
    /// two.
    ///
    /// The archive is not a wrong download — the digest already tied it to the
    /// release — it is one where the choice of what to install would be made by
    /// whichever entry the packer wrote first, at the moment a running binary is
    /// about to be replaced. There is no second chance to ask, so it is asked
    /// here, by refusing.
    #[test]
    fn exe_from_zip_refuses_two_executables() {
        let archive = zip_of(&[
            (ARCHIVE_EXE, b"the program".as_slice()),
            ("aivora-setup.exe", b"the installer".as_slice()),
        ]);
        let error = exe_from_zip(&archive).expect_err("two programs, no way to choose");
        let message = error.to_string();
        assert!(
            message.contains(ARCHIVE_EXE) && message.contains("aivora-setup.exe"),
            "the refusal names both: {message}"
        );
    }

    /// An executable below a directory is the same program: an entry is taken by
    /// its file name, and the directory part of the name is the packing script's
    /// business.
    ///
    /// A zip holds names, not a tree, and nothing in the update writes one out —
    /// the bytes go to the path the running image occupies. Which folder the
    /// packer chose therefore changes nothing about what can be installed, and
    /// reading only the top level would be a second copy of a decision that
    /// belongs to the script.
    #[test]
    fn exe_from_zip_finds_the_executable_in_a_subdirectory() {
        let executable = b"MZ\x90\x00 the packaged executable".to_vec();
        let nested = format!("bin/{ARCHIVE_EXE}");
        let archive = zip_of(&[
            (nested.as_str(), executable.as_slice()),
            ("docs/README.md", b"notes".as_slice()),
        ]);
        assert_eq!(
            exe_from_zip(&archive).expect("the executable one directory down"),
            executable,
            "the bytes are the program's, wherever the packer put it"
        );
    }

    /// A zip holding a directory entry and nothing else holds no file, and a
    /// directory is not an executable.
    ///
    /// Asserted on its own because it is the shape the name check alone cannot
    /// catch: a release built by a script that copied a directory instead of a
    /// file would arrive with the right digest and the wrong contents.
    #[test]
    fn exe_from_zip_refuses_a_directory_entry() {
        let mut buffer = Vec::new();
        {
            let mut writer = ZipWriter::new(Cursor::new(&mut buffer));
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            writer
                .add_directory("bin", options)
                .expect("add a directory entry");
            writer.finish().expect("finish the archive");
        }
        assert!(
            exe_from_zip(&buffer).is_err(),
            "a directory entry is not the executable"
        );
    }

    /// Swapping leaves the new bytes at the path and the old bytes beside it,
    /// and the next start deletes the leftover.
    ///
    /// This is the whole Windows sequence played out on three files in a
    /// temporary directory: the target is renamed aside, the temporary copy is
    /// renamed in, and no fourth file is left behind. `cleanup_old` then reports
    /// that there was something to remove, once, and that there was nothing the
    /// second time.
    #[test]
    fn swap_binary_replaces_the_file_and_keeps_the_old_one_beside_it() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let exe = dir.path().join("aivora.exe");
        std::fs::write(&exe, b"the old executable").expect("write the old executable");

        swap_binary(&exe, b"the new executable").expect("swap the executable");

        assert_eq!(
            std::fs::read(&exe).expect("read the executable"),
            b"the new executable",
            "the path holds the new bytes"
        );
        assert_eq!(
            std::fs::read(dir.path().join("aivora.exe.old")).expect("read the old one"),
            b"the old executable",
            "the previous executable is beside it under .old"
        );
        assert!(
            !dir.path().join("aivora.exe.new").exists(),
            "the temporary file is gone"
        );

        assert!(
            cleanup_old(&exe),
            "the leftover is reported as having been there"
        );
        assert!(
            !dir.path().join("aivora.exe.old").exists(),
            "and it is gone"
        );
        assert!(!cleanup_old(&exe), "the second call has nothing to remove");
        assert_eq!(
            std::fs::read(&exe).expect("read the executable"),
            b"the new executable",
            "cleaning up the old one leaves the new one in place"
        );
    }

    /// A copy an earlier update wrote but never renamed in is what a run that
    /// died between the two renames leaves behind: the next start removes it,
    /// alone or beside the image it was replacing.
    #[test]
    fn a_leftover_new_executable_is_removed_at_the_next_start() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let exe = dir.path().join("aivora.exe");
        std::fs::write(&exe, b"the executable").expect("write the executable");
        let fresh = dir.path().join("aivora.exe.new");
        std::fs::write(&fresh, b"the update that never landed").expect("write the leftover");

        assert!(cleanup_old(&exe), "the leftover is reported as found");
        assert!(!fresh.exists(), "and it is gone");
        assert_eq!(
            std::fs::read(&exe).expect("read the executable"),
            b"the executable",
            "the image at the path is not what a cleanup removes"
        );

        // Both at once: an update that renamed the old image aside and then died
        // before the temporary copy took its place.
        std::fs::write(dir.path().join("aivora.exe.old"), b"the one before")
            .expect("write the old image");
        std::fs::write(&fresh, b"the update that never landed").expect("write the leftover");
        assert!(cleanup_old(&exe));
        assert!(
            !dir.path().join("aivora.exe.old").exists(),
            "the old image still goes"
        );
        assert!(!fresh.exists(), "and so does the new one");
        assert!(
            !cleanup_old(&exe),
            "the third call has nothing left to remove"
        );
    }

    /// A failed swap puts the target back, and a leftover `.old` does not stop
    /// the next update.
    ///
    /// The second half is the case that matters in practice: a run that was
    /// killed between the two renames leaves `<exe>.old` behind, and a rename
    /// onto an existing name fails on Windows, so the swap has to clear it.
    #[test]
    fn swap_binary_survives_a_leftover_from_an_earlier_run() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let exe = dir.path().join("aivora.exe");
        std::fs::write(&exe, b"the current executable").expect("write the current executable");
        std::fs::write(
            dir.path().join("aivora.exe.old"),
            b"a much older executable",
        )
        .expect("write a leftover");

        swap_binary(&exe, b"the newest executable").expect("swap over a leftover");

        assert_eq!(
            std::fs::read(&exe).expect("read the executable"),
            b"the newest executable",
            "the new bytes are in place"
        );
        assert_eq!(
            std::fs::read(dir.path().join("aivora.exe.old")).expect("read the old one"),
            b"the current executable",
            "the leftover was replaced by the version just moved aside"
        );
    }

    /// The record round-trips through a file, is fresh for a day and not a
    /// second longer, and a file of nonsense is no record.
    ///
    /// The TTL is passed in rather than assumed, so the boundary is asserted
    /// where it is defined: at exactly 24 hours the record is already as old as
    /// the rule allows. A file that does not parse may not be an error, because
    /// the only cost of having no record is one request.
    #[test]
    fn check_cache_round_trips_and_expires_after_a_day() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("nested").join("update-check");
        let ttl = 24 * 60 * 60;
        let entry = CheckCache {
            checked_at: 1_700_000_000,
            latest: Version::parse("v0.4.0").expect("a version"),
            notified_version: None,
            announced: false,
        };

        entry.write(&path).expect("write the record");
        assert_eq!(
            CheckCache::read(&path),
            Some(entry.clone()),
            "what was written is read back, through a directory that did not exist"
        );
        let text = std::fs::read_to_string(&path).expect("read the file");
        assert_eq!(text, "1700000000 v0.4.0\n", "one line of plain text");

        assert!(
            entry.is_fresh(entry.checked_at, ttl),
            "checked now is fresh"
        );
        assert!(
            entry.is_fresh(entry.checked_at + ttl / 2, ttl),
            "twelve hours later is still fresh"
        );
        assert!(
            !entry.is_fresh(entry.checked_at + ttl, ttl),
            "exactly a day later is already stale"
        );
        assert!(
            !entry.is_fresh(entry.checked_at + ttl + 1, ttl),
            "a second past that is stale"
        );
        assert!(
            !entry.is_fresh(entry.checked_at + 30 * ttl, ttl),
            "a month later is stale"
        );
        assert!(
            entry.is_fresh(entry.checked_at - 60, ttl),
            "a clock that moved backwards is treated as just checked, not as ancient"
        );
    }

    /// The two notice fields round-trip, and the line they leave is the documented
    /// shape: the tag and the notices, in that order, so a reader can see what was
    /// said and delete one field to hear it again.
    #[test]
    fn check_cache_keeps_what_has_been_said() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("update-check");
        let entry = CheckCache {
            checked_at: 1_700_000_000,
            latest: Version::parse("v0.5.0").expect("a version"),
            notified_version: Some(Version::parse("v0.5.0").expect("a version")),
            announced: true,
        };

        entry.write(&path).expect("write the record");
        assert_eq!(
            CheckCache::read(&path),
            Some(entry.clone()),
            "what was written is read back"
        );
        assert_eq!(
            std::fs::read_to_string(&path).expect("read the file"),
            "1700000000 v0.5.0 notified=v0.5.0 announced=1\n",
            "one line of plain text, with a field per notice that was shown"
        );

        // Each field on its own, because each is written only when it says
        // something: the shortest line is the one the previous build wrote.
        let only_hint = CheckCache {
            notified_version: Some(Version::parse("v0.5.0").expect("a version")),
            announced: false,
            ..entry.clone()
        };
        only_hint.write(&path).expect("write the record");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read the file"),
            "1700000000 v0.5.0 notified=v0.5.0\n"
        );
    }

    /// A file written before the notice fields existed still reads, and reads as
    /// "nothing said yet".
    ///
    /// This is the file an upgrading installation already has on disk, and the
    /// answer is what keeps the upgrade from breaking a start: the two tokens are
    /// the whole record, and the fields it never stored are the defaults rather
    /// than an error. A build that read this as no record would ask the endpoint
    /// again at the first start after an upgrade, which is the request the file
    /// exists to save.
    #[test]
    fn a_record_from_before_the_notice_fields_still_reads() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("update-check");
        std::fs::write(&path, "1700000000 v0.3.2\n").expect("a record from the previous build");

        let entry = CheckCache::read(&path).expect("the old file is still a record");
        assert_eq!(entry.checked_at, 1_700_000_000);
        assert_eq!(entry.latest, Version::parse("v0.3.2").expect("a version"));
        assert_eq!(entry.notified_version, None, "nothing was hinted");
        assert!(!entry.announced, "nothing was announced");
        assert!(
            entry.is_fresh(1_700_000_001, 24 * 60 * 60),
            "and it is fresh"
        );

        // A field a later build adds is skipped rather than refused, and the two
        // fields this build reads are still read from the same line.
        std::fs::write(&path, "1700000000 v0.3.2 milestone=24\n")
            .expect("a record with a new field");
        let entry =
            CheckCache::read(&path).expect("a field this build does not know is not a refusal");
        assert_eq!(entry.latest, Version::parse("v0.3.2").expect("a version"));
        assert!(!entry.announced);
    }

    /// A file that is not a record is no record, and never an error.
    ///
    /// Every one of these is a file the program could find on a real machine: a
    /// half-written line, an empty file, a document from another version of the
    /// format, a line whose version is missing, a tag with a note typed beside it.
    #[test]
    fn check_cache_reads_nonsense_as_no_cache() {
        let dir = tempfile::tempdir().expect("a temporary directory");
        let path = dir.path().join("update-check");
        for nonsense in [
            "",
            "not a record at all",
            "1700000000",
            "1700000000 ",
            "yesterday v0.4.0",
            "1700000000 nightly",
            "1700000000 v0.4.0 and then some",
            "{\"checked_at\": 1700000000, \"latest\": \"v0.4.0\"}",
        ] {
            std::fs::write(&path, nonsense).expect("write the nonsense");
            assert_eq!(
                CheckCache::read(&path),
                None,
                "`{nonsense}` is not a record"
            );
        }
        assert_eq!(
            CheckCache::read(&dir.path().join("nothing-here")),
            None,
            "a missing file is no record"
        );
    }

    /// A zip holding `entries`, written the way a release builder writes one:
    /// one deflated file per name, in the order given.
    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buffer = Vec::new();
        {
            let mut writer = ZipWriter::new(Cursor::new(&mut buffer));
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
            for (name, body) in entries {
                writer.start_file(*name, options).expect("start an entry");
                writer.write_all(body).expect("write an entry");
            }
            writer.finish().expect("finish the archive");
        }
        buffer
    }
}
