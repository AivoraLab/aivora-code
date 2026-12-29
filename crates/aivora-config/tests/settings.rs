//! The four settings that describe the tool rather than a provider.
//!
//! Every test here works in a directory of its own: nothing in this file may read
//! or write the state directory of the account running the suite.

use aivora_config::{
    set_auto_update, set_co_author, set_language, set_permission_mode, set_turn_line, AivoraConfig,
    Language, AUTO_UPDATE_KEY, CO_AUTHOR_KEY, LANGUAGE_KEY, TURN_LINE_KEY,
};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// `auto_update()` reads the environment, and the environment is one per process:
/// the two tests that speak to it take turns rather than racing each other.
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("aivora-settings-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("a temporary directory");
    dir
}

fn config_file(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("aivora.toml");
    std::fs::write(&path, text).expect("write a config");
    path
}

fn load(dir: &Path) -> AivoraConfig {
    AivoraConfig::load_from(dir).expect("the config reads back")
}

const ONE_PROVIDER: &str = "\
# what this installation is for
[providers.local]
base_url = \"http://127.0.0.1:1/v1\"
api_key_env = \"\"
model = \"local-model\"
";

/// A key nobody wrote is a decision nobody made, and the file says what the
/// default is without spelling it out.
#[test]
fn an_absent_key_is_the_documented_default() {
    let _env = ENV_LOCK.lock().unwrap();
    // The variable that overrides the file is cleared for the length of this test:
    // a machine that exports it would otherwise answer for the config.
    let saved = std::env::var("AIVORA_NO_UPDATE_CHECK").ok();
    std::env::remove_var("AIVORA_NO_UPDATE_CHECK");

    let dir = temp_dir("defaults");
    config_file(&dir, ONE_PROVIDER);
    let cfg = load(&dir);

    assert_eq!(cfg.language(), Language::En, "English unless asked");
    assert_eq!(cfg.language, None, "and not written");
    assert!(cfg.auto_update(), "updating itself is the default");
    assert_eq!(cfg.auto_update, None);
    assert!(cfg.co_author(), "the co-author line is the default");
    assert_eq!(cfg.co_author, None);
    assert!(
        cfg.turn_line(),
        "a finished turn is closed with what it cost unless asked not to"
    );
    assert_eq!(cfg.turn_line, None);

    match saved {
        Some(value) => std::env::set_var("AIVORA_NO_UPDATE_CHECK", value),
        None => std::env::remove_var("AIVORA_NO_UPDATE_CHECK"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// What the setters write, the loader reads back — and the rest of the file, down
/// to the comment on its first line, is still there afterwards.
#[test]
fn every_setting_is_written_and_reads_back() {
    let dir = temp_dir("roundtrip");
    let path = config_file(&dir, ONE_PROVIDER);

    set_language(&path, Language::Vi).expect("language");
    set_auto_update(&path, false).expect("auto_update");
    set_co_author(&path, false).expect("co_author");
    set_turn_line(&path, false).expect("turn_line");

    let cfg = load(&dir);
    assert_eq!(cfg.language(), Language::Vi);
    assert_eq!(cfg.auto_update, Some(false));
    assert_eq!(cfg.co_author, Some(false));
    assert_eq!(cfg.turn_line, Some(false));
    assert!(!cfg.turn_line(), "the line is off because the file says so");

    let text = std::fs::read_to_string(&path).expect("the file");
    assert!(text.contains("# what this installation is for"), "{text}");
    assert!(
        text.contains("[providers.local]") && text.contains("local-model"),
        "the provider table is untouched: {text}"
    );
    // The keys are spelled the way the docs spell them, lowercase words.
    assert!(text.contains(&format!("{LANGUAGE_KEY} = \"vi\"")), "{text}");
    assert!(
        text.contains(&format!("{AUTO_UPDATE_KEY} = false")),
        "{text}"
    );
    assert!(text.contains(&format!("{CO_AUTHOR_KEY} = false")), "{text}");
    assert!(text.contains(&format!("{TURN_LINE_KEY} = false")), "{text}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Asking for what is already written does not touch the file: a no-op that
/// rewrites the config would move its timestamp and hide a real change.
#[test]
fn the_same_value_is_not_written_twice() {
    let dir = temp_dir("idempotent");
    let path = config_file(&dir, ONE_PROVIDER);

    set_language(&path, Language::En).expect("first");
    let once = std::fs::read_to_string(&path).expect("the file");
    set_language(&path, Language::En).expect("second");
    let twice = std::fs::read_to_string(&path).expect("the file");

    assert_eq!(once, twice);
    assert!(once.contains(&format!("{LANGUAGE_KEY} = \"en\"")), "{once}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A key holding a table cannot become a single value without losing what the
/// reader put there, so it is refused rather than replaced.
#[test]
fn a_table_where_a_value_belongs_is_refused() {
    let dir = temp_dir("table");
    let path = config_file(&dir, "[language]\nfirst = \"en\"\n");

    let refused = set_language(&path, Language::Vi);

    let message = format!("{:#}", refused.expect_err("a table is not a language"));
    assert!(message.contains(LANGUAGE_KEY), "{message}");
    let text = std::fs::read_to_string(&path).expect("the file");
    assert!(text.contains("[language]"), "the table survived: {text}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// The environment is read last and wins, because a machine that must not reach
/// the network cannot rely on a file in somebody's home directory.
#[test]
fn the_environment_turns_the_update_check_off() {
    let _env = ENV_LOCK.lock().unwrap();
    let saved = std::env::var("AIVORA_NO_UPDATE_CHECK").ok();

    let dir = temp_dir("env");
    config_file(&dir, ONE_PROVIDER);
    let cfg = load(&dir);
    assert!(cfg.auto_update(), "the file says yes");

    std::env::set_var("AIVORA_NO_UPDATE_CHECK", "1");
    assert!(!cfg.auto_update(), "the environment says no");

    // And `0` is not an off switch: only an empty or zero value is forgiven, so a
    // reader who means "yes" does not have to delete the variable.
    std::env::set_var("AIVORA_NO_UPDATE_CHECK", "0");
    assert!(cfg.auto_update(), "0 is not an instruction to stop");

    std::env::remove_var("AIVORA_NO_UPDATE_CHECK");
    let path = dir.join("aivora.toml");
    set_auto_update(&path, false).expect("auto_update");
    assert!(!load(&dir).auto_update(), "the file says no");

    match saved {
        Some(value) => std::env::set_var("AIVORA_NO_UPDATE_CHECK", value),
        None => std::env::remove_var("AIVORA_NO_UPDATE_CHECK"),
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The words a person types are forgiven their case and their spaces, and a word
/// that is not a language is `None` rather than a silent default.
#[test]
fn a_language_is_parsed_from_what_a_person_types() {
    for (typed, expected) in [
        ("en", Language::En),
        ("EN", Language::En),
        (" English ", Language::En),
        ("vi", Language::Vi),
        ("VI", Language::Vi),
        ("vietnamese", Language::Vi),
    ] {
        assert_eq!(Language::parse(typed), Some(expected), "{typed:?}");
    }
    assert_eq!(Language::parse("fr"), None);
    assert_eq!(Language::parse(""), None);
    assert_eq!(Language::En.as_str(), "en");
    assert_eq!(Language::Vi.as_str(), "vi");
    assert_eq!(Language::all(), &[Language::En, Language::Vi]);
}

/// The default permission mode is written into the table the rules live in,
/// without disturbing a single rule.
#[test]
fn the_permission_mode_is_written_beside_the_rules_it_does_not_touch() {
    let dir = temp_dir("mode");
    let path = config_file(
        &dir,
        "[permissions]\nmode = \"ask\"\n\n[permissions.rules]\n\"bash(git status*)\" = \"allow\"\n\"write(*)\" = \"deny\"\n",
    );

    set_permission_mode(&path, "plan").expect("a legal mode");

    let cfg = load(&dir);
    assert_eq!(cfg.permissions.mode.as_deref(), Some("plan"));
    assert_eq!(
        cfg.permissions
            .rules
            .get("bash(git status*)")
            .map(String::as_str),
        Some("allow"),
        "the rules survive a change of default"
    );
    assert_eq!(
        cfg.permissions.rules.get("write(*)").map(String::as_str),
        Some("deny")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// A file with no `[permissions]` table gets one, and a word that is not a mode
/// is refused rather than written — a config the loader would refuse is worse
/// than a keystroke that does nothing.
#[test]
fn the_permission_table_is_created_and_a_bad_mode_is_refused() {
    let dir = temp_dir("mode-new");
    let path = config_file(&dir, ONE_PROVIDER);

    set_permission_mode(&path, "read-only").expect("a legal mode");
    assert_eq!(load(&dir).permissions.mode.as_deref(), Some("read-only"));

    let before = std::fs::read_to_string(&path).expect("the file");
    let refused = set_permission_mode(&path, "yolo");
    let message = format!("{:#}", refused.expect_err("not a mode"));
    assert!(message.contains("yolo"), "{message}");
    assert!(
        message.contains("read-only"),
        "the refusal names the ones that exist: {message}"
    );
    assert_eq!(
        std::fs::read_to_string(&path).expect("the file"),
        before,
        "a refused write changes nothing"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
