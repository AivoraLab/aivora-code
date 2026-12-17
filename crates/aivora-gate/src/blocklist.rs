//! The hard blocklist: a small set of catastrophic shell commands
//! that are denied in every mode, including full-access, and that no
//! rule or session grant can allow.
//!
//! Scope (best-effort pattern matching, NOT a sandbox):
//! - recursive delete of a filesystem root, a drive root, a home
//!   directory, or a system directory (`rm -rf /`, `del /s C:\`,
//!   `rd /s /q C:\Windows`, PowerShell `Remove-Item -Recurse ~`, ...);
//! - filesystem creation / raw-device writes (`format`, `mkfs*`,
//!   `dd of=/dev/sd*`, `shred`/`wipefs`/`blkdiscard` on a device,
//!   redirection onto a block device);
//! - the classic fork bomb and simple self-recursive variants.
//!
//! Obfuscation (variables, encoding, calling an interpreter with a
//! script file, ...) can bypass pattern matching. The blocklist is a
//! guardrail against a model emitting an obviously catastrophic
//! command verbatim, not a security boundary; the mode system and
//! approval prompts are the boundary. Nested `sh -c` / `cmd /c` /
//! `powershell -Command` payloads and `sudo`-style prefixes are
//! unwrapped one level at a time so the common wrappings still hit.

use crate::shell::{program_name, split_segments_for, tokenize_words_for, ShellKind};

/// If `command` hits the blocklist, returns a short reason naming
/// what matched. The reason never echoes argument values beyond the
/// program name, so it is safe to log and to show the model.
pub fn blocklist_hit(command: &str) -> Option<String> {
    check_command(command, 0)
}

const MAX_DEPTH: usize = 3;

fn check_command(command: &str, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH {
        return None;
    }
    if is_fork_bomb(command) {
        return Some("fork bomb".to_string());
    }
    // Redirection onto a raw block device, wherever it appears.
    if redirects_to_device(command) {
        return Some("redirection onto a block device".to_string());
    }
    // Both dialects: a separator hidden behind the other shell's
    // quoting (`\&`, an unmatched `'`) must not hide a segment.
    for kind in [ShellKind::Sh, ShellKind::Cmd] {
        for segment in split_segments_for(command, kind) {
            if let Some(hit) = check_segment(&segment, kind, depth) {
                return Some(hit);
            }
        }
    }
    None
}

fn is_fork_bomb(command: &str) -> bool {
    let compact: String = command.chars().filter(|c| !c.is_whitespace()).collect();
    if compact.contains(":(){:|:&};:") || compact.contains(":(){:|:&};") {
        return true;
    }
    // Generic shape: `name(){ name|name& };name`
    if let Some(open) = compact.find("(){") {
        let name: String = compact[..open]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == ':')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if !name.is_empty() {
            let body = &compact[open + 3..];
            let self_pipe = format!("{name}|{name}");
            if body.contains(&self_pipe) && body.contains('&') {
                return true;
            }
        }
    }
    false
}

fn redirects_to_device(command: &str) -> bool {
    // Look for `> /dev/<device>` (also `>>`, `1>`, `of=` handled in dd).
    let mut rest = command;
    while let Some(pos) = rest.find('>') {
        let after = rest[pos + 1..].trim_start_matches(['>', ' ', '\t', '&']);
        if let Some(dev) = after.strip_prefix("/dev/") {
            let name: String = dev
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            if is_block_device(&name) {
                return true;
            }
        }
        rest = &rest[pos + 1..];
    }
    false
}

fn is_block_device(name: &str) -> bool {
    let lower = name.to_lowercase();
    // Letter-suffixed disks: sda, sdb1, hda, vda, xvda.
    for prefix in ["sd", "hd", "vd", "xvd"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            if !rest.is_empty()
                && rest
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                && rest.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            {
                return true;
            }
        }
    }
    // Numbered devices: nvme0n1, mmcblk0, disk0, rdisk0, loop0.
    ["nvme", "mmcblk", "disk", "rdisk", "loop"]
        .iter()
        .any(|prefix| {
            lower
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.chars().next().is_some_and(|c| c.is_ascii_digit()))
        })
}

fn check_segment(segment: &str, kind: ShellKind, depth: usize) -> Option<String> {
    let words = tokenize_words_for(segment, kind);
    check_words(&words, depth)
}

