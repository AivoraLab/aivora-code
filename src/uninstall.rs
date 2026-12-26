//! Taking the installation back out: the user `Path` entry, the executable, and
//! — when it is asked for — the state directory.
//!
//! The steps are the installer's, run backwards, and the order is the design:
//! the `Path` value is read and rewritten before anything is deleted, because it
//! is compared as text and so goes even on a machine where the directory has
//! already left; the state directory is the only thing `--purge` is allowed to
//! touch, so it is decided by a flag and by nothing else; and the executable is
//! last, because Windows will not let a process delete the image it is running
//! from.
//!
//! That last sentence is why so little of this module is exercised by running
//! it. The interesting steps delete the running program, so every step is a
//! function over arguments — a `Path` value, a directory, a path beside the
//! binary — and the sentence that would run is returned as argv before anything
//! is spawned. A temporary directory stands in for an installation in the tests,
//! and `AIVORA_HOME` stands in for a state directory.
//!
//! Two habits are inherited from the installer this undoes, and both are about
//! somebody else's data. The `Path` value is edited as text, so every entry
//! nobody asked about survives byte for byte, and it is written back as the kind
//! of value Windows itself stores, so a segment another program left unexpanded
//! — `%USERPROFILE%`, say — stays unexpanded. And the value crosses the process
//! boundary as hex rather than as text: the pipe it travels on is encoded in the
//! console's own code page, so a path holding a letter the code page lacks would
//! arrive as question marks, and a `Path` written back that way is every entry
//! on it broken at once.

use super::*;

use aivora_tools::ShellKind;
use std::process::Stdio;

/// The setup executable's own uninstaller, left in the install directory by that
/// route and nowhere else. Its presence is the whole test of how this copy
/// arrived, and the reason a copy installed that way is not deleted by hand.
const UNINSTALLER: &str = "unins000.exe";

/// Where a per-user environment lives: the subkey of `HKEY_CURRENT_USER`, which is
/// the only hive this ever writes. The machine one needs an administrator, and a
/// per-user install that asked for one would be a different install.
const ENVIRONMENT_SUBKEY: &str = "Environment";
const PATH_VALUE: &str = "Path";

/// The process exit code the reading script uses for "this value is not set",
/// which is a different answer from "it is set to nothing".
const VALUE_MISSING: i32 = 3;

/// The shell that carries the two registry reads and writes, and the sentence that
/// waits for this process to exit.
///
/// PowerShell 7 when the machine has it, the 5.1 that ships with Windows otherwise:
/// the same choice, made by the same search, as the one the `shell` tool makes for a
/// command line ([`aivora_tools::shell_kind`]). A second search here would be a
/// second answer to one question, and the kind of machine that has both is exactly
/// the one where two answers would disagree.
pub(crate) fn shell_program() -> &'static str {
    program_for(aivora_tools::shell_kind())
}

/// [`shell_program`] with the kind passed in, so the preference can be read on a
/// machine that has neither.
///
/// Both versions run these scripts: they are .NET types and the registry, which the
/// two agree on, and nothing in them is a construct only the 7 reads. That is why
/// the choice can be made on availability alone.
pub(crate) fn program_for(kind: ShellKind) -> &'static str {
    match kind {
        ShellKind::PowerShell7 => "pwsh",
        // The one every Windows install has, and the fallback by construction.
        ShellKind::WindowsPowerShell51 => "powershell.exe",
        // Not Windows: none of this runs, and the name stays the one that was
        // always written here rather than inventing a third.
        ShellKind::PosixSh => "powershell.exe",
    }
}

/// The script that reads the user `Path`, as stored.
///
/// `DoNotExpandEnvironmentNames` is the whole reason this is not one `GetValue`
/// call: without it the value comes back with every `%USERPROFILE%` already
/// replaced by this account's directory, and writing that back would turn one
/// program's variable into one account's literal path. What is written has to be
/// what was read.
const READ_PATH_SCRIPT: &str = "\
$ErrorActionPreference = 'Stop'; \
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('@SUBKEY@'); \
if ($null -eq $key) { exit 3 }; \
$value = $key.GetValue('@NAME@', $null, \
[Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames); \
$key.Close(); \
if ($null -eq $value) { exit 3 }; \
$bytes = [Text.Encoding]::UTF8.GetBytes([string]$value); \
[Console]::Out.Write((($bytes | ForEach-Object { $_.ToString('x2') }) -join ''))";

