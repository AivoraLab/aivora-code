use super::*;

/// Run `body` with the state directory pointed at `dir`.
///
/// `AIVORA_HOME` is one variable in one process, so the tests that need it take the
/// lock [`super::HOME_LOCK`] and put the previous value back afterwards. The guard
/// runs first and outside the lock, which is where it has to run: it takes that same
/// lock the one time it has anything to do, so calling it under the lock here would
/// wait for a lock this thread is holding.
fn with_home<T>(dir: &Path, body: impl FnOnce() -> T) -> T {
    isolate_state();
    let _guard = HOME_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let previous = std::env::var_os("AIVORA_HOME");
    std::env::set_var("AIVORA_HOME", dir);
    let answer = body();
    match previous {
        Some(value) => std::env::set_var("AIVORA_HOME", value),
        None => std::env::remove_var("AIVORA_HOME"),
    }
    answer
}

/// The install directory `install.ps1` and the setup both write to, as the value
/// a `Path` would hold.
fn install_dir() -> PathBuf {
    PathBuf::from(r"C:\Users\Admin\AppData\Local\Aivora\bin")
}

/// Only the entry that names the directory leaves; every other one is the string
/// it was, in the order it was, whether it sits before, after, or is the whole
/// value.
#[test]
fn without_dir_takes_out_only_that_entry() {
    let dir = install_dir();
    let bin = dir.to_string_lossy().to_string();
    let windows = r"C:\Windows";
    let tools = r"C:\tools";

    assert_eq!(
        without_dir(&format!("{windows};{bin};{tools}"), &dir),
        format!("{windows};{tools}"),
        "the entry in the middle goes, its neighbours keep their places"
    );
    assert_eq!(
        without_dir(&format!("{bin};{windows}"), &dir),
        windows,
        "the first entry goes without leaving a leading separator"
    );
    assert_eq!(
        without_dir(&format!("{windows};{bin}"), &dir),
        windows,
        "the last entry goes without leaving a trailing separator"
    );
    assert_eq!(
        without_dir(&bin, &dir),
        "",
        "a value that held only this directory becomes empty, not a separator"
    );
    assert_eq!(
        without_dir(&format!("{windows};{bin};{tools};{bin}"), &dir),
        format!("{windows};{tools}"),
        "a directory added twice is taken out twice"
    );
}

/// A value this command has no business editing comes back exactly as it went in:
/// nothing to remove, nothing written.
#[test]
fn without_dir_leaves_a_value_it_does_not_name() {
    let dir = install_dir();
    let bin = dir.to_string_lossy().to_string();

    for untouched in [
        "",
        r"C:\Windows",
        r"C:\Windows;C:\tools",
        // Empty entries are Windows' business: the same meaning either way, and
        // one more change to somebody else's Path for no gain.
        r"C:\Windows;;C:\tools;",
        // Look-alikes that are different directories: a prefix, a different
        // volume, and the same text with a space Windows does not trim.
        r"C:\Windows;C:\Users\Admin\AppData\Local\Aivora\binc;C:\Users\Admin\AppData\Local",
        r"D:\Users\Admin\AppData\Local\Aivora\bin",
        r"C:\Windows; C:\Users\Admin\AppData\Local\Aivora\bin",
    ] {
        assert_eq!(
            without_dir(untouched, &dir),
            untouched,
            "`{untouched}` names no entry this command installed"
        );
    }

    // The whole-value case, which is the one a stray separator would break.
    assert_eq!(
        without_dir("", &dir),
        "",
        "an empty value has no entry to go"
    );
    assert!(
        !without_dir(&format!("{bin};{bin};{bin}"), &dir).contains(';'),
        "removing every entry leaves no separator behind"
    );
}

