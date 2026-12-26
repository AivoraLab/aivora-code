//! Independent behavior tests for config loading, context files,
//! skills discovery/frontmatter, and hooks. Global roots are scanned by these
//! APIs, so the state directory is a temporary one — see [`isolate_state`] — and
//! fixtures use unique marker content/names and assertions filter to the temp tree.

use aivora_config::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

/// The state directory this test binary searches, made once and never put back.
///
/// `config_path`, `skill_dirs` and `hook_dirs` all name the real state directory when
/// nothing overrides it, and these tests go through all three: discovery scans the
/// global skill roots, so a run that left the variable alone would read whatever the
/// account that ran the tests keeps there — and would find one set of skills on a
/// developer's machine and another one here. A temporary directory for the process
/// answers all of it at once and keeps every test independent of the machine.
fn isolate_state() -> PathBuf {
    static HOME: OnceLock<PathBuf> = OnceLock::new();
    HOME.get_or_init(|| {
        let dir =
            std::env::temp_dir().join(format!("aivora-config-test-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("a state directory for the tests");
        std::env::set_var("AIVORA_HOME", &dir);
        dir
    })
    .clone()
}

fn temp_dir(tag: &str) -> PathBuf {
    // Before the directory is used for anything: nothing this file scans may be the
    // state directory of the account that ran it.
    isolate_state();
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-config-test-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}
fn marker(tag: &str) -> String {
    format!("marker-{tag}-{}", std::process::id())
}

// ------------------------------------------------------------- config file

#[test]
fn config_priority_project_file_wins() {
    let dir = temp_dir("priority");
    std::fs::create_dir_all(dir.join(".aivora")).unwrap();
    std::fs::write(dir.join(".aivora/config.toml"), "max_rounds = 7\n").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.max_rounds, Some(7));
    assert_eq!(
        cfg.source_path.as_deref(),
        Some(dir.join(".aivora/config.toml").as_path())
    );

    std::fs::write(dir.join("aivora.toml"), "max_rounds = 5\n").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(
        cfg.max_rounds,
        Some(5),
        "aivora.toml beats .aivora/config.toml"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn tool_execution_and_run_budget_parse_and_are_validated() {
    let dir = temp_dir("exec-budget");

    std::fs::write(
        dir.join("aivora.toml"),
        "tool_execution = \"sequential\"\nrun_budget_ms = 1500\n",
    )
    .unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.tool_execution.as_deref(), Some("sequential"));
    assert_eq!(cfg.run_budget_ms, Some(1500));

    // Omitted keys are the defaults: parallel, and no budget at all.
    std::fs::write(dir.join("aivora.toml"), "").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.tool_execution, None);
    assert_eq!(cfg.run_budget_ms, None);

    // A zero budget is refused, and the message says how to spell "no budget".
    std::fs::write(dir.join("aivora.toml"), "run_budget_ms = 0\n").unwrap();
    let err = AivoraConfig::load_from(&dir).unwrap_err().to_string();
    assert!(err.contains("run_budget_ms = 0"), "{err}");

    // So is a mode that is not one of the two.
    std::fs::write(dir.join("aivora.toml"), "tool_execution = \"fanned\"\n").unwrap();
    let err = AivoraConfig::load_from(&dir).unwrap_err().to_string();
    assert!(err.contains("tool_execution"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The pin is on out of the box, so a config that never names the key must not
/// be the thing that switches it off — including no config file at all.
#[test]
fn an_omitted_sticky_prompt_key_reads_as_on() {
    let dir = temp_dir("sticky-absent");
    std::fs::write(dir.join("aivora.toml"), "max_rounds = 3\n").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.enable_sticky_prompt, None, "the key was not written");
    assert!(cfg.sticky_prompt(), "an absent key means on");
    assert!(
        AivoraConfig::default().sticky_prompt(),
        "a run with no config file pins too"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// A written `false` is the only thing that turns the pin off.
#[test]
fn a_sticky_prompt_written_false_reads_as_off() {
    let dir = temp_dir("sticky-off");
    std::fs::write(dir.join("aivora.toml"), "enable_sticky_prompt = false\n").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.enable_sticky_prompt, Some(false));
    assert!(!cfg.sticky_prompt());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Spelling the default out loud is allowed and changes nothing, so a file may
/// say `true` to make the choice visible to whoever reads it next.
#[test]
fn a_sticky_prompt_written_true_reads_as_on() {
    let dir = temp_dir("sticky-on");
    std::fs::write(dir.join("aivora.toml"), "enable_sticky_prompt = true\n").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.enable_sticky_prompt, Some(true));
    assert!(cfg.sticky_prompt());
    let _ = std::fs::remove_dir_all(&dir);
}

/// One key among many: the pin has to parse beside the turn settings and the
/// permission tables without disturbing any of them.
#[test]
fn the_sticky_prompt_key_parses_alongside_the_rest_of_the_config() {
    let dir = temp_dir("sticky-together");
    std::fs::write(
        dir.join("aivora.toml"),
        r#"
max_rounds = 4
tool_execution = "sequential"
run_budget_ms = 60000
enable_sticky_prompt = false

[providers.local]
base_url = "http://localhost:1234/v1"
api_key_env = ""
model = "local-model"

[permissions]
mode = "accept-edits"

[permissions.rules]
"read" = "allow"
"#,
    )
    .unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.max_rounds, Some(4));
    assert_eq!(cfg.tool_execution.as_deref(), Some("sequential"));
    assert_eq!(cfg.run_budget_ms, Some(60_000));
    assert!(!cfg.sticky_prompt(), "the pin is off beside all of it");
    assert_eq!(cfg.profile(Some("local")).unwrap().unwrap().id, "local");
    assert_eq!(cfg.permissions.mode.as_deref(), Some("accept-edits"));
    assert_eq!(cfg.permissions.rules.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_defaults_and_permission_parsing() {
    let dir = temp_dir("defaults");
    // No project config: defaults (or the real agent-dir config, which
    // this test cannot control — so only assert via an explicit file).
    std::fs::write(
        dir.join("aivora.toml"),
        r#"
[permissions]
mode = "accept-edits"

[permissions.rules]
"bash(git status*)" = "allow"
"write(~/secrets/*)" = "deny"
"#,
    )
    .unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.max_rounds, None, "no cap unless the user sets one");
    assert_eq!(cfg.permissions.mode.as_deref(), Some("accept-edits"));
    assert_eq!(
        cfg.permissions
            .rules
            .get("bash(git status*)")
            .map(|s| s.as_str()),
        Some("allow")
    );
    assert_eq!(cfg.permissions.rules.len(), 2);
    assert!(cfg.provider.is_none());
    assert!(cfg.profile(None).unwrap().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn profile_carries_a_reasoning_switch_only_when_asked() {
    let dir = temp_dir("reasoning");
    std::fs::write(
        dir.join("aivora.toml"),
        r#"
[providers.agnesAI]
base_url = "https://apihub.agnes-ai.com/v1"
api_key_env = ""
model = "agnes-3.0-flash"
reasoning_effort = "high"

[providers.plain]
base_url = "https://api.example.com/v1"
api_key_env = ""
model = "plain-model"
"#,
    )
    .unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();

    let agnes = cfg.profile(Some("agnesAI")).unwrap().unwrap();
    assert_eq!(agnes.reasoning_effort, "high");
    let plain = cfg.profile(Some("plain")).unwrap().unwrap();
    assert_eq!(plain.reasoning_effort, "", "unset means send nothing");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn provider_profiles_legacy_named_and_selection() {
    let dir = temp_dir("profiles");
    std::fs::write(
        dir.join("aivora.toml"),
        r#"
[provider]
id = "router"
base_url = "https://router.example/v1"
model = "model-a"

[providers.local]
base_url = "http://localhost:1234/v1"
api_key_env = ""
model = "local-model"
"#,
    )
    .unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    // No selector: legacy profile wins.
    assert_eq!(cfg.profile(None).unwrap().unwrap().id, "router");
    // Named selection; id filled from the table key.
    let local = cfg.profile(Some("local")).unwrap().unwrap();
    assert_eq!(local.id, "local");
    assert_eq!(
        local.context_limit, None,
        "an omitted window is not a value: the run asks the tiers"
    );
    // Empty api_key_env means no key needed.
    assert_eq!(cfg.api_key_for(Some(local)).unwrap(), "");
    // Legacy profile selectable by its id too.
    assert_eq!(
        cfg.profile(Some("router")).unwrap().unwrap().model,
        "model-a"
    );
    // Unknown selector names the known profiles.
    let err = cfg.profile(Some("nope")).unwrap_err().to_string();
    assert!(err.contains("local") && err.contains("router"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A file that holds both shapes. The profile a run with no `--provider` picks has
/// to be one the model panel lists, or `/model` offers every model except the one
/// answering and the reader's own model looks like a second choice beside it.
///
/// The listing is where the fix went, not the order of preference: which profile a
/// plain run uses is a decision the file already made, and flipping it would send
/// every such config's requests to a different vendor the next time it started.
#[test]
fn the_profile_a_plain_run_picks_is_one_the_panel_lists() {
    let dir = temp_dir("both-shapes");
    std::fs::write(
        dir.join("aivora.toml"),
        r#"
[provider]
id = "router"
base_url = "https://router.example/v1"
model = "model-a"

[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key_env = ""
model = "deepseek-chat"
"#,
    )
    .unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();

    // The run without a selector keeps the legacy table, as it always did.
    let running = cfg.profile(None).unwrap().expect("a profile to run");
    assert_eq!(running.id, "router");
    assert_eq!(running.base_url, "https://router.example/v1");
    // And that table is a row of the panel's list, under the id the panel gives it.
    let rows = cfg.models();
    let legacy = rows
        .iter()
        .find(|row| row.id == DEFAULT_PROFILE_ID)
        .unwrap_or_else(|| panic!("the running profile is not listed: {rows:?}"));
    assert_eq!(
        legacy.model, running.model,
        "the row and the run have to be the same profile"
    );
    assert_eq!(legacy.id, DEFAULT_PROFILE_ID);

    // `--provider` still selects what it selected before: a named table by its key,
    // and the legacy table by the id its own body gives it.
    assert_eq!(
        cfg.profile(Some("deepseek")).unwrap().unwrap().model,
        "deepseek-chat"
    );
    assert_eq!(
        cfg.profile(Some("router")).unwrap().unwrap().model,
        "model-a"
    );
    // And by the name the panel lists it under, so a reader can copy the id out of
    // `/model` and type it after `--provider`.
    assert_eq!(
        cfg.profile(Some(DEFAULT_PROFILE_ID))
            .unwrap()
            .unwrap()
            .model,
        "model-a"
    );
    // A mistyped name still names everything there is to choose between, the legacy
    // table's two names included.
    let err = cfg.profile(Some("nope")).unwrap_err().to_string();
    assert!(err.contains("deepseek") && err.contains("router"), "{err}");
    assert!(err.contains(DEFAULT_PROFILE_ID), "{err}");

    // A file that also holds `[providers.default]` lists that name once: the named
    // table is what the id answers to, so a legacy row carrying it as well would be
    // a row no edit and no `--provider` could reach.
    std::fs::write(
        dir.join("aivora.toml"),
        r#"
[provider]
base_url = "https://router.example/v1"
model = "model-a"

[providers.default]
base_url = "https://api.deepseek.com/v1"
api_key_env = ""
model = "deepseek-chat"
"#,
    )
    .unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    let ids: Vec<String> = cfg.models().into_iter().map(|row| row.id).collect();
    assert_eq!(ids, vec![DEFAULT_PROFILE_ID], "{ids:?}");
    assert_eq!(cfg.models()[0].model, "deepseek-chat", "the named table");
    assert_eq!(
        cfg.profile(Some(DEFAULT_PROFILE_ID))
            .unwrap()
            .unwrap()
            .model,
        "deepseek-chat",
        "the id selects the table the panel lists under it"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn config_parse_error_is_reported_with_path() {
    let dir = temp_dir("bad-toml");
    std::fs::write(dir.join("aivora.toml"), "this is [not toml").unwrap();
    let err = AivoraConfig::load_from(&dir).unwrap_err().to_string();
    assert!(err.contains("aivora.toml"), "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn paths_layout() {
    let dir = temp_dir("paths");
    let candidates = config_candidates(&dir);
    assert_eq!(candidates[0], dir.join("aivora.toml"));
    assert_eq!(candidates[1], dir.join(".aivora").join("config.toml"));
    assert_eq!(candidates[2], config_path());
    assert_eq!(agent_dir(), aivora_home());
    assert!(sessions_path().ends_with("sessions.db"));
    // The third candidate is a file this test never reads, and it is inside the
    // temporary state directory rather than beside the config of a real account.
    assert!(
        config_path().starts_with(isolate_state()),
        "the global config path is the tests' own: {}",
        config_path().display()
    );
    assert_eq!(skill_dirs(&dir).len(), 4);
    assert_eq!(hook_dirs(&dir).len(), 2);
    assert_eq!(
        CONTEXT_FILE_NAMES,
        ["AGENTS.md", "CLAUDE.md", "CLAUDE.local.md"]
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------ context files

#[test]
fn context_ancestor_order_and_content_dedupe() {
    let root = temp_dir("context");
    let child = root.join("sub/deeper");
    std::fs::create_dir_all(&child).unwrap();
    let parent = marker("parent");
    let kid = marker("child");
    std::fs::write(root.join("AGENTS.md"), &parent).unwrap();
    std::fs::write(child.join("AGENTS.md"), &kid).unwrap();
    // Identical copy under another name must not repeat in the prompt.
    std::fs::write(child.join("CLAUDE.md"), &kid).unwrap();
    std::fs::write(child.join("CLAUDE.local.md"), "   \n").unwrap();

    let files = load_context_files(&child);
    let ours: Vec<&str> = files
        .iter()
        .filter(|f| f.path.starts_with(&root))
        .map(|f| f.content.trim())
        .collect();
    assert_eq!(
        ours,
        vec![parent.as_str(), kid.as_str()],
        "root first, closest last, deduped"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn prompt_files_replace_and_append() {
    let dir = temp_dir("prompt-files");
    let replace = marker("system");
    let append = marker("append");
    std::fs::write(dir.join("SYSTEM.md"), &replace).unwrap();
    std::fs::write(dir.join("APPEND_SYSTEM.md"), &append).unwrap();
    let files = load_prompt_files(&dir);
    assert_eq!(files.replace.unwrap().content.trim(), replace);
    assert!(
        files.append.iter().any(|f| f.content.trim() == append),
        "project APPEND_SYSTEM.md is included"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// ------------------------------------------------------------------- skills

#[test]
fn skills_discovery_frontmatter_and_prompt_listing() {
    let dir = temp_dir("skills");
    let name = format!("pdf-tools-{}", std::process::id());
    let skill_dir = dir.join(".aivora/skills").join(&name);
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(
        skill_dir.join("SKILL.md"),
        format!(
            "---\nname: {name}\ndescription: \"Work with PDFs: extract and merge\"\n---\nbody\n"
        ),
    )
    .unwrap();
    let hidden_name = format!("manual-only-{}", std::process::id());
    let hidden_dir = dir.join(".agents/skills").join(&hidden_name);
    std::fs::create_dir_all(&hidden_dir).unwrap();
    std::fs::write(
        hidden_dir.join("SKILL.md"),
        format!(
            "---\nname: {hidden_name}\ndescription: hidden\ndisable-model-invocation: true\n---\n"
        ),
    )
    .unwrap();
    // No frontmatter: name falls back to the directory name.
    let bare_name = format!("bare-{}", std::process::id());
    let bare_dir = dir.join(".aivora/skills").join(&bare_name);
    std::fs::create_dir_all(&bare_dir).unwrap();
    std::fs::write(bare_dir.join("SKILL.md"), "# just instructions\n").unwrap();

    let skills = discover_skills(&dir);
    let ours: Vec<&Skill> = skills.iter().filter(|s| s.path.starts_with(&dir)).collect();
    assert_eq!(ours.len(), 3, "{ours:?}");
    let pdf = ours.iter().find(|s| s.name == name).unwrap();
    assert_eq!(pdf.description, "Work with PDFs: extract and merge");
    assert!(pdf.enabled());
    let manual = ours.iter().find(|s| s.name == hidden_name).unwrap();
    assert!(!manual.enabled());
    assert!(ours.iter().any(|s| s.name == bare_name));

    let listing = format_skills_for_prompt(&skills);
    assert!(
        listing.contains(&format!("- {name}: Work with PDFs: extract and merge")),
        "{listing}"
    );
    assert!(
        !listing.contains(&hidden_name),
        "disabled skills stay out: {listing}"
    );
    // Grouped by root: the layout is stated once, the root is a header printed
    // once, and the skill line carries no absolute path of its own.
    assert!(listing.contains("<root>/<slug>/SKILL.md"), "{listing}");
    let aivora_root = dir.join(".aivora").join("skills");
    let header = format!("[{}]", aivora_root.display());
    assert_eq!(listing.matches(&header).count(), 1, "{listing}");
    assert!(
        !listing.contains(&pdf.path.display().to_string()),
        "the file's path is not repeated on its line: {listing}"
    );
    for line in listing.lines().filter(|line| line.starts_with("- ")) {
        assert!(
            !line.contains(&aivora_root.display().to_string()),
            "a skill line repeats its root: {line}"
        );
    }
    assert_eq!(format_skills_for_prompt(&[]), "");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn skills_project_root_wins_name_clash() {
    let dir = temp_dir("skills-clash");
    let name = format!("clash-{}", std::process::id());
    for (root, desc) in [
        (".aivora/skills", "project-aivora"),
        (".agents/skills", "project-agents"),
    ] {
        let skill_dir = dir.join(root).join(&name);
        std::fs::create_dir_all(&skill_dir).unwrap();
        std::fs::write(
            skill_dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: {desc}\n---\n"),
        )
        .unwrap();
    }
    let skills = discover_skills(&dir);
    let ours: Vec<&Skill> = skills.iter().filter(|s| s.name == name).collect();
    assert_eq!(ours.len(), 1, "one winner per name");
    assert_eq!(ours[0].description, "project-agents", "later root wins");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A skill pack reached through a directory link is still discovered.
///
/// The walk stopped resolving every directory it visited — that cost a system
/// call per entry on a tree where almost every entry is a file nobody wants —
/// and resolves only the links now. Following a link is the case that change
/// could have broken, and it is the one a dotfile-managed skill pack uses, so it
/// is the one that has to keep working.
#[test]
fn skills_behind_a_directory_link_are_still_discovered() {
    let dir = temp_dir("skills-link");
    let name = format!("linked-{}", std::process::id());
    let real = dir.join("outside").join(&name);
    std::fs::create_dir_all(&real).unwrap();
    std::fs::write(
        real.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: kept outside the root\n---\n"),
    )
    .unwrap();
    let root = dir.join(".aivora/skills");
    std::fs::create_dir_all(&root).unwrap();
    if !make_dir_link(&real, &root.join(&name)) {
        // Windows wants a privilege or developer mode for this. Without it there
        // is nothing to test, which is not the same as a failure.
        eprintln!("skipping: this account cannot create a directory link");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    }

    let skills = discover_skills(&dir);
    let linked = skills.iter().find(|s| s.name == name);
    assert!(
        linked.is_some(),
        "a linked skill pack is discovered: {skills:?}"
    );
    assert_eq!(linked.unwrap().description, "kept outside the root");

    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
fn make_dir_link(target: &Path, link: &Path) -> bool {
    std::os::windows::fs::symlink_dir(target, link).is_ok()
}

#[cfg(unix)]
fn make_dir_link(target: &Path, link: &Path) -> bool {
    std::os::unix::fs::symlink(target, link).is_ok()
}

// -------------------------------------------------------------------- hooks

fn write_hook(dir: &Path, file: &str, json_text: &str) {
    let hooks = dir.join(".aivora/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join(file), json_text).unwrap();
}

#[test]
fn hooks_load_object_array_and_warnings() {
    let dir = temp_dir("hooks-load");
    write_hook(
        &dir,
        "guard.json",
        r#"{"name":"no-bash","on":"tool_call","match":{"tool":"bash"},
            "action":{"decision":"block","reason":"no shell here"}}"#,
    );
    write_hook(
        &dir,
        "multi.json",
        r#"[{"on":"tool_result","action":{"decision":"allow"}},
            {"name":"second","on":"tool_call","action":{"command":["echo","hi"],"timeoutMs":250}}]"#,
    );
    write_hook(&dir, "broken.json", "{not json");
    write_hook(
        &dir,
        "empty-cmd.json",
        r#"{"on":"tool_call","action":{"command":[]}}"#,
    );
    write_hook(
        &dir,
        "ignored.txt",
        r#"{"on":"tool_call","action":{"decision":"allow"}}"#,
    );

    let load = load_hooks(&dir);
    let ours: Vec<&Hook> = load
        .hooks
        .iter()
        .filter(|h| h.source.starts_with(&dir))
        .collect();
    assert_eq!(ours.len(), 3, "{ours:?}");
    assert!(ours.iter().any(|h| h.name == "no-bash"));
    assert!(ours.iter().any(|h| h.name == "second"));
    // Unnamed hook takes the file stem.
    assert!(ours.iter().any(|h| h.name == "multi"));
    let warnings: Vec<&String> = load
        .warnings
        .iter()
        .filter(|w| w.contains(&dir.to_string_lossy().to_string()))
        .collect();
    assert_eq!(
        warnings.len(),
        2,
        "broken + empty-command files warn: {:?}",
        load.warnings
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn decision_hooks_block_and_glob_match() {
    let dir = temp_dir("hooks-decision");
    write_hook(
        &dir,
        "guard.json",
        r#"{"name":"no-write","on":"tool_call","match":{"tool":"write*"},
            "action":{"decision":"block","reason":"writes are frozen"}}"#,
    );
    let load = load_hooks(&dir);
    let hooks: Vec<Hook> = load
        .hooks
        .into_iter()
        .filter(|h| h.source.starts_with(&dir))
        .collect();
    let event = serde_json::json!({"tool": "write_file", "arguments": {}});
    let outcome = run_hooks(&hooks, HookEventKind::ToolCall, &event, "s1", &dir);
    assert!(outcome.is_blocked());
    assert_eq!(outcome.blocked.as_deref(), Some("writes are frozen"));
    // Non-matching tool and non-matching event kind pass.
    let event = serde_json::json!({"tool": "read", "arguments": {}});
    assert!(!run_hooks(&hooks, HookEventKind::ToolCall, &event, "s1", &dir).is_blocked());
    let event = serde_json::json!({"tool": "write", "arguments": {}});
    assert!(!run_hooks(&hooks, HookEventKind::ToolResult, &event, "s1", &dir).is_blocked());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A command hook via the platform shell: `sh -c` / `cmd /C`.
fn shell_hook(name: &str, script_unix: &str, script_windows: &str, timeout_ms: u64) -> Hook {
    #[cfg(windows)]
    let argv = vec![
        "cmd".to_string(),
        "/C".to_string(),
        script_windows.to_string(),
    ];
    #[cfg(not(windows))]
    let argv = vec!["sh".to_string(), "-c".to_string(), script_unix.to_string()];
    let _ = (script_unix, script_windows);
    Hook {
        name: name.to_string(),
        on: HookEventKind::ToolCall,
        tool_glob: None,
        action: HookAction::Command { argv, timeout_ms },
        source: PathBuf::from("test"),
    }
}

#[test]
fn command_hook_exit0_json_verdict_and_append_context() {
    let dir = temp_dir("hooks-json");
    // The verdict travels through a file because cmd.exe cannot carry
    // quoted JSON in a `/C` argument: Rust escapes the inner quotes as
    // `\"` and cmd keeps the backslashes.
    let verdict = dir.join("verdict.json");
    std::fs::write(
        &verdict,
        r#"{"decision":"block","reason":"from hook","appendContext":"extra info"}"#,
    )
    .unwrap();
    let hook = shell_hook(
        "verdict",
        r#"cat >/dev/null; cat "$AIVORA_PROJECT_DIR/verdict.json""#,
        r"type %AIVORA_PROJECT_DIR%\verdict.json",
        5_000,
    );
    let event = serde_json::json!({"tool": "bash", "arguments": {"command": "ls"}});
    let outcome = run_hooks(&[hook], HookEventKind::ToolCall, &event, "s1", &dir);
    assert_eq!(outcome.blocked.as_deref(), Some("from hook"));
    assert_eq!(outcome.append_context, vec!["extra info".to_string()]);

    // Exit 0 with no output passes.
    let hook = shell_hook("quiet", "cat >/dev/null", "exit 0", 5_000);
    let outcome = run_hooks(&[hook], HookEventKind::ToolCall, &event, "s1", &dir);
    assert!(!outcome.is_blocked());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_hook_exit2_blocks_with_stderr_reason() {
    let dir = temp_dir("hooks-exit2");
    let hook = shell_hook(
        "guard",
        "cat >/dev/null; echo 'not on my watch' >&2; exit 2",
        "echo not on my watch 1>&2 & exit 2",
        5_000,
    );
    let event = serde_json::json!({"tool": "bash"});
    let outcome = run_hooks(&[hook], HookEventKind::ToolCall, &event, "s1", &dir);
    assert_eq!(outcome.blocked.as_deref(), Some("not on my watch"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn broken_hook_blocks_tool_call_but_not_tool_result() {
    let dir = temp_dir("hooks-broken");
    // Unexpected exit code.
    let hook = shell_hook("broken", "exit 7", "exit 7", 5_000);
    let event = serde_json::json!({"tool": "bash"});
    let outcome = run_hooks(
        std::slice::from_ref(&hook),
        HookEventKind::ToolCall,
        &event,
        "s1",
        &dir,
    );
    assert!(
        outcome.is_blocked(),
        "a broken guard must not wave a call through"
    );
    assert!(outcome.blocked.unwrap().contains("broken"));
    // Same failure after the fact only warns.
    let mut result_hook = hook;
    result_hook.on = HookEventKind::ToolResult;
    let outcome = run_hooks(
        &[result_hook],
        HookEventKind::ToolResult,
        &event,
        "s1",
        &dir,
    );
    assert!(!outcome.is_blocked());
    assert_eq!(outcome.warnings.len(), 1);

    // Spawn failure behaves the same.
    let missing = Hook {
        name: "missing".to_string(),
        on: HookEventKind::ToolCall,
        tool_glob: None,
        action: HookAction::Command {
            argv: vec!["aivora-no-such-program-xyz".to_string()],
            timeout_ms: 1_000,
        },
        source: PathBuf::from("test"),
    };
    let outcome = run_hooks(&[missing], HookEventKind::ToolCall, &event, "s1", &dir);
    assert!(outcome.is_blocked());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn command_hook_timeout_blocks_tool_call() {
    let dir = temp_dir("hooks-timeout");
    let hook = shell_hook("slow", "sleep 5", "ping -n 6 127.0.0.1 >nul", 150);
    let event = serde_json::json!({"tool": "bash"});
    let started = std::time::Instant::now();
    let outcome = run_hooks(&[hook], HookEventKind::ToolCall, &event, "s1", &dir);
    assert!(outcome.is_blocked());
    assert!(outcome.blocked.unwrap().contains("timed out"));
    assert!(started.elapsed() < std::time::Duration::from_secs(4));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn hook_glob_match_basics() {
    assert!(glob_match("*", "bash"));
    assert!(glob_match("write*", "write_file"));
    assert!(glob_match("w?ite", "write"));
    assert!(!glob_match("read", "read_file"));
    assert!(glob_match("*it*", "write"));
    assert_eq!(HookEventKind::ToolCall.as_str(), "tool_call");
    assert_eq!(HookEventKind::ToolResult.as_str(), "tool_result");
}

/// A profile can carry its own key, so several providers work without
/// any env var; an env var that is set and non-empty still wins, so a
/// temporary override stays possible.
#[test]
fn profile_api_key_is_used_and_the_env_overrides_it() {
    let dir = temp_dir("profile-key");
    std::fs::write(
        dir.join("aivora.toml"),
        r#"
[providers.deepseek]
base_url = "https://api.deepseek.com/v1"
api_key = "sk-from-profile"
api_key_env = "AIVORA_TEST_KEY_PROFILE_ONLY"
model = "deepseek-chat"

[providers.inline]
base_url = "http://localhost:1234/v1"
api_key_env = ""
api_key = "sk-local-inline"
model = "local-model"

[providers.keyless]
base_url = "http://localhost:1234/v1"
api_key_env = ""
model = "local-model"
"#,
    )
    .unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    std::env::remove_var("AIVORA_TEST_KEY_PROFILE_ONLY");

    let deepseek = cfg.profile(Some("deepseek")).unwrap().unwrap();
    assert_eq!(cfg.api_key_for(Some(deepseek)).unwrap(), "sk-from-profile");

    // An empty api_key_env still hands back the profile's own key.
    let inline = cfg.profile(Some("inline")).unwrap().unwrap();
    assert_eq!(cfg.api_key_for(Some(inline)).unwrap(), "sk-local-inline");

    // ... and "" when the profile carries none either.
    let keyless = cfg.profile(Some("keyless")).unwrap().unwrap();
    assert_eq!(cfg.api_key_for(Some(keyless)).unwrap(), "");

    // The env var wins over the profile.
    std::env::set_var("AIVORA_TEST_KEY_PROFILE_ONLY", "sk-from-env");
    assert_eq!(cfg.api_key_for(Some(deepseek)).unwrap(), "sk-from-env");

    // An env var that is present but empty is not an override.
    std::env::set_var("AIVORA_TEST_KEY_PROFILE_ONLY", "");
    assert_eq!(cfg.api_key_for(Some(deepseek)).unwrap(), "sk-from-profile");
    std::env::remove_var("AIVORA_TEST_KEY_PROFILE_ONLY");

    let _ = std::fs::remove_dir_all(&dir);
}

/// With neither an env var nor a profile key, the error has to name every
/// way to supply one.
#[test]
fn missing_key_names_every_way_to_supply_one() {
    let dir = temp_dir("profile-key-missing");
    std::fs::write(
        dir.join("aivora.toml"),
        r#"
[providers.blank]
base_url = "https://example.invalid/v1"
api_key_env = "AIVORA_TEST_KEY_MISSING"
model = "m"
"#,
    )
    .unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    std::env::remove_var("AIVORA_TEST_KEY_MISSING");

    let blank = cfg.profile(Some("blank")).unwrap().unwrap();
    let err = cfg.api_key_for(Some(blank)).unwrap_err().to_string();
    assert!(err.contains("AIVORA_TEST_KEY_MISSING"), "{err}");
    assert!(err.contains("api_key"), "{err}");
    assert!(err.contains("--api-key"), "{err}");
    assert!(err.contains("blank"), "the profile is named: {err}");

    // A profile key makes the same config load fine.
    let _ = std::fs::remove_dir_all(&dir);
}

/// A key pasted where the variable's *name* belongs is refused at load, and
/// the error never repeats what it found.
///
/// The field names an environment variable, so a key in it can do nothing but
/// fail — and the failure it used to reach ("missing API key: set sk-…") would
/// print the secret into a terminal, a log and a transcript. The message has to
/// carry the shape instead of the value.
#[test]
fn a_key_written_into_api_key_env_is_refused_without_repeating_it() {
    // A plausible key: the shape a real OpenAI-style secret has, dashes and all.
    let key = "sk-proj-9f3c2a71b4e8d05c6fa2b7d1e4c80931";
    let dir = temp_dir("api-key-env-is-a-key");
    std::fs::write(
        dir.join("aivora.toml"),
        format!(
            "[providers.pasted]\nbase_url = \"https://api.example.com/v1\"\n\
             api_key_env = \"{key}\"\nmodel = \"m\"\n"
        ),
    )
    .unwrap();

    let err = AivoraConfig::load_from(&dir).unwrap_err().to_string();
    assert!(!err.contains(key), "the value is never repeated: {err}");
    // Not even a window of it: a message long enough to hold eight characters of
    // the key is a message that leaks a guessable part of it.
    for start in 0..key.len().saturating_sub(8) {
        let window = &key[start..start + 8];
        assert!(!err.contains(window), "{window:?} leaked: {err}");
    }
    assert!(
        err.contains("looks like a key") && err.contains("variable name"),
        "the error says what shape it wanted: {err}"
    );
    assert!(err.contains("api_key_env"), "it names the field: {err}");
    assert!(
        err.contains(&dir.join("aivora.toml").display().to_string()),
        "it names the file to edit: {err}"
    );
    assert!(err.contains("rotate"), "it says what to do about it: {err}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// The legacy single `[provider]` table is held to the same rule.
#[test]
fn a_key_in_the_legacy_providers_api_key_env_is_refused_too() {
    let key = "sk-live-4d81ba7e0c95f362";
    let dir = temp_dir("api-key-env-legacy");
    std::fs::write(
        dir.join("aivora.toml"),
        format!(
            "[provider]\nid = \"router\"\nbase_url = \"https://router.example/v1\"\n\
             api_key_env = \"{key}\"\nmodel = \"m\"\n"
        ),
    )
    .unwrap();

    let err = AivoraConfig::load_from(&dir).unwrap_err().to_string();
    assert!(!err.contains(key), "{err}");
    assert!(err.contains("looks like a key"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// Names that a shell could really set keep loading, empty keeps meaning "no
/// key needed", and a value built only of name characters is indistinguishable
/// from a name — so it is read as one, and is *not* refused.
#[test]
fn a_name_shaped_value_is_still_read_as_a_name() {
    let dir = temp_dir("api-key-env-names");
    std::fs::write(
        dir.join("aivora.toml"),
        r#"
[providers.upper]
base_url = "https://api.example.com/v1"
api_key_env = "AIVORA_TEST_KEY_NAME_OK"
model = "m"

[providers.mixed]
base_url = "https://api.example.com/v1"
api_key_env = "someThing_2"
model = "m"

[providers.keyless]
base_url = "http://localhost:1234/v1"
api_key_env = ""
model = "m"

[providers.nameshaped]
base_url = "https://api.example.com/v1"
api_key_env = "ghp_16C7e42F292c6912E7710c838347Ae178B4a"
model = "m"
"#,
    )
    .unwrap();

    let cfg = AivoraConfig::load_from(&dir).unwrap();
    let env_of = |id: &str| cfg.profile(Some(id)).unwrap().unwrap().api_key_env.clone();
    assert_eq!(env_of("upper"), "AIVORA_TEST_KEY_NAME_OK");
    assert_eq!(env_of("mixed"), "someThing_2", "case is not a factor");
    assert_eq!(env_of("keyless"), "", "empty still means no key needed");
    assert_eq!(
        env_of("nameshaped"),
        "ghp_16C7e42F292c6912E7710c838347Ae178B4a",
        "a token built only of name characters cannot be told from a name"
    );
    // The name-shaped one is looked up as a variable, and never echoed back with
    // a value in front of it: the profile carries no key, so the miss is the
    // documented one.
    let nameshaped = cfg.profile(Some("nameshaped")).unwrap().unwrap();
    std::env::remove_var("ghp_16C7e42F292c6912E7710c838347Ae178B4a");
    let err = cfg.api_key_for(Some(nameshaped)).unwrap_err().to_string();
    assert!(err.contains("missing API key"), "{err}");

    let _ = std::fs::remove_dir_all(&dir);
}

/// A profile built in code — never through the loader — is refused by
/// `api_key_for` in the same words, so no path reads the environment for
/// something that is not a name.
#[test]
fn api_key_for_refuses_a_profile_built_with_a_key_in_the_name_field() {
    let key = "sk-ant-api03-Q2hlbGxvV29ybGQ";
    let mut profile = ProviderProfile {
        id: "built".into(),
        base_url: "https://api.example.com/v1".into(),
        api_key_env: key.into(),
        api_key: String::new(),
        model: "m".into(),
        context_limit: None,
        max_output_tokens: None,
        referer: String::new(),
        title: String::new(),
        reasoning_effort: String::new(),
    };
    let cfg = AivoraConfig::default();

    let err = cfg.api_key_for(Some(&profile)).unwrap_err().to_string();
    assert!(!err.contains(key), "{err}");
    assert!(err.contains("looks like a key"), "{err}");
    assert!(err.contains("built"), "the profile is still named: {err}");

    // An empty name with a key on the profile is how a local endpoint says it
    // needs nothing; that path is untouched.
    profile.api_key_env = String::new();
    profile.api_key = "local".into();
    assert_eq!(cfg.api_key_for(Some(&profile)).unwrap(), "local");
}

/// A context window that cannot hold a prompt is a typo, not a setting: the
/// loader refuses it instead of letting compaction divide by nothing.
#[test]
fn a_context_limit_that_cannot_be_a_window_is_refused() {
    for written in [0u32, 1, 4095] {
        let dir = temp_dir(&format!("ctx-{written}"));
        std::fs::write(
            dir.join("aivora.toml"),
            format!(
                "[providers.local]\nbase_url = \"http://localhost:1234/v1\"\napi_key_env = \"\"\nmodel = \"m\"\ncontext_limit = {written}\n"
            ),
        )
        .unwrap();
        let err = AivoraConfig::load_from(&dir).unwrap_err().to_string();
        assert!(
            err.contains("context_limit") && err.contains("too small"),
            "{written}: {err}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // The smallest acceptable window, and the documented default, both load.
    for written in [4096u32, 131_072] {
        let dir = temp_dir(&format!("ctx-ok-{written}"));
        std::fs::write(
            dir.join("aivora.toml"),
            format!(
                "[providers.local]\nbase_url = \"http://localhost:1234/v1\"\napi_key_env = \"\"\nmodel = \"m\"\ncontext_limit = {written}\n"
            ),
        )
        .unwrap();
        let cfg = AivoraConfig::load_from(&dir).unwrap();
        let profile = cfg.profile(Some("local")).unwrap().unwrap();
        assert_eq!(profile.context_limit, Some(written));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// The window a run is sized against can be written at the top level, where it
/// applies to every profile; an omitted key is not a value, and a window too
/// small to hold a prompt is a typo.
#[test]
fn a_project_context_window_is_read_and_validated() {
    let dir = temp_dir("ctx-window");
    std::fs::write(dir.join("aivora.toml"), "context_window = 64000\n").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.context_window, Some(64_000));

    // Omitted: the run asks the tiers instead of being given a number.
    let dir = temp_dir("ctx-window-omitted");
    std::fs::write(dir.join("aivora.toml"), "max_rounds = 4\n").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.context_window, None);

    // A window that cannot hold the prompt, the tool definitions and one
    // exchange is refused, and the message says what to do instead.
    for written in [0u32, 1, 4095] {
        let dir = temp_dir(&format!("ctx-window-{written}"));
        std::fs::write(
            dir.join("aivora.toml"),
            format!("context_window = {written}\n"),
        )
        .unwrap();
        let err = AivoraConfig::load_from(&dir).unwrap_err().to_string();
        assert!(err.contains("context_window"), "{written}: {err}");
        assert!(err.contains("too small"), "{written}: {err}");
        assert!(err.contains("128000"), "the assumed value is named: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The tool set is one of two words, and anything else is refused: a typo must
/// not quietly advertise the full surface to a run that was meant to compare
/// against the reduced one.
#[test]
fn the_tool_set_is_one_of_two_words() {
    for (written, expected) in [("full", Some("full")), ("core", Some("core"))] {
        let dir = temp_dir(&format!("toolset-{written}"));
        std::fs::write(
            dir.join("aivora.toml"),
            format!("toolset = \"{written}\"\n"),
        )
        .unwrap();
        let cfg = AivoraConfig::load_from(&dir).unwrap();
        assert_eq!(cfg.toolset.as_deref(), expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Omitted means the default surface; main resolves that to `full` and this
    // loader says nothing, so no value is invented here.
    let dir = temp_dir("toolset-omitted");
    std::fs::write(dir.join("aivora.toml"), "max_rounds = 2\n").unwrap();
    let cfg = AivoraConfig::load_from(&dir).unwrap();
    assert_eq!(cfg.toolset, None);

    for written in ["small", "core ", "Full", "minimal"] {
        let dir = temp_dir("toolset-bad");
        std::fs::write(
            dir.join("aivora.toml"),
            format!("toolset = \"{written}\"\n"),
        )
        .unwrap();
        let err = AivoraConfig::load_from(&dir).unwrap_err().to_string();
        assert!(err.contains("toolset"), "{written:?}: {err}");
        assert!(err.contains("full") && err.contains("core"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
