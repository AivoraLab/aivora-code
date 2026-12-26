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

/// The row the panel draws for `id`: a listing is a set of rows, and a test that
/// means one of them says which.
fn row_of(cfg: &AivoraConfig, id: &str) -> ModelEntry {
    cfg.models()
        .into_iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("{id} is not listed: {:?}", cfg.models()))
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

/// The parts of `FULL` that are not a profile body: the comments above the
/// profile tables, the cap, the permissions tree and the table this crate knows
/// nothing about.
fn assert_file_kept(text: &str, what: &str) {
    for kept in [
        "# top comment: the file the user wrote",
        "max_rounds = 3     # a cap, not a default",
        "# legacy profile, kept for the router",
        "[permissions]",
        "\"bash(git status*)\" = \"allow\"",
        "# a table this crate knows nothing about",
        "[aivora_extras]",
        "note = \"keep me\"",
    ] {
        assert!(text.contains(kept), "{what} lost {kept:?}:\n{text}",);
    }
}

/// The parts of `FULL` that belong to no profile table: the file around the
/// profiles, and the legacy `[provider]` body an edit of a named profile leaves
/// alone.
fn assert_rest_kept(text: &str, what: &str) {
    assert_file_kept(text, what);
    for kept in [
        "[provider]\n",
        "base_url = \"https://router.example/v1\"",
        "model = \"old-router\"",
        "api_key_env = \"AIVORA_API_KEY\"",
    ] {
        assert!(text.contains(kept), "{what} lost {kept:?}:\n{text}",);
    }
}

