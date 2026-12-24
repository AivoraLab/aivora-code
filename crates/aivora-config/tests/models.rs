//! The "Select Model" data layer: what the panel lists, what a typed window
//! means, and that an edit of one key leaves the rest of the file — comments,
//! order, unknown keys — exactly as the user wrote it.

use aivora_config::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-models-test-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_config(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("aivora.toml");
    std::fs::write(&path, text).unwrap();
    path
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// A config with comments, several tables, a legacy profile and a named one,
/// and a table this crate has never heard of — everything an in-place edit has
/// to leave alone.
const FULL: &str = r#"# top comment: the file the user wrote
max_rounds = 3     # a cap, not a default

# legacy profile, kept for the router
[provider]
base_url = "https://router.example/v1"
api_key_env = "AIVORA_API_KEY"
model = "old-router"

# the one with an explicit window
[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
model = "deepseek-chat"      # model comment
context_limit = 131072

[permissions]
mode = "ask"

[permissions.rules]
"bash(git status*)" = "allow"

# a table this crate knows nothing about
[aivora_extras]
note = "keep me"
"#;

/// The parts of `FULL` an edit must never touch.
fn assert_untouched(text: &str, what: &str) {
    for kept in [
        "# top comment: the file the user wrote",
        "max_rounds = 3     # a cap, not a default",
        "# legacy profile, kept for the router",
        "# the one with an explicit window",
        "[permissions]",
        "\"bash(git status*)\" = \"allow\"",
        "# a table this crate knows nothing about",
        "[aivora_extras]",
        "note = \"keep me\"",
        "api_key_env = \"AIVORA_API_KEY\"",
    ] {
        assert!(text.contains(kept), "{what} lost {kept:?}:\n{text}",);
    }
}

// ------------------------------------------------------------- parse

#[test]
fn parse_context_window_reads_what_a_person_types() {
    // Emptied field: drop the override, do not write a zero.
    assert_eq!(parse_context_window("").unwrap(), None);
    assert_eq!(parse_context_window("   ").unwrap(), None);

    assert_eq!(parse_context_window("200000").unwrap(), Some(200_000));
    // k and m are decimal multipliers, and case does not matter.
    assert_eq!(parse_context_window("128k").unwrap(), Some(128_000));
    assert_eq!(parse_context_window("128K").unwrap(), Some(128_000));
    assert_eq!(parse_context_window("1m").unwrap(), Some(1_000_000));
    assert_eq!(parse_context_window("1M").unwrap(), Some(1_000_000));
    assert_eq!(parse_context_window("32k").unwrap(), Some(32_000));
    // Surrounding spaces are ignored.
    assert_eq!(parse_context_window(" 128K ").unwrap(), Some(128_000));
    assert_eq!(parse_context_window("\t200000\n").unwrap(), Some(200_000));

    for bad in ["0", "0k", "abc", "128kk", "-5", "1.5m", "12 8", "k"] {
        let err = parse_context_window(bad)
            .expect_err(&format!("{bad:?} must be refused"))
            .to_string();
        // The message has to say what it does accept, not only that this failed.
        assert!(err.contains("k or m"), "{bad:?}: {err}");
    }

    // A zero says it is a zero, not that it is not a number.
    let zero = parse_context_window("0").unwrap_err().to_string();
    assert!(zero.contains("0 tokens"), "{zero}");

    // Below the loader's floor is refused here, so the panel cannot write a
    // config that will not load.
    let small = parse_context_window("4k").unwrap_err().to_string();
    assert!(small.contains(&MIN_CONTEXT_LIMIT.to_string()), "{small}");
    assert!(parse_context_window("4096").is_ok());
}

// ------------------------------------------------------------- list

#[test]
fn models_lists_legacy_as_default_and_named_by_id() {
    let dir = temp_dir("models");

    // Legacy form: one row, id "default".
    write_config(
        &dir,
        r#"[provider]
base_url = "https://router.example/v1"
model = "old-router"
context_limit = 65536
reasoning_effort = "high"
"#,
    );
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(
        cfg.models(),
        vec![ModelEntry {
            id: "default".to_string(),
            model: "old-router".to_string(),
            context: Some(65_536),
            thinking: "high".to_string(),
        }]
    );

    // Named form: one row per table, in id order whatever order the file uses,
    // and no "default" row because there is no [provider] table.
    write_config(
        &dir,
        r#"[providers.zeta]
base_url = "https://zeta.example/v1"
model = "zeta-1"

[providers.alpha]
base_url = "https://alpha.example/v1"
model = "alpha-1"
context_limit = 128000
reasoning_effort = "low"
"#,
    );
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    let rows = cfg.models();
    assert_eq!(
        rows.iter().map(|row| row.id.as_str()).collect::<Vec<_>>(),
        vec!["alpha", "zeta"]
    );
    assert_eq!(rows[0].model, "alpha-1");
    assert_eq!(rows[0].context, Some(128_000));
    assert_eq!(rows[0].thinking, "low");
    assert_eq!(rows[1].model, "zeta-1");
    assert_eq!(rows[1].context, None);
    assert_eq!(rows[1].thinking, "", "no key means thinking is off");

    // No profile at all: no rows, rather than a placeholder.
    write_config(&dir, "max_rounds = 2\n");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert!(cfg.models().is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------- set_model

/// A write lands as a whole: the file that was there is replaced, and the file
/// the write went through is gone. A config half-written would not parse, and
/// the next start-up would then fail over a key the reader never touched.
#[test]
fn a_write_replaces_the_file_and_leaves_no_temporary_behind() {
    let dir = temp_dir("atomic-write");
    let path = write_config(&dir, FULL);
    let before = read(&path);

    set_model(&path, "deepseek", "deepseek-reasoner").unwrap();

    let text = read(&path);
    assert_ne!(text, before, "the old contents are gone");
    assert!(
        text.contains("model = \"deepseek-reasoner\""),
        "and the new ones are in place:\n{text}"
    );
    // Nothing else in the directory: the temporary the write went through was
    // renamed over the target, not left beside it.
    let left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(left, vec!["aivora.toml".to_string()], "{left:?}");

    // The file still parses as the config it was: an atomic write is not a
    // different shape of file.
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["deepseek"].model, "deepseek-reasoner");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn set_model_keeps_comments_order_and_unknown_keys() {
    let dir = temp_dir("set-model");
    let path = write_config(&dir, FULL);

    set_model(&path, "deepseek", "deepseek-reasoner").unwrap();

    let text = read(&path);
    assert_untouched(&text, "set_model");
    assert!(
        text.contains("model = \"deepseek-reasoner\"      # model comment"),
        "the replaced line keeps its comment:\n{text}"
    );
    // The legacy profile's model is a different line and stays as it was.
    assert!(text.contains("model = \"old-router\""), "{text}");

    let cfg = AivoraConfig::load_from(&dir).unwrap();
    let deepseek = &cfg.providers["deepseek"];
    assert_eq!(deepseek.model, "deepseek-reasoner");
    assert_eq!(deepseek.context_limit, Some(131_072));
    assert_eq!(cfg.provider.as_ref().unwrap().model, "old-router");

    // The legacy table answers to "default", which is the id models() gives it.
    set_model(&path, DEFAULT_PROFILE_ID, "new-router").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.provider.as_ref().unwrap().model, "new-router");

    // An id nobody configured is refused, and the message says what is there.
    let before = read(&path);
    let err = set_model(&path, "nope", "x").unwrap_err().to_string();
    assert!(err.contains("\"nope\""), "{err}");
    assert!(err.contains("deepseek"), "{err}");
    assert_eq!(read(&path), before, "a refused id wrote the file");

    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------- context window

#[test]
fn set_context_window_writes_then_removes_the_key() {
    let dir = temp_dir("set-window");
    let path = write_config(&dir, FULL);

    set_context_window(&path, "deepseek", Some(200_000)).unwrap();
    let text = read(&path);
    assert_untouched(&text, "set_context_window");
    assert!(text.contains("context_limit = 200000"), "{text}");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["deepseek"].context_limit, Some(200_000));

    // A window on a profile that had none: the key is created inside its table.
    set_context_window(&path, DEFAULT_PROFILE_ID, Some(64_000)).unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.provider.as_ref().unwrap().context_limit, Some(64_000));
    let text = read(&path);
    let legacy_start = text.find("[provider]").unwrap();
    let legacy_end = text.find("[providers.deepseek]").unwrap();
    assert!(
        text[legacy_start..legacy_end].contains("context_limit = 64000"),
        "the new key landed in the wrong table:\n{text}"
    );

    // None removes it: the key is gone from that table and nowhere else.
    set_context_window(&path, "deepseek", None).unwrap();
    let text = read(&path);
    assert_untouched(&text, "removing a window");
    let deepseek_start = text.find("[providers.deepseek]").unwrap();
    let deepseek_end = text.find("[permissions]").unwrap();
    assert!(
        !text[deepseek_start..deepseek_end].contains("context_limit"),
        "the key is still there:\n{text}"
    );
    assert!(
        text[text.find("[provider]").unwrap()..text.find("[providers.deepseek]").unwrap()]
            .contains("context_limit"),
        "removing one profile's window removed the other's:\n{text}"
    );
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["deepseek"].context_limit, None);
    assert_eq!(cfg.provider.as_ref().unwrap().context_limit, Some(64_000));

    // Removing an absent key is not an error: pressing "reset" twice is fine.
    set_context_window(&path, "deepseek", None).unwrap();

    // A window the loader would refuse is refused before the file is written.
    let before = read(&path);
    assert!(set_context_window(&path, "deepseek", Some(100)).is_err());
    assert_eq!(read(&path), before, "a refused value wrote the file");

    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------ reasoning effort

#[test]
fn set_reasoning_effort_writes_then_removes_the_key() {
    let dir = temp_dir("set-effort");
    let path = write_config(&dir, FULL);

    set_reasoning_effort(&path, "deepseek", "high").unwrap();
    let text = read(&path);
    assert_untouched(&text, "set_reasoning_effort");
    assert!(text.contains("reasoning_effort = \"high\""), "{text}");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["deepseek"].reasoning_effort, "high");
    assert_eq!(cfg.models()[0].thinking, "high");

    // "" removes the key, so the request sends no thinking field at all.
    set_reasoning_effort(&path, "deepseek", "").unwrap();
    let text = read(&path);
    assert_untouched(&text, "clearing the effort");
    assert!(
        !text.contains("reasoning_effort"),
        "the key outlived an empty effort:\n{text}"
    );
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["deepseek"].reasoning_effort, "");
    assert_eq!(cfg.models()[0].thinking, "");

    // Round trip: it comes back.
    set_reasoning_effort(&path, "deepseek", "low").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["deepseek"].reasoning_effort, "low");

    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------ add_profile