/// The script that writes it back, as the kind of value Windows stores.
///
/// `ExpandString` is the type the installer writes and the type the system reads
/// for `Path`; a plain string here would turn every `%VAR%` segment on somebody's
/// `Path` into a literal path that does not exist.
const WRITE_PATH_SCRIPT: &str = "\
$ErrorActionPreference = 'Stop'; \
$hex = [Console]::In.ReadToEnd().Trim(); \
$value = ''; \
if ($hex.Length -gt 0) { \
$bytes = [byte[]](0..(($hex.Length / 2) - 1) | ForEach-Object { \
[Convert]::ToByte($hex.Substring($_ * 2, 2), 16) }); \
$value = [Text.Encoding]::UTF8.GetString($bytes) }; \
$key = [Microsoft.Win32.Registry]::CurrentUser.OpenSubKey('@SUBKEY@', $true); \
if ($null -eq $key) { exit 3 }; \
$key.SetValue('@NAME@', $value, [Microsoft.Win32.RegistryValueKind]::ExpandString); \
$key.Close()";

// ---------------------------------------------------------------------------
// The Path value, as text
// ---------------------------------------------------------------------------

/// `path_value` with every entry naming `dir` taken out, and nothing else
/// changed.
///
/// The walk is the installer's, entry by entry, for the same reasons it states
/// there: the order is kept, an empty entry is kept — Windows gives it the same
/// meaning either way, and rewriting it is one more change to somebody else's
/// `Path` — and a value with nothing to remove is returned untouched rather than
/// reassembled, so a machine this installation never touched sees no write at
/// all.
///
/// Entries are compared the way Windows compares directory names: without case
/// and without a trailing separator. Whitespace is not trimmed, because Windows
/// does not trim it: ` C:\bin` is a different entry from `C:\bin`, and an entry
/// this command did not install is not one it may guess at.
pub(crate) fn without_dir(path_value: &str, dir: &Path) -> String {
    let target = dir.to_string_lossy();
    let mut kept: Vec<&str> = Vec::new();
    let mut removed = false;
    for entry in path_value.split(';') {
        if same_directory(entry, &target) {
            removed = true;
        } else {
            kept.push(entry);
        }
    }
    if !removed {
        return path_value.to_string();
    }
    kept.join(";")
}

/// Whether two `Path` entries name the same directory.
///
/// Case is folded through the Unicode lowercase mapping rather than ASCII alone,
/// because a directory name is allowed not to be ASCII: a profile directory with
/// Vietnamese letters in it is a name Windows compares without case too.
fn same_directory(left: &str, right: &str) -> bool {
    trim_separators(left).to_lowercase() == trim_separators(right).to_lowercase()
}

/// `value` without its trailing separators.
///
/// The three characters a volume root needs are left alone: `D:\` and `D:` are
/// not the same directory, and stripping the separator off a root would turn an
/// entry into one that resolves somewhere else.
fn trim_separators(value: &str) -> &str {
    let mut value = value;
    while value.len() > 3 && value.ends_with('\\') {
        value = &value[..value.len() - 1];
    }
    value
}

// ---------------------------------------------------------------------------
// The Path value, in the registry
// ---------------------------------------------------------------------------

/// The user `Path` as the registry stores it: `None` when no such value exists.
///
/// Read through the shell rather than through `reg.exe` because the answer has to
/// be the value itself and nothing else: `reg query` answers in a table of
/// columns whose separator a path could contain, and its output is written in the
/// console code page. What comes back here is hex, which is the same bytes in
/// every code page Windows offers.
fn read_user_path() -> Result<Option<String>> {
    let output = shell(&ps_script(READ_PATH_SCRIPT), "")?;
    if output.status.code() == Some(VALUE_MISSING) {
        return Ok(None);
    }
    if !output.status.success() {
        return Err(failed("read", &output));
    }
    let written = String::from_utf8_lossy(&output.stdout);
    match hex_decode(&written) {
        Some(value) => Ok(Some(value)),
        None => Err(anyhow::anyhow!(
            "the user Path could not be read: the shell answered with something that is not a \
             value"
        )),
    }
}