/// The parts of `FULL` an edit must never touch, the comment above the edited
/// profile included.
fn assert_untouched(text: &str, what: &str) {
    assert_rest_kept(text, what);
    assert!(
        text.contains("# the one with an explicit window"),
        "{what} lost the comment above the edited profile:\n{text}"
    );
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

    // A fraction needs its suffix, and with one it is read exactly: the suffix
    // is what makes "half of a million" a statement worth writing down.
    assert_eq!(parse_context_window("1.5m").unwrap(), Some(1_500_000));
    assert_eq!(parse_context_window("1.5M").unwrap(), Some(1_500_000));

    for bad in ["0", "0k", "abc", "128kk", "-5", "1.5", "12 8", "k"] {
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
            output: None,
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
    // The row by its id: `FULL` also holds the legacy table, which now lists
    // first because it is what a run with no `--provider` selects.
    assert_eq!(row_of(&cfg, "deepseek").thinking, "high");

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
    assert_eq!(row_of(&cfg, "deepseek").thinking, "");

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
        max_output_tokens: None,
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
        // The legacy table of `FULL` comes first: it is the profile a run with no
        // `--provider` selects, so the panel lists it beside the named ones.
        vec![DEFAULT_PROFILE_ID, "deepseek", "local"]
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

// --------------------------------------------------------- update_profile

/// The profile `[providers.deepseek]` becomes in the update tests: a different
/// endpoint, a different model, attribution headers, and no window at all.
fn edited_profile() -> ProviderProfile {
    ProviderProfile {
        id: "deepseek".to_string(),
        base_url: "https://api.deepseek.com/beta".to_string(),
        api_key_env: "DEEPSEEK_KEY".to_string(),
        api_key: String::new(),
        model: "deepseek-reasoner".to_string(),
        context_limit: None,
        max_output_tokens: None,
        referer: "https://example.invalid/aivora".to_string(),
        title: "aivora".to_string(),
        reasoning_effort: "high".to_string(),
    }
}

#[test]
fn update_profile_rewrites_the_fields_and_drops_the_cleared_one() {
    let dir = temp_dir("update-profile");
    let path = write_config(&dir, FULL);

    update_profile(&path, "deepseek", &edited_profile()).unwrap();

    let text = read(&path);
    assert_untouched(&text, "update_profile");
    let start = text.find("[providers.deepseek]").unwrap();
    let end = text.find("[permissions]").unwrap();
    let table = &text[start..end];
    assert!(
        table.contains("base_url = \"https://api.deepseek.com/beta\""),
        "the endpoint was not replaced:\n{text}"
    );
    assert!(
        table.contains("model = \"deepseek-reasoner\"      # model comment"),
        "the replaced model lost its comment:\n{text}"
    );
    // A field the new profile leaves empty loses its key.
    assert!(
        !table.contains("context_limit"),
        "the cleared window is still there:\n{text}"
    );
    for written in [
        "api_key_env = \"DEEPSEEK_KEY\"",
        "referer = \"https://example.invalid/aivora\"",
        "title = \"aivora\"",
        "reasoning_effort = \"high\"",
    ] {
        assert!(table.contains(written), "{written} missing:\n{text}");
    }
    // An empty `api_key` writes nothing: there is no key it could stand for.
    assert!(!text.contains("api_key ="), "{text}");

    let cfg = AivoraConfig::load_from(&dir).unwrap();
    let profile = &cfg.providers["deepseek"];
    assert_eq!(profile.base_url, "https://api.deepseek.com/beta");
    assert_eq!(profile.api_key_env, "DEEPSEEK_KEY");
    assert_eq!(profile.api_key, "");
    assert_eq!(profile.model, "deepseek-reasoner");
    assert_eq!(profile.context_limit, None, "the window is gone");
    assert_eq!(profile.referer, "https://example.invalid/aivora");
    assert_eq!(profile.title, "aivora");
    assert_eq!(profile.reasoning_effort, "high");
    // The other profile of the file is untouched.
    assert_eq!(cfg.provider.as_ref().unwrap().model, "old-router");
    assert_eq!(
        cfg.models()
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>(),
        vec![DEFAULT_PROFILE_ID, "deepseek"],
    );

    // The legacy table answers to "default": an edit of it goes into
    // `[provider]`, not into a `[providers.default]` the user never wrote.
    let mut legacy = edited_profile();
    legacy.id = DEFAULT_PROFILE_ID.to_string();
    legacy.base_url = "https://router.example/v1".to_string();
    legacy.model = "new-router".to_string();
    update_profile(&path, DEFAULT_PROFILE_ID, &legacy).unwrap();
    let text = read(&path);
    assert_file_kept(&text, "updating the legacy profile");
    assert!(!text.contains("[providers.default]"), "{text}");
    let legacy_start = text.find("[provider]").unwrap();
    let legacy_end = text.find("[providers.deepseek]").unwrap();
    assert!(
        text[legacy_start..legacy_end].contains("model = \"new-router\""),
        "the edit landed outside [provider]:\n{text}"
    );
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.provider.as_ref().unwrap().model, "new-router");
    assert_eq!(cfg.providers["deepseek"].model, "deepseek-reasoner");

    // An id nobody configured is refused, and the message says what is there.
    let before = read(&path);
    let err = update_profile(&path, "nope", &edited_profile())
        .unwrap_err()
        .to_string();
    assert!(err.contains("\"nope\""), "{err}");
    assert!(err.contains("deepseek"), "{err}");
    assert_eq!(read(&path), before, "a refused id wrote the file");

    // A window the loader would refuse is refused before the file is written.
    let mut small = edited_profile();
    small.context_limit = Some(100);
    let err = update_profile(&path, "deepseek", &small)
        .unwrap_err()
        .to_string();
    assert!(err.contains(&MIN_CONTEXT_LIMIT.to_string()), "{err}");
    assert_eq!(read(&path), before, "a refused window wrote the file");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn update_profile_moves_the_table_when_the_id_changes() {
    let dir = temp_dir("rename-profile");
    let path = write_config(&dir, FULL);

    let mut profile = edited_profile();
    profile.id = "deepseek-v2".to_string();
    profile.context_limit = Some(64_000);
    update_profile(&path, "deepseek", &profile).unwrap();

    let text = read(&path);
    assert!(!text.contains("[providers.deepseek]"), "{text}");
    assert_eq!(
        text.matches("[providers.deepseek-v2]").count(),
        1,
        "the profile is in the file exactly once:\n{text}"
    );
    // It kept its place between the legacy profile and `[permissions]`, and the
    // comment above its header came with it.
    assert!(
        text.contains("# the one with an explicit window\n[providers.deepseek-v2]"),
        "the renamed table lost its comment:\n{text}"
    );
    let renamed = text.find("[providers.deepseek-v2]").unwrap();
    assert!(
        text.find("[provider]\n").unwrap() < renamed
            && renamed < text.find("[permissions]").unwrap(),
        "the renamed table moved out of its place:\n{text}"
    );
    assert_rest_kept(&text, "a rename");

    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert!(
        !cfg.providers.contains_key("deepseek"),
        "the old id is gone"
    );
    let moved = &cfg.providers["deepseek-v2"];
    assert_eq!(
        moved.id, "deepseek-v2",
        "the loader fills the id from the key"
    );
    assert_eq!(moved.base_url, "https://api.deepseek.com/beta");
    assert_eq!(moved.model, "deepseek-reasoner");
    assert_eq!(moved.context_limit, Some(64_000));
    assert_eq!(cfg.providers.len(), 1);
    assert_eq!(cfg.provider.as_ref().unwrap().model, "old-router");

    // Renaming onto an id the file already uses is refused: two profiles under
    // one name would lose one of them. "default" is the legacy table's id.
    let mut clash = profile.clone();
    clash.id = DEFAULT_PROFILE_ID.to_string();
    let before = read(&path);
    let err = update_profile(&path, "deepseek-v2", &clash)
        .unwrap_err()
        .to_string();
    assert!(err.contains("deepseek-v2"), "{err}");
    assert!(err.contains(DEFAULT_PROFILE_ID), "{err}");
    assert_eq!(read(&path), before, "a refused rename wrote the file");

    // Saving under the id the profile already has is an edit, not a rename.
    let mut same = profile.clone();
    same.model = "deepseek-chat".to_string();
    update_profile(&path, "deepseek-v2", &same).unwrap();
    let text = read(&path);
    assert_eq!(text.matches("[providers.deepseek-v2]").count(), 1, "{text}");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers.len(), 1);
    assert_eq!(cfg.providers["deepseek-v2"].model, "deepseek-chat");

    // A named profile can be moved onto the legacy name, which is a table of its
    // own: `[provider]` then holds what `[providers.deepseek-v2]` held, and the
    // key it came from is gone.
    remove_profile(&path, DEFAULT_PROFILE_ID).unwrap();
    let mut legacy = same.clone();
    legacy.id = DEFAULT_PROFILE_ID.to_string();
    update_profile(&path, "deepseek-v2", &legacy).unwrap();
    let text = read(&path);
    assert!(!text.contains("deepseek-v2"), "{text}");
    assert!(text.contains("[provider]\n"), "{text}");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert!(cfg.providers.is_empty(), "{:?}", cfg.providers.keys());
    assert_eq!(cfg.provider.as_ref().unwrap().model, "deepseek-chat");

    let _ = std::fs::remove_dir_all(&dir);
}

/// The file may spell `providers` on one line instead of a section per profile.
/// An edit writes it back the way it found it rather than turning the user's
/// one-liner into a section.
#[test]
fn whole_profile_writes_keep_the_inline_spelling() {
    let dir = temp_dir("inline-profiles");
    let path = write_config(
        &dir,
        r#"providers = { local = { base_url = "http://localhost:1234/v1", model = "small" }, cloud = { base_url = "https://cloud.example/v1", model = "big" } }
max_rounds = 2
"#,
    );

    let mut profile = local_profile();
    profile.base_url = "http://localhost:2345/v1".to_string();
    profile.model = "smaller".to_string();
    update_profile(&path, "local", &profile).unwrap();

    let text = read(&path);
    assert!(text.contains("http://localhost:2345/v1"), "{text}");
    assert_eq!(text.matches("providers =").count(), 1, "{text}");
    assert!(!text.contains("[providers.local]"), "{text}");
    assert!(
        text.contains("https://cloud.example/v1"),
        "the other profile was lost:
{text}"
    );
    assert!(text.contains("max_rounds = 2"), "{text}");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["local"].model, "smaller");
    assert_eq!(cfg.providers["cloud"].model, "big");

    // A rename inside the inline table moves the entry, not the line.
    let mut renamed = profile.clone();
    renamed.id = "box".to_string();
    update_profile(&path, "local", &renamed).unwrap();
    let text = read(&path);
    assert!(!text.contains("local = "), "{text}");
    assert_eq!(text.matches("providers =").count(), 1, "{text}");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers.len(), 2, "{:?}", cfg.providers.keys());
    assert_eq!(cfg.providers["box"].model, "smaller");

    remove_profile(&path, "cloud").unwrap();
    let text = read(&path);
    assert!(!text.contains("cloud"), "{text}");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers.len(), 1);
    assert_eq!(cfg.providers["box"].model, "smaller");

    let _ = std::fs::remove_dir_all(&dir);
}