fn local_profile() -> ProviderProfile {
    ProviderProfile {
        id: String::new(),
        base_url: "http://localhost:1234/v1".to_string(),
        api_key_env: String::new(),
        api_key: String::new(),
        model: "local-model".to_string(),
        context_limit: Some(32_000),
        referer: String::new(),
        title: String::new(),
        reasoning_effort: String::new(),
    }
}

#[test]
fn add_profile_creates_the_table_and_refuses_a_second_one() {
    let dir = temp_dir("add-profile");
    let path = write_config(&dir, FULL);

    add_profile(&path, "local", &local_profile()).unwrap();
    let text = read(&path);
    assert_untouched(&text, "add_profile");
    assert!(text.contains("[providers.local]"), "{text}");

    let cfg = AivoraConfig::load_from(&dir).unwrap();
    let local = &cfg.providers["local"];
    assert_eq!(local.base_url, "http://localhost:1234/v1");
    assert_eq!(local.model, "local-model");
    assert_eq!(local.context_limit, Some(32_000));
    assert_eq!(local.api_key_env, "", "an empty api_key_env is written");
    assert_eq!(local.id, "local", "the loader fills the id from the key");
    // The rows grew by exactly one, and everything else still lists as before.
    assert_eq!(
        cfg.models()
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        vec!["deepseek", "local"]
    );
    assert_eq!(cfg.provider.as_ref().unwrap().model, "old-router");
    assert_eq!(cfg.providers["deepseek"].model, "deepseek-chat");

    // The same id again is refused rather than overwriting a live profile.
    let err = add_profile(&path, "local", &local_profile())
        .unwrap_err()
        .to_string();
    assert!(err.contains("already exists"), "{err}");
    assert!(err.contains("local"), "{err}");
    let after = read(&path);
    assert_eq!(
        after.matches("[providers.local]").count(),
        1,
        "the refused add changed the file:\n{after}"
    );

    // A file that does not exist yet is created with just this profile.
    let fresh = dir.join("fresh.toml");
    add_profile(&fresh, "only", &local_profile()).unwrap();
    let created = read(&fresh);
    assert!(created.contains("[providers.only]"), "{created}");
    let text = created.parse::<toml::Value>().unwrap();
    assert_eq!(
        text["providers"]["only"]["base_url"].as_str(),
        Some("http://localhost:1234/v1")
    );

    // A profile with no id is refused: the id is the name --provider selects.
    assert!(add_profile(&fresh, "  ", &local_profile()).is_err());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn editing_a_file_that_is_not_there_is_an_error_not_a_new_file() {
    let dir = temp_dir("missing");
    let path = dir.join("nothing.toml");

    let err = set_model(&path, "default", "x").unwrap_err().to_string();
    assert!(err.contains("nothing.toml"), "{err}");
    assert!(!path.exists(), "a failed edit created a file");

    let _ = std::fs::remove_dir_all(&dir);
}