/// Write the user `Path` back, as an expandable string.
fn write_user_path(value: &str) -> Result<()> {
    let output = shell(&ps_script(WRITE_PATH_SCRIPT), &hex_encode(value))?;
    if !output.status.success() {
        return Err(failed("write", &output));
    }
    Ok(())
}

/// The sentence a helper's own failure becomes: what the shell said, on one line.
fn failed(what: &str, output: &std::process::Output) -> anyhow::Error {
    let complaint = String::from_utf8_lossy(&output.stderr);
    let complaint = complaint.trim();
    anyhow::anyhow!(
        "could not {what} the user Path: {}",
        if complaint.is_empty() {
            format!("the shell exited with {}", output.status)
        } else {
            complaint.to_string()
        }
    )
}

/// One `-Command` script, with the subkey and the value name filled in.
///
/// The two names are substituted rather than written into both scripts, so the
/// place this command edits is stated once.
fn ps_script(body: &str) -> String {
    body.replace("@SUBKEY@", ENVIRONMENT_SUBKEY)
        .replace("@NAME@", PATH_VALUE)
}

/// Run one script and hand back what it wrote, with `fed` on its stdin.
///
/// The helper talks to this process through pipes and nothing else, so no handle
/// of the reader's is inherited by a child whose parent may be on its way out; and
/// stdin is closed after the write, because the writing script reads to end of file
/// and would otherwise wait for ever for a line that is not coming.
fn shell(script: &str, fed: &str) -> Result<std::process::Output> {
    let mut child = std::process::Command::new(shell_program())
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("start {}", shell_program()))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(fed.as_bytes())
            .context("hand the shell the value")?;
    }
    child.wait_with_output().context("wait for the shell")
}

/// `value` as hex, two digits a byte.
pub(crate) fn hex_encode(value: &str) -> String {
    value.bytes().map(|byte| format!("{byte:02x}")).collect()
}