/// Windows compares directory names without case and without a trailing
/// separator, so this does too — otherwise a directory written by another install
/// run in another shape would stay on the Path for ever.
#[test]
fn without_dir_ignores_case_and_a_trailing_separator() {
    let dir = install_dir();

    assert_eq!(
        without_dir(
            r"C:\Windows;c:\users\admin\appdata\local\aivora\BIN;C:\tools",
            &dir
        ),
        r"C:\Windows;C:\tools",
        "case alone does not make it another directory"
    );
    assert_eq!(
        without_dir(
            r"C:\Users\Admin\AppData\Local\Aivora\bin\\\;C:\Windows",
            &dir
        ),
        r"C:\Windows",
        "a trailing separator, or three, is the same directory"
    );
    assert_eq!(
        without_dir(r"C:\Windows", Path::new(r"C:\Windows\")),
        "",
        "the directory passed in may carry the separator too"
    );
    // A root keeps its separator: `D:\` and `D:` are not the same directory, and
    // stripping one would turn somebody's entry into a path that resolves
    // elsewhere.
    assert_eq!(
        without_dir(r"D:\;C:\Windows", Path::new(r"D:\")),
        r"C:\Windows",
        "a root is compared as the root it is"
    );
    assert_eq!(
        without_dir(r"D:E:\;C:\Windows", Path::new(r"D:\")),
        r"D:E:\;C:\Windows",
        "and a root does not match a longer name that starts the same way"
    );
}

/// The shell this module runs is the one the `shell` tool would run: PowerShell 7
/// when it is installed, the 5.1 that ships with Windows otherwise, and the same
/// name in the sentence that waits for the process to exit as in the one that edits
/// the registry.
#[test]
fn pwsh_is_preferred_over_the_5_1_that_ships_with_windows() {
    assert_eq!(
        program_for(aivora_tools::ShellKind::PowerShell7),
        "pwsh",
        "a machine with both runs the 7, whatever order its PATH lists them in"
    );
    assert_eq!(
        program_for(aivora_tools::ShellKind::WindowsPowerShell51),
        "powershell.exe",
        "the fallback is the one every Windows install has"
    );

    // One answer for the whole module: the program the registry scripts start and
    // the program named in the removal sentence cannot be two different ones.
    let exe = install_dir().join("aivora.exe");
    assert_eq!(removal_command(&exe, 7)[0], shell_program());
    assert!(
        matches!(shell_program(), "pwsh" | "powershell.exe"),
        "the choice is one of the two PowerShelves: {}",
        shell_program()
    );
}

/// The `Path` value crosses the process boundary as hex, because the pipe it
/// crosses is written in the console's code page — and a profile directory is
/// allowed to hold letters that code page lacks.
#[test]
fn a_path_value_survives_the_crossing() {
    for value in [
        "",
        r"C:\Windows;C:\tools",
        r"%USERPROFILE%\bin;%LOCALAPPDATA%\Aivora\bin",
        r"C:\Users\Nguyễn Văn Đức\AppData\Local\Aivora\bin",
        r"C:\Một thư mục\bin;D:\Tiếng Việt",
    ] {
        let spelt = hex_encode(value);
        assert!(
            spelt.chars().all(|c| c.is_ascii_hexdigit()),
            "`{spelt}` is hex, the same seven bits in every code page"
        );
        assert_eq!(
            hex_decode(&spelt).as_deref(),
            Some(value),
            "`{value}` comes back letter for letter, expanding nothing"
        );
    }
    assert_eq!(hex_decode("abc"), None, "a half pair is not a value");
    assert_eq!(hex_decode("zz"), None, "nor is something that is not hex");
}

/// `--purge` is the only thing that reaches the config and the sessions, and
/// without it they are still there afterwards: this is the one mistake an
/// uninstall cannot make good.
#[test]
fn purge_removes_the_state_directory_only_when_asked() {
    let home = TempDir::new("uninstall-purge");
    let config = home.0.join("config.toml");
    let sessions = home.0.join("sessions.db");
    std::fs::write(&config, "model = \"m\"\n").expect("a config to lose");
    std::fs::write(&sessions, "rows").expect("a session store to lose");

    with_home(&home.0, || {
        assert_eq!(
            purge_target(),
            home.0,
            "the state directory is the one AIVORA_HOME names, so this test is about a \
             temporary directory and not about anybody's config"
        );

        assert!(
            !purge_data_dir(false, &purge_target()).expect("remove the state directory"),
            "an uninstall without --purge removes no directory"
        );
        assert!(config.is_file(), "the config survives without --purge");
        assert!(
            sessions.is_file(),
            "and so do the sessions: an uninstall is not a reset"
        );

        assert!(
            purge_data_dir(true, &purge_target()).expect("remove the state directory"),
            "--purge removes the directory it names"
        );
        assert!(!home.0.exists(), "and everything in it went with it");
        assert!(
            !purge_data_dir(true, &purge_target()).expect("a directory already gone"),
            "a second --purge has nothing left to remove, and is not an error"
        );
    });
}

/// A question with nobody to answer it is a refusal that names the flag which
/// answers it, never a wait: a piped run must not hang on a confirmation.
#[test]
fn the_confirmation_is_never_waited_for() {
    let refused =
        ask_or_refuse(false, false, Lang::Vi).expect_err("no keyboard, no --yes, no answer");
    let message = format!("{refused:#}");
    assert!(
        message.contains("--yes"),
        "the refusal says what to type instead: `{message}`"
    );

    assert!(
        !ask_or_refuse(true, false, Lang::Vi).expect("--yes needs no keyboard"),
        "--yes is the answer, so nothing is asked"
    );
    assert!(
        !ask_or_refuse(true, true, Lang::Vi).expect("--yes needs no keyboard"),
        "with or without a terminal"
    );
    assert!(
        ask_or_refuse(false, true, Lang::Vi).expect("a terminal can be asked"),
        "without --yes and with a keyboard, the question is asked"
    );
}

/// The uninstaller the setup leaves beside the binary is found, and one that is
/// not there is not invented: the two routes an install can take are told apart
/// by exactly this file.
#[test]
fn the_setup_uninstaller_is_found_beside_the_binary() {
    let dir = TempDir::new("uninstall-installer");
    let exe = dir.0.join("aivora.exe");
    std::fs::write(&exe, "the binary").expect("a stand-in binary");
    assert_eq!(
        installer_beside(&exe),
        None,
        "an unzipped or script-installed copy has no uninstaller of its own"
    );

    let uninstaller = dir.0.join("unins000.exe");
    std::fs::write(&uninstaller, "the uninstaller").expect("a stand-in uninstaller");
    assert_eq!(
        installer_beside(&exe),
        Some(uninstaller),
        "the file beside the binary is the one that is handed the job"
    );
}

/// The sentence that deletes the files this process cannot: both of them, each
/// quoted for the child's own parser, and the running process named so the child
/// knows what it is waiting for.
///
/// The paths are built from the `Path` the command was given rather than spelled
/// out, because `join` writes this platform's separator: a test that pasted
/// backslashes would be asserting on the machine it runs on, and would be red on
/// the one that joined with a slash.
#[test]
fn the_removal_command_names_both_files_quoted() {
    let exe = install_dir().join("aivora.exe");
    let name = exe.to_string_lossy().to_string();
    let argv = removal_command(&exe, 4242);
    let sentence = argv.join(" ");

    assert_eq!(
        argv[0],
        shell_program(),
        "a program, then its arguments — the one this machine's shell is"
    );
    assert!(
        sentence.contains(&format!("'{name}'")),
        "the binary is named and quoted: `{sentence}`"
    );
    assert!(
        sentence.contains(&format!("'{name}.old'")),
        "and so is the image a previous update renamed aside"
    );
    assert!(
        sentence.contains("4242"),
        "the child waits for the process that started it"
    );

    // Nothing arrived unquoted: each mention of the binary sits inside a pair of
    // quotes, so a path with a space in it is one argument to the child too.
    let mut at = 0;
    let mut mentions = 0;
    while let Some(found) = sentence[at..].find(&name) {
        let start = at + found;
        assert_eq!(
            sentence.as_bytes()[start - 1],
            b'\'',
            "`{name}` is quoted where it appears"
        );
        at = start + 1;
        mentions += 1;
    }
    assert_eq!(mentions, 2, "both files are named, and nothing else");
    assert_eq!(
        sentence.matches('\'').count(),
        4,
        "two closed pairs of quotes, and no stray one: `{sentence}`"
    );

    // A quote inside a path is doubled, which is how the child spells one; a
    // single-quoted literal is the only quoting a Windows path needs.
    let awkward = Path::new(r"C:\Odd Name\it's\aivora.exe");
    let awkward = removal_command(awkward, 7).join(" ");
    assert!(
        awkward.contains(r"'C:\Odd Name\it''s\aivora.exe'"),
        "the awkward name arrives intact, spaces and all: `{awkward}`"
    );
}