// --------------------------------------------------------- remove_profile

#[test]
fn remove_profile_deletes_one_table_and_leaves_the_rest() {
    let dir = temp_dir("remove-profile");
    let path = write_config(&dir, FULL);

    remove_profile(&path, "deepseek").unwrap();

    let text = read(&path);
    assert_rest_kept(&text, "remove_profile");
    assert!(!text.contains("deepseek"), "the profile is gone:\n{text}");
    // The last named profile took the `providers` table with it: no header with
    // nothing under it, no `[providers.…]` stub.
    assert!(
        !text.contains("providers"),
        "an empty table was left:\n{text}"
    );
    // The file is still TOML, not just something this crate can read.
    let parsed = text.parse::<toml::Value>().unwrap();
    assert!(parsed.get("providers").is_none());

    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert!(cfg.providers.is_empty());
    assert_eq!(cfg.provider.as_ref().unwrap().model, "old-router");
    assert_eq!(
        cfg.provider.as_ref().unwrap().base_url,
        "https://router.example/v1"
    );
    assert_eq!(cfg.max_rounds, Some(3));
    assert_eq!(cfg.permissions.mode.as_deref(), Some("ask"));

    // An id the file does not hold is refused, and nothing is written.
    let before = read(&path);
    let err = remove_profile(&path, "nope").unwrap_err().to_string();
    assert!(err.contains("\"nope\""), "{err}");
    assert!(
        err.contains(DEFAULT_PROFILE_ID),
        "the message lists what is there: {err}"
    );
    assert_eq!(read(&path), before, "a refused id wrote the file");

    // The legacy table answers to the id models() gives it.
    remove_profile(&path, DEFAULT_PROFILE_ID).unwrap();
    let text = read(&path);
    assert!(!text.contains("[provider]"), "{text}");
    assert!(
        text.contains("[permissions]") && text.contains("note = \"keep me\""),
        "removing a profile took another table with it:\n{text}"
    );
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert!(cfg.provider.is_none());
    assert!(cfg.providers.is_empty());
    assert!(cfg.models().is_empty(), "{:?}", cfg.models());

    // Gone is gone: a second removal is an error, not a quiet success.
    assert!(remove_profile(&path, DEFAULT_PROFILE_ID).is_err());

    // One profile of several is removed without touching its neighbours.
    let path = write_config(
        &dir,
        r#"[providers.alpha]
base_url = "https://alpha.example/v1"
model = "alpha-1"

# keep this one
[providers.zeta]
base_url = "https://zeta.example/v1"
model = "zeta-1"
"#,
    );
    remove_profile(&path, "alpha").unwrap();
    let text = read(&path);
    assert!(!text.contains("alpha"), "{text}");
    assert!(text.contains("[providers.zeta]"), "{text}");
    assert!(text.contains("# keep this one"), "{text}");
    assert_eq!(text.matches("providers").count(), 1, "{text}");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers.len(), 1);
    assert_eq!(cfg.providers["zeta"].model, "zeta-1");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn editing_a_file_that_is_not_there_is_an_error_not_a_new_file() {
    let dir = temp_dir("missing");
    let path = dir.join("nothing.toml");

    let err = set_model(&path, "default", "x").unwrap_err().to_string();
    assert!(err.contains("nothing.toml"), "{err}");
    assert!(!path.exists(), "a failed edit created a file");

    // The same for the two whole-profile writes: a profile cannot be updated or
    // removed in a file the config does not have.
    assert!(update_profile(&path, "default", &edited_profile()).is_err());
    assert!(remove_profile(&path, "default").is_err());
    assert!(!path.exists(), "a failed profile write created a file");

    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------- api_key_env on the way to the file

/// A pasted key in `api_key_env` is what the loader refuses, whole-file: the field
/// names the environment variable a key is read from, and a value that cannot be a
/// name there makes every profile in the file unreadable at the next start-up. The
/// write layer asks the same rule first, so no path — the panel's form, the wizard,
/// a caller of this crate — can produce such a file.
#[test]
fn a_profile_is_not_written_with_an_api_key_env_that_cannot_be_a_name() {
    let dir = temp_dir("api-key-env");
    let path = write_config(&dir, FULL);
    let before = read(&path);

    let mut pasted = local_profile();
    pasted.api_key_env = "sk-abc123".to_string();
    let err = add_profile(&path, "pasted", &pasted)
        .unwrap_err()
        .to_string();
    assert!(err.contains("pasted"), "the profile is named: {err}");
    assert!(err.contains("api_key"), "the field to use is named: {err}");
    assert!(
        !err.contains("sk-abc123"),
        "the refusal repeated the value, which is the secret: {err}"
    );
    assert_eq!(read(&path), before, "a refused add wrote the file");

    // The same on an edit: the whole table is written back, so a value the loader
    // refuses is refused before anything is written.
    let mut garbled = edited_profile();
    garbled.api_key_env = "MY KEY".to_string();
    let err = update_profile(&path, "deepseek", &garbled)
        .unwrap_err()
        .to_string();
    assert!(err.contains("deepseek"), "{err}");
    assert_eq!(read(&path), before, "a refused edit wrote the file");

    // A name a shell could set, and the empty name an endpoint that needs no key
    // asks for, are both written — and the file still loads, which is the point.
    let mut named = local_profile();
    named.api_key_env = "MY_KEY".to_string();
    add_profile(&path, "named", &named).unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["named"].api_key_env, "MY_KEY");

    let mut keyless = local_profile();
    keyless.api_key_env = String::new();
    keyless.base_url = "http://localhost:1234/v1".to_string();
    add_profile(&path, "offline", &keyless).unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["offline"].api_key_env, "");
}