fn check_words(words: &[String], depth: usize) -> Option<String> {
    let first = words.first()?;
    let program = program_name(first).unwrap_or_else(|| first.to_lowercase());
    let args = &words[1..];

    match program.as_str() {
        // Privilege / wrapper prefixes: inspect what they wrap.
        "sudo" | "doas" | "command" | "env" | "nice" | "nohup" => {
            // Skip wrapper flags (and values for flags that take one,
            // e.g. `sudo -u root ...`) and `NAME=value` assignments.
            let mut inner: Vec<String> = Vec::new();
            let mut i = 0;
            while i < args.len() {
                let arg = &args[i];
                if matches!(arg.as_str(), "-u" | "-g" | "-h" | "-p" | "-n") {
                    i += 2;
                    continue;
                }
                if arg.starts_with('-') || arg.contains('=') {
                    i += 1;
                    continue;
                }
                break;
            }
            inner.extend_from_slice(&args[i.min(args.len())..]);
            if inner.is_empty() {
                None
            } else {
                check_words(&inner, depth + 1)
            }
        }
        // Nested shells: inspect the payload string.
        "sh" | "bash" | "zsh" | "dash" | "ksh" => {
            let payload = arg_after(args, &["-c"], false)?;
            check_command(&payload, depth + 1)
        }
        "cmd" => {
            // `cmd /c` takes the rest of the line as its payload.
            let payload = arg_after(args, &["/c", "/C", "-c"], true)?;
            check_command(&payload, depth + 1)
        }
        "powershell" | "pwsh" => {
            if let Some(payload) = arg_after(args, &["-command", "-c", "-Command"], true) {
                return check_command(&payload, depth + 1);
            }
            None
        }
        "rm" => {
            if has_recursive_flag(args) && args.iter().any(|a| is_catastrophic_target(a)) {
                Some("recursive delete of a root/home/system directory".to_string())
            } else {
                None
            }
        }
        // cmd builtins; `del`/`erase` need /s, `rd`/`rmdir` need /s too
        // (without it they cannot take out a tree).
        "del" | "erase" | "rd" | "rmdir" => {
            let recursive = args.iter().any(|a| a.eq_ignore_ascii_case("/s"));
            if recursive && args.iter().any(|a| is_catastrophic_target(a)) {
                Some("recursive delete of a root/home/system directory".to_string())
            } else {
                None
            }
        }
        "remove-item" | "ri" => {
            let recursive = args.iter().any(|a| {
                let l = a.to_lowercase();
                l == "-recurse" || l == "-r"
            });
            if recursive && args.iter().any(|a| is_catastrophic_target(a)) {
                Some("recursive delete of a root/home/system directory".to_string())
            } else {
                None
            }
        }
        // Only drive formatting is catastrophic; `format --help`,
        // `format /?` and unrelated `format` tools are not.
        "format" if looks_like_drive_format(args) => {
            Some("`format` (filesystem creation)".to_string())
        }
        p if p == "mkfs" || p.starts_with("mkfs.") => {
            Some("`mkfs` (filesystem creation)".to_string())
        }
        "dd" => {
            for arg in args {
                if let Some(dev) = arg.strip_prefix("of=/dev/") {
                    let name: String = dev
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric())
                        .collect();
                    if is_block_device(&name) {
                        return Some("`dd` onto a block device".to_string());
                    }
                }
            }
            None
        }
        "shred" | "wipefs" | "blkdiscard" => {
            for arg in args {
                if let Some(dev) = arg.strip_prefix("/dev/") {
                    let name: String = dev
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric())
                        .collect();
                    if is_block_device(&name) {
                        return Some(format!("`{program}` on a block device"));
                    }
                }
            }
            None
        }
        _ => None,
    }
}

/// True when `format` arguments look like formatting a drive: a
/// drive spec (`C:`, `D:\\`, `e:/`), a filesystem flag (`/fs:ntfs`),
/// or a raw device path. Help flags and bare `format` do not count.
fn looks_like_drive_format(args: &[String]) -> bool {
    args.iter().any(|arg| {
        let a = arg.trim_matches('"').trim_matches('\'');
        let lower = a.to_lowercase();
        if lower.starts_with("/fs:") || lower.starts_with("\\\\.\\") {
            return true;
        }
        let bytes = a.as_bytes();
        bytes.len() >= 2
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes.len() == 2 || matches!(bytes[2], b'\\' | b'/'))
    })
}

