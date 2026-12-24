//! The `/skills` panel's data layer: the `disabled_skills` list as the config
//! holds it, the one-key edit that adds and removes a name from it, and the two
//! readings the panel draws — which skills are on, and what each one costs.
//!
//! Everything here goes through the crate's public API, because the panel is a
//! different crate: a helper that only works inside `aivora_config` would be a
//! panel that cannot be written.

use aivora_config::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-skills-panel-{}-{}-{}",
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

fn skill(name: &str, description: &str, path: PathBuf) -> Skill {
    Skill {
        name: name.to_string(),
        description: description.to_string(),
        path,
        disable_model_invocation: false,
    }
}

/// A config with the list already written, comments, a legacy profile and a
/// table this crate has never heard of — everything an edit must leave alone.
const FULL: &str = r#"# top comment: the file the user wrote
max_rounds = 3     # a cap, not a default
toolset = "core"

disabled_skills = ["commit"]   # off on purpose

# legacy profile, kept for the router
[provider]
base_url = "https://router.example/v1"
api_key_env = "AIVORA_API_KEY"

# a table this crate knows nothing about
[aivora_extras]
note = "keep me"
"#;

/// The parts of [`FULL`] an edit of another key must never touch. The comment
/// directly above `disabled_skills` is not here: it is that key's own decor, and
/// toml_edit takes it out with the key on the one edit that removes the key.
fn assert_untouched(text: &str, what: &str) {
    for kept in [
        "# top comment: the file the user wrote",
        "max_rounds = 3     # a cap, not a default",
        "toolset = \"core\"",
        "# legacy profile, kept for the router",
        "[provider]",
        "api_key_env = \"AIVORA_API_KEY\"",
        "# a table this crate knows nothing about",
        "[aivora_extras]",
        "note = \"keep me\"",
    ] {
        assert!(text.contains(kept), "{what} lost {kept:?}:\n{text}");
    }
}

// ------------------------------------------------------------- reading

#[test]
fn disabled_skills_is_read_from_the_config_and_defaults_to_empty() {
    let dir = temp_dir("read");
    write_config(&dir, FULL);
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.disabled_skills, vec!["commit".to_string()]);

    // No key at all is the documented default: nothing is switched off.
    let bare = temp_dir("read-bare");
    write_config(&bare, "max_rounds = 1\n");
    let cfg = AivoraConfig::load_from(&bare).unwrap();
    assert!(cfg.disabled_skills.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&bare);
}

// ------------------------------------------------------------- writing