/// The rule the loader and the writers share, asked directly: this is the one
/// answer both use, and a second copy of it is a second answer.
#[test]
fn the_api_key_env_rule_is_the_loaders_own() {
    for good in ["", "AIVORA_API_KEY", "MY_KEY", "_private", "key2"] {
        assert!(is_api_key_env_name(good), "{good:?} is a name");
    }
    for bad in ["sk-abc123", "2keys", "my key", "my-key", "ключ", "a.b"] {
        assert!(!is_api_key_env_name(bad), "{bad:?} is not a name");
    }
    // A name is a word a person types, and the loader draws the line at 64.
    assert!(is_api_key_env_name(&"K".repeat(64)));
    assert!(!is_api_key_env_name(&"K".repeat(65)));
}

// --------------------------------------------------- what a write lands on

/// A config reached through a symlink belongs to the file at the end of the
/// link, not to the link: an edit has to leave the link alone and change what it
/// names. The write ends in a rename, and a rename replaces whatever path it is
/// handed, so the link is the one path it must never be handed — the link would
/// become a regular file holding the new text, the file it named would keep the
/// old text, and a reader who keeps this config in a dotfiles repository would be
/// left with a copy that quietly stopped matching the repository.
///
/// Unix only: making a symlink on the other platform needs a privilege the test
/// runner may not hold, so the test would be refused there rather than passing.
#[cfg(unix)]
#[test]
fn an_edit_of_a_symlinked_config_keeps_the_link_and_writes_the_file() {
    let dir = temp_dir("symlink");
    let real = write_config(&dir, FULL);
    let link = dir.join("linked.toml");
    std::os::unix::fs::symlink(&real, &link).unwrap();

    set_model(&link, "deepseek", "deepseek-reasoner").unwrap();

    // The link is still a link, and still the one the reader wrote.
    let link_meta = std::fs::symlink_metadata(&link).unwrap();
    assert!(
        link_meta.file_type().is_symlink(),
        "the write replaced the link with a regular file"
    );
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        real,
        "the link points somewhere else now"
    );

    // The edit is in the file the link names, which is where a reader of the
    // config — the loader included — goes looking for it.
    let text = read(&real);
    assert!(
        text.contains("model = \"deepseek-reasoner\""),
        "the edit never reached the file the link names:\n{text}"
    );
    assert_untouched(&text, "an edit through a symlink");
    assert_eq!(read(&link), text, "the link and its file disagree");
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["deepseek"].model, "deepseek-reasoner");

    // The temporary the write went through was made beside the file it named and
    // renamed onto it, so the directory holds the config and the link, nothing
    // else.
    let mut left: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    left.sort();
    assert_eq!(
        left,
        vec!["aivora.toml".to_string(), "linked.toml".to_string()],
        "{left:?}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// The mode a reader put on the config survives an edit of its contents. `0600`
/// is the mode that makes the point: the file states an endpoint and the name of
/// the variable the key lives in, which is why a reader narrows it in the first
/// place, and a temporary file's `0644` — what the umask allows a new file —
/// becoming the config's mode after the rename would hand both to every user on
/// the machine. The file a write creates is held to the same rule, because the
/// first write of a fresh install is exactly the write with no mode to copy.
///
/// Unix only: a file mode is a Unix idea, and the assertion is a permission mask.
#[cfg(unix)]
#[test]
fn a_write_keeps_the_mode_the_config_had() {
    use std::os::unix::fs::PermissionsExt;

    let dir = temp_dir("mode");
    let path = write_config(&dir, FULL);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

    set_model(&path, "deepseek", "deepseek-reasoner").unwrap();

    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o600,
        "the write widened the config to {mode:o}, and the endpoint and the key \
         variable's name with it"
    );
    // The text still arrived: keeping the mode is not keeping the old file.
    let text = read(&path);
    assert!(text.contains("model = \"deepseek-reasoner\""), "{text}");

    // A config the write creates joins the world at 0600, not at the 0644 the
    // umask would give it.
    let fresh = dir.join("fresh.toml");
    add_profile(&fresh, "local", &local_profile()).unwrap();
    let mode = std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o600,
        "a new config was created {mode:o} instead of 0600"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------- token counts: in and out

/// Every shape the two fields are typed in, read by the one shared parser: the
/// context window and the output cap must not disagree about what "20k" means.
#[test]
fn parse_token_count_is_the_one_shape_both_fields_are_typed_in() {
    for (typed, tokens) in [
        ("8192", 8_192u32),
        ("300k", 300_000),
        ("20k", 20_000),
        ("1m", 1_000_000),
        ("1.5m", 1_500_000),
        ("1.5M", 1_500_000),
        ("  300K  ", 300_000),
        ("20K", 20_000),
        ("512", 512),
        ("4.29m", 4_290_000),
    ] {
        assert_eq!(
            parse_token_count(typed).unwrap(),
            Some(tokens),
            "{typed:?} is {tokens}"
        );
        // The same text, through the two field parsers: the floor of the window
        // is the only rule that separates them.
        if tokens >= MIN_CONTEXT_LIMIT {
            assert_eq!(
                parse_context_window(typed).unwrap(),
                Some(tokens),
                "the window reads {typed:?} the same way"
            );
        }
        assert_eq!(
            parse_output_tokens(typed).unwrap(),
            Some(tokens),
            "the cap reads {typed:?} the same way"
        );
    }

    // Emptied field: the default, in both fields, and not a zero.
    for empty in ["", "   ", "\t\n"] {
        assert_eq!(parse_token_count(empty).unwrap(), None, "{empty:?}");
        assert_eq!(parse_output_tokens(empty).unwrap(), None, "{empty:?}");
        assert_eq!(parse_context_window(empty).unwrap(), None, "{empty:?}");
    }
}

/// What both fields refuse, and that the refusal names the value typed: a
/// mistyped count is the one mistake the panel has to be able to explain.
#[test]
fn token_counts_refuse_a_zero_an_overflow_and_a_word() {
    let refused = [
        ("0", "zero"),
        ("0k", "zero"),
        ("0m", "zero"),
        ("999999999999", "the overflow of a u32"),
        ("99999999999999999999999", "the overflow of every count"),
        ("abc", "a word"),
        ("k", "a suffix with no count"),
        ("m", "a suffix with no count"),
        ("-5", "a sign"),
        ("1.5", "a fraction with no suffix"),
        ("1,5m", "a comma for the point"),
        ("1.0005k", "a fraction of a token"),
        ("128kk", "two suffixes"),
        ("12 8", "a space inside the count"),
        ("1.m", "a point with no decimals"),
    ];
    for (typed, what) in refused {
        for (field, parsed) in [
            ("count", parse_token_count(typed)),
            ("out", parse_output_tokens(typed)),
        ] {
            let err = parsed
                .expect_err(&format!("{field}: {typed:?} ({what}) must be refused"))
                .to_string();
            assert!(
                err.contains(&format!("{typed:?}")),
                "{field}: the message must repeat what was typed: {err}"
            );
        }
    }

    // The messages say what is accepted, and a zero says it is a zero rather
    // than calling it a word.
    let zero = parse_output_tokens("0").unwrap_err().to_string();
    assert!(zero.contains("0 tokens"), "{zero}");
    let word = parse_output_tokens("abc").unwrap_err().to_string();
    assert!(word.contains("k or m"), "{word}");
    let signed = parse_context_window("-5").unwrap_err().to_string();
    assert!(signed.contains("k or m"), "{signed}");
}

/// The answer cap has no floor. A window below the compaction floor is a broken
/// run; 512 tokens of answer is a short reply somebody asked for, and refusing it
/// would be this crate arguing with a number the endpoint accepts.
#[test]
fn parse_output_tokens_has_no_floor_the_window_has() {
    assert_eq!(parse_output_tokens("512").unwrap(), Some(512));
    assert_eq!(parse_output_tokens("4095").unwrap(), Some(4_095));
    assert_eq!(parse_output_tokens("4096").unwrap(), Some(4_096));
    // The same two counts, read as a window: the floor is the window's alone.
    assert!(
        parse_context_window("512").is_err(),
        "a 512-token window is below the floor the loader enforces"
    );
    assert_eq!(parse_context_window("4096").unwrap(), Some(4_096));
}

/// The parts of the fixture below that belong to no profile: the file around the
/// profiles, and the legacy `[provider]` body an edit of a named profile leaves
/// alone. Not [`assert_untouched`], which is about [`FULL`].
fn assert_cap_file_kept(text: &str, what: &str) {
    for kept in [
        "# the file the user wrote",
        "max_rounds = 3     # a cap, not a default",
        "[provider]",
        "base_url = \"https://router.example/v1\"",
        "model = \"old-router\"",
        "# a table this crate knows nothing about",
        "note = \"keep me\"",
    ] {
        assert!(
            text.contains(kept),
            "{what} lost {kept:?}:
{text}"
        );
    }
}

/// A config with a cap in it: written by `add_profile`, read back, and taken away
/// again by an `update_profile` that states none — with the comment on the line
/// above and the tables around it left exactly where they were.
#[test]
fn max_output_tokens_is_written_read_and_removed() {
    let dir = temp_dir("max-output");
    let path = write_config(
        &dir,
        r#"# the file the user wrote
max_rounds = 3     # a cap, not a default

[provider]
base_url = "https://router.example/v1"
model = "old-router"

# a table this crate knows nothing about
[aivora_extras]
note = "keep me"
"#,
    );

    // Written: the key appears on the profile that states it, and nowhere else.
    let mut profile = local_profile();
    profile.max_output_tokens = Some(20_000);
    add_profile(&path, "local", &profile).unwrap();

    let text = read(&path);
    assert_cap_file_kept(&text, "adding a profile with a cap");
    assert!(
        text.contains("max_output_tokens = 20000"),
        "the cap was not written:\n{text}"
    );
    assert_eq!(
        text.matches("max_output_tokens").count(),
        1,
        "only the profile that states a cap may carry the key:\n{text}"
    );

    // Read back: the number in the file, the same number in the profile, and one
    // row of the panel listing that says so.
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["local"].max_output_tokens, Some(20_000));
    assert_eq!(
        cfg.provider.as_ref().unwrap().max_output_tokens,
        None,
        "a profile that states no cap holds none"
    );
    assert_eq!(row_of(&cfg, "local").output, Some(20_000));
    assert_eq!(row_of(&cfg, DEFAULT_PROFILE_ID).output, None);

    // Taken away: a profile with `None` loses the key, and the file keeps its
    // comments, its cap and its unknown table.
    let mut cleared = local_profile();
    cleared.max_output_tokens = None;
    update_profile(&path, "local", &cleared).unwrap();
    let text = read(&path);
    assert_cap_file_kept(&text, "updating a profile back to no cap");
    assert!(
        !text.contains("max_output_tokens"),
        "the removed cap is still there:\n{text}"
    );
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.providers["local"].max_output_tokens, None);

    // The one-key writer both ways, which is what the panel's field uses.
    set_max_output_tokens(&path, "local", Some(8_192)).unwrap();
    assert_eq!(
        AivoraConfig::load_from(&dir).unwrap().providers["local"].max_output_tokens,
        Some(8_192)
    );
    set_max_output_tokens(&path, "local", None).unwrap();
    let text = read(&path);
    assert!(!text.contains("max_output_tokens"), "{text}");
    assert_cap_file_kept(&text, "clearing the cap key");

    // A zero is refused before it reaches the file, by both writers.
    let before = read(&path);
    let err = set_max_output_tokens(&path, "local", Some(0))
        .unwrap_err()
        .to_string();
    assert!(err.contains("0"), "{err}");
    let mut zero = local_profile();
    zero.max_output_tokens = Some(0);
    let err = update_profile(&path, "local", &zero)
        .unwrap_err()
        .to_string();
    assert!(err.contains("max_output_tokens = 0"), "{err}");
    assert_eq!(read(&path), before, "a refused cap wrote the file");

    let _ = std::fs::remove_dir_all(&dir);
}