/// The payload after a `-c`-style flag. With `join_rest`, everything
/// after the flag is the payload (`cmd /c ...`, `powershell
/// -Command ...`); otherwise only the next word is (`sh -c '...'`).
fn arg_after(args: &[String], flags: &[&str], join_rest: bool) -> Option<String> {
    for (i, arg) in args.iter().enumerate() {
        let is_flag = flags.contains(&arg.as_str())
            // Combined short flags ending in c, e.g. `bash -lc '...'`.
            || (arg.starts_with('-')
                && !arg.starts_with("--")
                && arg.ends_with('c')
                && flags.contains(&"-c"));
        if is_flag {
            let rest = &args[i + 1..];
            if rest.is_empty() {
                return None;
            }
            return Some(if join_rest {
                rest.join(" ")
            } else {
                rest[0].clone()
            });
        }
    }
    None
}

fn has_recursive_flag(args: &[String]) -> bool {
    args.iter().any(|a| {
        a == "--recursive"
            || (a.starts_with('-')
                && !a.starts_with("--")
                && a[1..].chars().any(|c| c == 'r' || c == 'R'))
    })
}

/// True for targets whose recursive deletion is catastrophic: a
/// filesystem/drive root, a home directory itself, or a system
/// directory (or an ancestor of one). Deeper paths inside a home or
/// project directory are the user's business, not the blocklist's.
fn is_catastrophic_target(raw: &str) -> bool {
    let mut target = raw.trim().trim_matches('"').trim_matches('\'');
    // `/*`, `C:\*`, `~/*` mean "everything under" the same place.
    if let Some(stripped) = target
        .strip_suffix("/*")
        .or_else(|| target.strip_suffix("\\*"))
    {
        // `/*` itself: everything under the root.
        if stripped.is_empty() {
            return true;
        }
        target = stripped;
    }
    let lower = target.to_lowercase().replace('\\', "/");
    // The filesystem root itself: trimming trailing slashes would
    // turn `/` into the empty string, so check it first.
    if !lower.is_empty() && lower.chars().all(|c| c == '/') {
        return true;
    }
    let trimmed = lower.trim_end_matches('/');

    match trimmed {
        "" | "/" | "." | ".." | "~" | "$home" | "${home}" | "%userprofile%" | "%systemroot%"
        | "%windir%" | "%systemdrive%" => {
            // `.`/`..` alone are only catastrophic for `rm -rf .` style
            // calls from a directory the gate cannot see; the spec
            // scope is root/home/system, so `.`/`..` count only when
            // written as a root-relative path, handled below. Bare
            // `.`/`..` and the empty string are not blocklisted.
            return !matches!(trimmed, "" | "." | "..");
        }
        _ => {}
    }

    // POSIX system roots and home containers.
    const SYSTEM: &[&str] = &[
        "/etc",
        "/usr",
        "/var",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/boot",
        "/sys",
        "/proc",
        "/dev",
        "/root",
        "/home",
        "/users",
        "/system",
        "/library",
        "/applications",
        "/private",
        "/opt",
        "/srv",
    ];
    if SYSTEM.contains(&trimmed) {
        return true;
    }
    // A home directory itself: /home/<user>, /Users/<user>.
    for prefix in ["/home/", "/users/"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if !rest.is_empty() && !rest.contains('/') {
                return true;
            }
        }
    }
    // Windows drive root (`c:`, `c:/`) and system/home locations.
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        let rest = &trimmed[2..];
        if rest.is_empty() {
            return true; // drive root
        }
        const WIN_SYSTEM: &[&str] = &[
            "/windows",
            "/windows/system32",
            "/program files",
            "/program files (x86)",
            "/programdata",
            "/users",
            "/system volume information",
        ];
        if WIN_SYSTEM.contains(&rest) {
            return true;
        }
        if let Some(user) = rest.strip_prefix("/users/") {
            if !user.is_empty() && !user.contains('/') {
                return true; // C:\Users\<user>
            }
        }
        return false;
    }
    // Root-relative Windows path: `\Windows`, `\Users\<user>`, `\` itself.
    if let Some(rest) = trimmed.strip_prefix('/') {
        if rest.is_empty() {
            return true;
        }
        if matches!(rest, "windows" | "users" | "program files" | "programdata") {
            return true;
        }
        if let Some(user) = rest.strip_prefix("users/") {
            if !user.is_empty() && !user.contains('/') {
                return true;
            }
        }
    }
    false
}