#[test]
fn set_skill_enabled_adds_once_and_removes_by_name() {
    let dir = temp_dir("toggle");
    let path = write_config(&dir, FULL);

    // Off: appended to the list the file already has, and the element's own
    // trailing comment is not the new element's to take.
    set_skill_enabled(&path, "pdf", false).unwrap();
    let text = read(&path);
    assert!(
        text.contains(r#"disabled_skills = ["commit", "pdf"]   # off on purpose"#),
        "{text}"
    );
    assert_eq!(
        AivoraConfig::load_from(&dir).unwrap().disabled_skills,
        vec!["commit".to_string(), "pdf".to_string()]
    );

    // Off again: the name is already there, so it is not written twice.
    set_skill_enabled(&path, "pdf", false).unwrap();
    assert_eq!(read(&path), text, "a repeated switch off changed the file");
    assert_eq!(
        AivoraConfig::load_from(&dir).unwrap().disabled_skills.len(),
        2
    );

    // On: taken out, and the list keeps its order.
    set_skill_enabled(&path, "commit", true).unwrap();
    let text = read(&path);
    assert!(
        text.contains(r#"disabled_skills = ["pdf"]   # off on purpose"#),
        "{text}"
    );
    assert_eq!(
        AivoraConfig::load_from(&dir).unwrap().disabled_skills,
        vec!["pdf".to_string()]
    );

    // On again: nothing left to remove, nothing written.
    set_skill_enabled(&path, "archify", true).unwrap();
    assert_eq!(
        read(&path),
        text,
        "switching on an off-nothing wrote a file"
    );

    // The last name leaves, and the empty list goes with it.
    set_skill_enabled(&path, "pdf", true).unwrap();
    let text = read(&path);
    assert!(
        !text.contains("disabled_skills"),
        "an emptied list still has a key:\n{text}"
    );
    assert!(AivoraConfig::load_from(&dir)
        .unwrap()
        .disabled_skills
        .is_empty());
    assert_untouched(&text, "removing the last name");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn set_skill_enabled_creates_the_key_and_writes_nothing_otherwise() {
    let dir = temp_dir("create");
    let path = write_config(
        &dir,
        "# the project's own settings\nmax_rounds = 3     # a cap\n\n[aivora_extras]\n\
         note = \"keep me\"\n",
    );
    let before = read(&path);

    // Switching on a name that is not off needs no key and no write.
    set_skill_enabled(&path, "pdf", true).unwrap();
    assert_eq!(read(&path), before, "an on-switch with nothing to do wrote");

    set_skill_enabled(&path, "pdf", false).unwrap();
    let text = read(&path);
    assert!(
        text.contains(r#"disabled_skills = ["pdf"]"#),
        "the key is created when it is first needed:\n{text}"
    );
    // Created at the top level, so it reads as a setting of the file, and
    // every other key, comment and table is still where it was.
    let key = text.find("disabled_skills").unwrap();
    assert!(text.find("max_rounds").unwrap() < key, "{text}");
    assert!(key < text.find("[aivora_extras]").unwrap(), "{text}");
    for kept in [
        "# the project's own settings",
        "max_rounds = 3     # a cap",
        "[aivora_extras]",
        "note = \"keep me\"",
    ] {
        assert!(
            text.contains(kept),
            "creating the key lost {kept:?}:\n{text}"
        );
    }
    assert_eq!(
        AivoraConfig::load_from(&dir).unwrap().disabled_skills,
        vec!["pdf".to_string()]
    );

    // A config that does not exist yet is not created by asking for a listing.
    let missing = dir.join("absent.toml");
    set_skill_enabled(&missing, "pdf", true).unwrap();
    assert!(!missing.exists(), "an on-switch created a config file");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A list written one name per line keeps that shape: a new name starts its own
/// line, at the indentation its neighbours use, and the file still parses.
#[test]
fn set_skill_enabled_keeps_a_multiline_list_multiline() {
    let dir = temp_dir("multiline");
    let path = write_config(
        &dir,
        "disabled_skills = [\n    \"commit\",\n    \"pdf\",\n]\n",
    );

    set_skill_enabled(&path, "archify", false).unwrap();
    let text = read(&path);
    assert!(
        text.contains("disabled_skills = [\n    \"commit\",\n    \"pdf\",\n    \"archify\",\n]"),
        "a name was added to another name's line:\n{text}"
    );
    assert_eq!(
        AivoraConfig::load_from(&dir).unwrap().disabled_skills,
        vec![
            "commit".to_string(),
            "pdf".to_string(),
            "archify".to_string()
        ]
    );

    // Removing the first name leaves no stray space behind it.
    set_skill_enabled(&path, "commit", true).unwrap();
    let text = read(&path);
    assert!(
        text.contains("disabled_skills = [\n    \"pdf\",\n    \"archify\",\n]"),
        "{text}"
    );
    assert_eq!(
        AivoraConfig::load_from(&dir).unwrap().disabled_skills,
        vec!["pdf".to_string(), "archify".to_string()]
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn set_skill_enabled_refuses_what_it_cannot_edit() {
    let dir = temp_dir("refuse");

    // A value that is not a list is the user's, and it is not replaced with one:
    // the message says what the key wants and the file is left as it was.
    let wrong = write_config(&dir, "disabled_skills = \"commit\"\n");
    let err = set_skill_enabled(&wrong, "pdf", false)
        .unwrap_err()
        .to_string();
    assert!(err.contains("not a list of skill names"), "{err}");
    assert_eq!(read(&wrong), "disabled_skills = \"commit\"\n");

    let empty = set_skill_enabled(&wrong, "  ", false)
        .unwrap_err()
        .to_string();
    assert!(empty.contains("empty"), "{empty}");

    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------- listing

#[test]
fn enabled_skills_leaves_out_the_config_list_and_the_frontmatter_opt_out() {
    let root = PathBuf::from("C:/proj/.aivora/skills");
    let mut manual = skill(
        "manual-only",
        "invoked by hand",
        root.join("manual-only/SKILL.md"),
    );
    manual.disable_model_invocation = true;
    let skills = vec![
        skill("archify", "draw diagrams", root.join("archify/SKILL.md")),
        skill(
            "commit",
            "write a commit message",
            root.join("commit/SKILL.md"),
        ),
        manual,
        skill("pdf", "work with PDFs", root.join("pdf/SKILL.md")),
    ];

    // Nothing off: everything the frontmatter allows.
    let all = enabled_skills(&skills, &[]);
    let names: Vec<&str> = all.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["archify", "commit", "pdf"]);

    let off = vec!["commit".to_string()];
    let names: Vec<String> = enabled_skills(&skills, &off)
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(names, ["archify", "pdf"], "input order, minus the off name");
    // A name no skill has changes nothing, and the list is not a filter of the
    // frontmatter opt-out: that one is out either way.
    let names: Vec<String> = enabled_skills(&skills, &["not-a-skill".to_string()])
        .iter()
        .map(|s| s.name.clone())
        .collect();
    assert_eq!(names, ["archify", "commit", "pdf"]);
}

/// The rows the panel shows: where each skill came from, what its line costs,
/// and whether it is on — with the prompt listing as the thing they must agree
/// with, line for line.
#[test]
fn skill_rows_name_the_source_and_the_cost_of_each_catalog_line() {
    let cwd = temp_dir("rows");
    let repo_root = cwd.join(".aivora/skills");
    let global_root = PathBuf::from("C:/home/reader/.aivora/skills");
    let skills = vec![
        skill(
            "archify",
            "draw diagrams",
            repo_root.join("archify/SKILL.md"),
        ),
        skill(
            "reverse-engineer-anything",
            "reverse engineer a target and explain what it does, at length",
            global_root.join("reverse-engineer-anything/SKILL.md"),
        ),
        // Not at `<root>/<name>/SKILL.md`, so its line carries a relative path
        // too — and that line is what the row counts.
        skill(
            "ui-forge",
            "forge a ui",
            repo_root.join("ui-forge/skill/SKILL.md"),
        ),
    ];

    let rows = skill_rows(&cwd, &skills, &[]);
    assert_eq!(rows.len(), 3, "{rows:?}");
    // Input order, so the panel lists one stable sequence.
    let names: Vec<&str> = rows.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["archify", "reverse-engineer-anything", "ui-forge"]);
    // Source from the path: the project's roots are inside cwd, the user's are
    // not.
    let sources: Vec<&str> = rows.iter().map(|r| r.source.as_str()).collect();
    assert_eq!(sources, ["repo", "global", "repo"]);
    assert!(rows.iter().all(|row| row.enabled), "{rows:?}");
    assert!(rows.iter().all(|row| row.tokens > 0), "{rows:?}");
    // A description that fits costs less than one that runs long and carries a
    // path; the estimate is bytes over four, rounded up.
    assert!(rows[0].tokens < rows[1].tokens, "{rows:?}");

    // Every row's cost is the cost of the line the prompt prints for it: the
    // listing's own lines, priced, are the rows that are on.
    let listing = format_skills_for_prompt_for(&skills, &[]);
    let estimate = |line: &str| (line.len() as u64).div_ceil(4);
    let listed: Vec<&str> = listing
        .lines()
        .filter(|line| line.starts_with("- "))
        .collect();
    assert_eq!(listed.len(), rows.len(), "{listing}");
    let from_prompt: u64 = listed.iter().map(|line| estimate(line)).sum();
    let from_rows: u64 = rows.iter().filter(|r| r.enabled).map(|r| r.tokens).sum();
    assert_eq!(
        from_rows, from_prompt,
        "the rows and the listing disagree:\n{listing}"
    );
    for line in &listed {
        assert!(
            rows.iter()
                .any(|row| line.starts_with(&format!("- {}:", row.name))),
            "a listed line belongs to no row: {line}"
        );
    }

    // Switching one off takes its line out of the listing and its cost out of
    // the total, and leaves the row in place, off, for the panel to switch back.
    let off = vec!["reverse-engineer-anything".to_string()];
    let rows = skill_rows(&cwd, &skills, &off);
    assert_eq!(
        rows.len(),
        3,
        "a switched-off skill keeps its row: {rows:?}"
    );
    let off_row = rows.iter().find(|r| r.name == "reverse-engineer-anything");
    let off_row = off_row.expect("the switched-off skill is still listed");
    assert!(!off_row.enabled);
    assert_eq!(off_row.source, "global");
    assert!(off_row.tokens > 0, "its cost is what switching it on buys");

    let listed = format_skills_for_prompt_for(&skills, &off);
    assert!(
        !listed.contains("reverse-engineer-anything"),
        "a switched-off skill is still in the prompt:\n{listed}"
    );
    let still_on: u64 = rows.iter().filter(|r| r.enabled).map(|r| r.tokens).sum();
    assert!(
        still_on < from_rows,
        "the total did not drop: {still_on} vs {from_rows}"
    );
    let from_prompt: u64 = listed
        .lines()
        .filter(|line| line.starts_with("- "))
        .map(estimate)
        .sum();
    assert_eq!(still_on, from_prompt);

    // The listing without a switch is the listing with an empty one, and the
    // frontmatter opt-out is still honoured by both.
    assert_eq!(
        format_skills_for_prompt(&skills),
        format_skills_for_prompt_for(&skills, &[])
    );
    let mut hidden = skills.clone();
    hidden[0].disable_model_invocation = true;
    let rows = skill_rows(&cwd, &hidden, &[]);
    assert!(!rows[0].enabled, "{rows:?}");
    assert!(
        !format_skills_for_prompt_for(&hidden, &[]).contains("archify"),
        "an opted-out skill reached the prompt"
    );

    let _ = std::fs::remove_dir_all(&cwd);
}