/// The value [`hex_encode`] spelt, or `None` for anything that is not that.
pub(crate) fn hex_decode(hex: &str) -> Option<String> {
    let hex = hex.trim();
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    for pair in hex.as_bytes().chunks(2) {
        bytes.push(u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

/// Take `dir` off the user `Path` and say what happened.
///
/// Nothing is written when the answer is the value that is already there: an
/// install that is already gone, or a directory that was never on the `Path`,
/// leaves the registry exactly as it was found.
fn drop_from_user_path(dir: &Path, lang: Lang) -> Result<()> {
    let current = match read_user_path() {
        Ok(Some(current)) => current,
        Ok(None) => {
            println!("{}", lang::uninstall::path_unset(lang));
            return Ok(());
        }
        // A `Path` that cannot be read is not a reason to stop: the executable
        // still has to go, and the entry it would have removed can be removed by
        // hand. Say so and carry on.
        Err(error) => {
            println!(
                "{}",
                lang::uninstall::path_unreadable(lang).replace("{}", &format!("{error:#}"))
            );
            return Ok(());
        }
    };
    let updated = without_dir(&current, dir);
    if updated == current {
        println!(
            "{}",
            lang::uninstall::path_absent(lang).replace("{}", &dir.display().to_string())
        );
        return Ok(());
    }
    match write_user_path(&updated) {
        Ok(()) => {
            println!(
                "{}",
                lang::uninstall::path_removed(lang).replace("{}", &dir.display().to_string())
            );
            Ok(())
        }
        Err(error) => {
            println!(
                "{}",
                lang::uninstall::path_failed(lang)
                    .replacen("{}", &dir.display().to_string(), 1)
                    .replacen("{}", &format!("{error:#}"), 1)
            );
            Ok(())
        }
    }
}

// ---------------------------------------------------------------------------
// What is removed
// ---------------------------------------------------------------------------

/// The state directory `--purge` names: `AIVORA_HOME` when it is set, otherwise
/// `~/.aivora`.
///
/// One path, read from the layer that already answers this question, so the
/// directory this command deletes is the directory the app writes.
pub(crate) fn purge_target() -> PathBuf {
    aivora_config::aivora_home()
}

/// Delete `dir` when `purge` asked for it. `true` when it was there and is gone.
///
/// The flag is checked here rather than at the call site so the one rule this
/// command must never break — data survives an uninstall unless `--purge` said
/// otherwise — is a line a test can read. A directory that is not there is not a
/// failure: a second `--purge`, or a machine that never wrote a config, has
/// nothing to delete.
pub(crate) fn purge_data_dir(purge: bool, dir: &Path) -> std::io::Result<bool> {
    if !purge || !dir.exists() {
        return Ok(false);
    }
    std::fs::remove_dir_all(dir)?;
    Ok(true)
}

/// `unins000.exe` beside the binary, when the setup executable put this copy
/// here.
///
/// A file's presence is the test, not a registry key or a marker: the uninstaller
/// is written next to `aivora.exe` by the setup and by nothing else, so finding it
/// is the same question as "did the setup install this".
pub(crate) fn installer_beside(exe: &Path) -> Option<PathBuf> {
    let candidate = exe.parent()?.join(UNINSTALLER);
    candidate.is_file().then_some(candidate)
}

// ---------------------------------------------------------------------------
// The deletion that has to outlive this process
// ---------------------------------------------------------------------------

/// The program and arguments that delete what this process cannot.
///
/// Windows refuses to delete an image a running process was started from, and
/// refuses to let that process stay alive after it exits, so the deleting is done
/// by a program started now: it polls for this process id until it disappears and
/// then removes both files. `aivora.exe.old` is there because the updater renames
/// the previous image aside instead of deleting it; leaving it behind would leave
/// a directory that still looks installed.
///
/// Returned as argv rather than run, so the sentence can be read and checked
/// without a machine losing its binary. The paths are single-quoted for the
/// child's own parser and a quote inside a path is doubled, which is how that
/// parser spells one — no shell is involved here, so nothing is quoted twice.
pub(crate) fn removal_command(exe: &Path, pid: u32) -> Vec<String> {
    let old = update::sibling(exe, "old");
    // Ten seconds of polling, then the attempt anyway: a process that is wedged
    // for longer than that leaves the files behind, which is a directory to
    // remove by hand rather than a command that never returns.
    let script = format!(
        "for ($i = 0; $i -lt 40; $i++) {{ \
         if (-not (Get-Process -Id {pid} -ErrorAction SilentlyContinue)) {{ break }}; \
         Start-Sleep -Milliseconds 250 }}; \
         Remove-Item -LiteralPath {},{} -Force -ErrorAction SilentlyContinue",
        quote(exe),
        quote(&old)
    );
    vec![
        shell_program().to_string(),
        "-NoProfile".to_string(),
        "-NonInteractive".to_string(),
        "-WindowStyle".to_string(),
        "Hidden".to_string(),
        "-Command".to_string(),
        script,
    ]
}

/// A path as a single-quoted literal.
fn quote(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

/// Start the command [`removal_command`] describes: that argv, and no pipe of
/// ours on either end.
///
/// Inheriting stdout would tie the child to this console, and this process is
/// about to exit while the child waits for it to: a console kept open by a
/// grandchild is a terminal that sits there after the command that was supposed
/// to finish. All three handles are null for the same reason.
pub(crate) fn spawn_removal(argv: &[String]) -> Result<()> {
    let (program, args) = argv
        .split_first()
        .context("the removal command has no program")?;
    std::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("start {program}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// The confirmation
// ---------------------------------------------------------------------------

/// Whether the confirmation has to be asked.
///
/// `--yes` is the answer, so nothing is asked for. Without it the question is only
/// asked where there is a keyboard to answer on: a piped run would wait for an
/// answer nobody can type, so it refuses instead, in the words of the flag that
/// answers the question by not asking it. That flag is named in the sentence
/// because it is the one thing a reader in that position can do about it.
pub(crate) fn ask_or_refuse(yes: bool, stdin_is_terminal: bool, lang: Lang) -> Result<bool> {
    if yes {
        return Ok(false);
    }
    if stdin_is_terminal {
        return Ok(true);
    }
    Err(exit_error(2, lang::uninstall::refused_no_terminal(lang)))
}

/// Ask the one question, and take anything but a clear yes as a no.
fn confirmed(lang: Lang) -> Result<bool> {
    print!("{}", lang::uninstall::continue_prompt(lang));
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    let answer = line.trim().to_lowercase();
    Ok(answer == "y" || answer == "yes")
}

// ---------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------

/// `aivora uninstall`: say what will go, ask unless told not to, then go.
///
/// Both flags that could mean "no questions" count: the command's own `--yes` and
/// the run-wide one, because a reader who typed either has answered.
pub(crate) fn run_uninstall(args: &Args, purge: bool, yes: bool, lang: Lang) -> Result<u8> {
    let exe = std::env::current_exe().context("locate the running executable")?;
    let install_dir = exe.parent().map(Path::to_path_buf);
    let data_dir = purge_target();

    // Everything is named before anything is touched: an uninstall that surprises
    // its reader has no undo.
    println!("{}", lang::uninstall::heading(lang));
    println!(
        "{}",
        lang::uninstall::program(lang).replace("{}", &exe.display().to_string())
    );
    if let Some(dir) = &install_dir {
        println!(
            "{}",
            lang::uninstall::install_dir(lang).replace("{}", &dir.display().to_string())
        );
    }
    println!(
        "{}",
        lang::uninstall::user_data(lang)
            .replacen("{}", &data_dir.display().to_string(), 1)
            .replacen(
                "{}",
                if purge {
                    lang::uninstall::purged(lang)
                } else {
                    lang::uninstall::kept(lang)
                },
                1
            )
    );
    if ask_or_refuse(yes || args.yes, std::io::stdin().is_terminal(), lang)? && !confirmed(lang)? {
        return Err(exit_error(130, lang::uninstall::cancelled(lang)));
    }

    // 1. The Path entry, while the binary and its directory are still there to be
    //    recognised. The directory is the one this executable sits in, which is
    //    `%LOCALAPPDATA%\Aivora\bin` for every install there is — a script install
    //    and the setup both put the binary there — and the only directory whose
    //    entry this process can justify removing. Compared as text, so the entry
    //    goes even if the directory has already been emptied by something else.
    if let Some(dir) = &install_dir {
        drop_from_user_path(dir, lang)?;
    }

    // 2. The executable leaves by whichever route put it here. The setup's own
    //    uninstaller knows about the Start menu entry, the Add or remove programs
    //    record and the directory it created, so it does that work rather than
    //    being pre-empted. It is started and left to run: it draws its own
    //    progress, and this process is on its way out.
    match installer_beside(&exe) {
        Some(uninstaller) => {
            println!(
                "{}",
                lang::uninstall::opening_uninstaller(lang)
                    .replace("{}", &uninstaller.display().to_string())
            );
            std::process::Command::new(&uninstaller)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .with_context(|| format!("start {}", uninstaller.display()))?;
        }
        None => {
            let argv = removal_command(&exe, std::process::id());
            println!(
                "{}",
                lang::uninstall::will_delete(lang)
                    .replacen("{}", &exe.display().to_string(), 1)
                    .replacen("{}", &update::sibling(&exe, "old").display().to_string(), 1)
            );
            spawn_removal(&argv)?;
        }
    }

    // 3. The state directory, and only when it was asked for. A failure here is
    //    reported and survived: the install is already off the Path and out of its
    //    directory, and a config file left behind is a directory to remove by hand
    //    rather than a reason to claim the uninstall did not happen.
    match purge_data_dir(purge, &data_dir) {
        Ok(true) => println!(
            "{}",
            lang::uninstall::deleted(lang).replace("{}", &data_dir.display().to_string())
        ),
        Ok(false) if purge => println!(
            "{}",
            lang::uninstall::nothing_to_delete(lang).replace("{}", &data_dir.display().to_string())
        ),
        Ok(false) => println!(
            "{}",
            lang::uninstall::kept_dir(lang).replace("{}", &data_dir.display().to_string())
        ),
        Err(error) => println!(
            "{}",
            lang::uninstall::failed_delete(lang)
                .replacen("{}", &data_dir.display().to_string(), 1)
                .replacen("{}", &format!("{error}"), 1)
        ),
    }

    println!("{}", lang::uninstall::done(lang));
    Ok(0)
}
