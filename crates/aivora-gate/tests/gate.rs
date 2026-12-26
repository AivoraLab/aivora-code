//! Independent behavior tests for the permission gate: modes, rules,
//! grants, blocklist, read-only bash, approver handling, audit records.

use aivora_gate::*;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

fn req(tool: &str, subject: &str) -> CallRequest {
    CallRequest::new(tool).with_subject(subject)
}
fn decide(gate: &mut Gate, tool: &str, subject: &str) -> Verdict {
    gate.decide(&req(tool, subject))
}
fn gate_with(mode: Mode, rules: Vec<Rule>) -> Gate {
    Gate::default().with_mode(mode).with_rules(rules)
}
fn rule(key: &str, d: Decision) -> Rule {
    Rule::parse_key(key, d).unwrap()
}
fn temp_dir(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "aivora-gate-test-{}-{}-{}",
        tag,
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

// ---------------------------------------------------------------- modes

#[test]
fn ask_mode_defaults() {
    let mut g = Gate::default();
    assert_eq!(g.mode(), Mode::Ask);
    for tool in [
        "read_file",
        "search_text",
        "find_files",
        "list_dir",
        "update_todos",
        "read_lines",
        "list_symbols",
    ] {
        assert_eq!(
            decide(&mut g, tool, "x").decision,
            Decision::Allow,
            "{tool}"
        );
    }
    for tool in [
        "write_file",
        "edit_file",
        "shell",
        "web_fetch",
        "mystery_tool",
    ] {
        let v = decide(&mut g, tool, "x");
        assert_eq!(v.decision, Decision::Ask, "{tool}");
        assert_eq!(v.layer, Layer::Mode);
    }
}

#[test]
fn full_access_allows_everything_but_blocklist() {
    let mut g = gate_with(Mode::FullAccess, vec![]);
    assert_eq!(
        decide(&mut g, "write_file", "/etc/passwd").decision,
        Decision::Allow
    );
    assert_eq!(
        decide(&mut g, "shell", "rm -rf ./build").decision,
        Decision::Allow
    );
    assert_eq!(
        decide(&mut g, "mystery_tool", "x").decision,
        Decision::Allow
    );
    let v = decide(&mut g, "shell", "rm -rf /");
    assert_eq!(v.decision, Decision::Deny);
    assert_eq!(v.layer, Layer::Blocklist);
}

#[test]
fn read_only_and_plan_modes_deny_writes_web_and_unknown() {
    for mode in [Mode::ReadOnly, Mode::Plan] {
        let mut g = gate_with(mode, vec![]);
        assert!(mode.is_read_only());
        assert_eq!(
            decide(&mut g, "read_file", "a.rs").decision,
            Decision::Allow
        );
        assert_eq!(decide(&mut g, "update_todos", "").decision, Decision::Allow);
        assert_eq!(
            decide(&mut g, "write_file", "a.rs").decision,
            Decision::Deny
        );
        assert_eq!(decide(&mut g, "edit_file", "a.rs").decision, Decision::Deny);
        assert_eq!(
            decide(&mut g, "web_fetch", "https://example.com").decision,
            Decision::Deny
        );
        assert_eq!(decide(&mut g, "mystery_tool", "x").decision, Decision::Deny);
        // A shell call with no command to inspect cannot be waved through.
        assert_eq!(
            g.decide(&CallRequest::new("shell")).decision,
            Decision::Deny
        );
    }
}

/// Every name the model is offered classifies to a kind, so no mode default
/// falls through to the fail-closed branch by accident.
#[test]
fn every_advertised_tool_name_classifies() {
    for tool in [
        "read_file",
        "read_lines",
        "read_start",
        "read_end",
        "read_numbered",
        "count_file",
        "list_symbols",
    ] {
        assert_eq!(classify_tool(tool), ToolKind::Read, "{tool}");
    }
    assert_eq!(classify_tool("search_text"), ToolKind::Search);
    assert_eq!(classify_tool("find_files"), ToolKind::Search);
    assert_eq!(classify_tool("list_dir"), ToolKind::List);
    assert_eq!(classify_tool("update_todos"), ToolKind::Todo);
    assert_eq!(classify_tool("write_file"), ToolKind::Write);
    assert_eq!(classify_tool("edit_file"), ToolKind::Write);
    assert_eq!(classify_tool("shell"), ToolKind::Bash);
    // All fourteen, none of them left in the fail-closed bucket.
    for tool in [
        "read_file",
        "write_file",
        "edit_file",
        "shell",
        "search_text",
        "find_files",
        "list_dir",
        "update_todos",
        "read_lines",
        "read_start",
        "read_end",
        "read_numbered",
        "count_file",
        "list_symbols",
    ] {
        assert_ne!(classify_tool(tool), ToolKind::Unknown, "{tool}");
    }
    // The classifier lowercases first for every other tool, so it does for these
    // too: a model spelling them with a capital still lands on the same kind.
    assert_eq!(classify_tool("Read_Lines"), ToolKind::Read);
    assert_eq!(classify_tool("SEARCH_TEXT"), ToolKind::Search);
    assert_eq!(classify_tool("Shell"), ToolKind::Bash);
}

/// The six new readers are reads: read-only mode, plan mode and ask mode all
/// allow them with no grant and no prompt, and nothing about them is ever
/// remembered by the session.
#[test]
fn the_six_new_readers_are_allowed_without_a_grant() {
    let tools = [
        "read_lines",
        "read_start",
        "read_end",
        "read_numbered",
        "count_file",
        "list_symbols",
    ];
    for mode in [Mode::ReadOnly, Mode::Plan] {
        let mut g = gate_with(mode, vec![]);
        for tool in tools {
            let v = decide(&mut g, tool, "src/main.rs");
            assert_eq!(v.decision, Decision::Allow, "{mode:?}/{tool}");
            assert_eq!(v.layer, Layer::Mode, "{mode:?}/{tool}");
        }
    }
    // Ask mode is the default gate: a read is allowed with no prompt.
    let mut g = Gate::default();
    for tool in tools {
        assert_eq!(
            decide(&mut g, tool, "src/main.rs").decision,
            Decision::Allow,
            "{tool}"
        );
    }
    assert!(
        g.grants().granted_groups().is_empty(),
        "a read-only tool must never hand out a session grant"
    );
    for tool in tools {
        assert_eq!(GrantGroup::for_tool(tool), None, "{tool} is not grantable");
    }
}

/// A stored session calls the tools by their old names, so every mode must
/// decide an old name exactly as it decides the new one: replaying a transcript
/// must not replay it under different permissions.
#[test]
fn the_eight_old_names_get_the_decision_of_their_new_name() {
    let pairs = [
        ("read", "read_file"),
        ("write", "write_file"),
        ("edit", "edit_file"),
        ("bash", "shell"),
        ("grep", "search_text"),
        ("glob", "find_files"),
        ("ls", "list_dir"),
        ("todo", "update_todos"),
    ];
    for mode in [
        Mode::ReadOnly,
        Mode::Plan,
        Mode::Ask,
        Mode::AcceptEdits,
        Mode::FullAccess,
    ] {
        let mut g = gate_with(mode, vec![]);
        for (old, new) in pairs {
            let by_old = decide(&mut g, old, "src/main.rs");
            let by_new = decide(&mut g, new, "src/main.rs");
            assert_eq!(by_old.decision, by_new.decision, "{mode:?}: {old}/{new}");
            assert_eq!(by_old.layer, by_new.layer, "{mode:?}: {old}/{new}");
            assert_eq!(
                GrantGroup::for_tool(old),
                GrantGroup::for_tool(new),
                "{old}/{new} must belong to the same grant group"
            );
        }
    }
    // Including the grant layer: a session that accepted file edits covers the
    // new spelling as well.
    let mut g = Gate::default();
    g.grant(GrantGroup::FileEdits);
    let by_old = decide(&mut g, "write", "x.rs");
    let by_new = decide(&mut g, "write_file", "x.rs");
    assert_eq!(by_old.decision, Decision::Allow);
    assert_eq!(by_old.layer, Layer::Grant);
    assert_eq!(
        (by_old.decision, by_old.layer),
        (by_new.decision, by_new.layer)
    );
}

/// The names this build retired are not reads: the classifier stays fail-closed,
/// read-only and plan modes deny them, and ask mode asks rather than passing
/// them through.
#[test]
fn retired_and_invented_names_are_unknown_and_denied() {
    for tool in ["slice", "sed", "teleport"] {
        assert_eq!(classify_tool(tool), ToolKind::Unknown, "{tool}");
        assert_eq!(GrantGroup::for_tool(tool), None, "{tool} is not grantable");
        for mode in [Mode::ReadOnly, Mode::Plan] {
            let mut g = gate_with(mode, vec![]);
            let v = decide(&mut g, tool, "src/main.rs");
            assert_eq!(v.decision, Decision::Deny, "{mode:?}/{tool}");
            assert_eq!(v.layer, Layer::Mode, "{mode:?}/{tool}");
        }
        let mut g = Gate::default();
        assert_eq!(
            decide(&mut g, tool, "src/main.rs").decision,
            Decision::Ask,
            "{tool} must be a prompt in ask mode, not a silent pass"
        );
    }
}

#[test]
fn read_only_bash_allowlist_accepts_inspectors() {
    let mut g = gate_with(Mode::ReadOnly, vec![]);
    for cmd in [
        "ls",
        "ls -la src",
        "dir",
        "dir /s",
        "cat Cargo.toml",
        "type Cargo.toml",
        "pwd",
        "echo hello",
        "grep -rn TODO src",
        "findstr /s TODO *.rs",
        "git status",
        "git log --oneline -5",
        "git diff HEAD",
        "git show HEAD",
        "git branch",
        "git branch -a",
        "git --no-pager log",
        "git -C subdir status",
        "cat a.txt | grep needle",
        "ls; pwd",
        "ls && git status",
        "C:\\Windows\\System32\\findstr.exe TODO a.txt",
    ] {
        assert_eq!(
            decide(&mut g, "shell", cmd).decision,
            Decision::Allow,
            "{cmd}"
        );
        assert!(check_read_only_bash(cmd).is_ok(), "{cmd}");
    }
}

#[test]
fn read_only_bash_refusals() {
    let mut g = gate_with(Mode::ReadOnly, vec![]);
    for cmd in [
        "rm file.txt",
        "ls > out.txt",
        "echo hi >> out.txt",
        "cat < in.txt",
        "echo $(rm file.txt)",
        "echo `rm file.txt`",
        "echo ${HOME}",
        "echo %PATH%",
        "echo !PATH!",
        "FOO=bar ls",
        "FOO=bar",
        "git push",
        "git commit -m x",
        "git branch new-feature",
        "git branch -D old",
        "git -c core.pager=evil log",
        "git log --output=out.txt",
        "git diff --ext-diff",
        "git",
        "python script.py",
        "deploy.bat",
        "setup.ps1",
        "ls && rm file.txt",
        "ls; rm file.txt",
        "ls | tee out.txt",
        "(ls)",
        "sudo ls",
        "",
        "   ",
    ] {
        assert_eq!(
            decide(&mut g, "shell", cmd).decision,
            Decision::Deny,
            "{cmd:?}"
        );
        assert!(check_read_only_bash(cmd).is_err(), "{cmd:?}");
    }
}

/// Windows `cmd` does not treat `\` as an escape or `'` as a quote, so
/// `\&` and an unmatched `'` must not hide a second command from the
/// gate: the tool runner executes through `cmd /C` there.
#[test]
fn read_only_bash_cmd_separator_cannot_hide_behind_sh_syntax() {
    let mut g = gate_with(Mode::ReadOnly, vec![]);
    for cmd in ["echo a \\& del file.txt", "echo ' & del file.txt"] {
        assert_eq!(
            decide(&mut g, "shell", cmd).decision,
            Decision::Deny,
            "cmd would run the second command in {cmd:?}"
        );
    }
}

#[test]
fn accept_edits_workspace_boundary() {
    let root = temp_dir("ws");
    let inside = root.join("src").join("main.rs");
    let mut g = gate_with(Mode::AcceptEdits, vec![]).with_workspace_root(root.clone());
    assert_eq!(
        decide(&mut g, "write_file", &inside.to_string_lossy()).decision,
        Decision::Allow
    );
    assert_eq!(
        decide(&mut g, "edit_file", &root.to_string_lossy()).decision,
        Decision::Allow
    );
    // Outside the root asks; a sibling sharing a name prefix is outside.
    let sibling = format!("{}-evil/x.rs", root.to_string_lossy());
    assert_eq!(
        decide(&mut g, "write_file", &sibling).decision,
        Decision::Ask
    );
    assert_eq!(
        decide(&mut g, "write_file", "/definitely/elsewhere/x.rs").decision,
        Decision::Ask
    );
    // No path at all asks.
    assert_eq!(
        g.decide(&CallRequest::new("write_file")).decision,
        Decision::Ask
    );
    // A shell command and the web still ask; reads are free.
    assert_eq!(decide(&mut g, "shell", "ls").decision, Decision::Ask);
    assert_eq!(
        decide(&mut g, "web_fetch", "https://example.com").decision,
        Decision::Ask
    );
    assert_eq!(decide(&mut g, "read_file", "x").decision, Decision::Allow);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn accept_edits_sensitive_paths_always_ask() {
    let root = temp_dir("sensitive");
    let mut g = gate_with(Mode::AcceptEdits, vec![]).with_workspace_root(root.clone());
    for rel in [
        ".env",
        ".env.local",
        "sub/.env.production",
        ".git/config",
        "sub/.git/HEAD",
    ] {
        let p = root.join(rel);
        assert_eq!(
            decide(&mut g, "write_file", &p.to_string_lossy()).decision,
            Decision::Ask,
            "{rel}"
        );
    }
    let _ = std::fs::remove_dir_all(&root);
}

// ---------------------------------------------------------------- rules

#[test]
fn pattern_rule_beats_plain_rule() {
    let mut g = gate_with(
        Mode::Ask,
        vec![
            rule("bash", Decision::Deny),
            rule("bash(git status*)", Decision::Allow),
        ],
    );
    let v = decide(&mut g, "bash", "git status --short");
    assert_eq!(v.decision, Decision::Allow);
    assert_eq!(v.layer, Layer::Rule);
    assert_eq!(v.rule_key.as_deref(), Some("bash(git status*)"));
    // Non-matching command falls through to the plain rule.
    assert_eq!(decide(&mut g, "bash", "git push").decision, Decision::Deny);
}

#[test]
fn pattern_precedence_deny_over_ask_over_allow() {
    let mut g = gate_with(
        Mode::FullAccess,
        vec![
            rule("bash(git *)", Decision::Allow),
            rule("bash(git push*)", Decision::Ask),
            rule("bash(git push --force*)", Decision::Deny),
        ],
    );
    assert_eq!(
        decide(&mut g, "bash", "git status").decision,
        Decision::Allow
    );
    assert_eq!(
        decide(&mut g, "bash", "git push origin main").decision,
        Decision::Ask
    );
    assert_eq!(
        decide(&mut g, "bash", "git push --force origin main").decision,
        Decision::Deny
    );
}

#[test]
fn bash_allow_pattern_requires_every_segment() {
    let mut g = gate_with(Mode::Ask, vec![rule("bash(git status*)", Decision::Allow)]);
    assert_eq!(
        decide(&mut g, "bash", "git status").decision,
        Decision::Allow
    );
    assert_eq!(
        decide(&mut g, "bash", "git status && git status").decision,
        Decision::Allow
    );
    // One unapproved segment voids the allow; mode ask decides.
    let v = decide(&mut g, "bash", "git status && rm file.txt");
    assert_eq!(v.decision, Decision::Ask);
    assert_eq!(v.layer, Layer::Mode);
    // Substitution voids an allow pattern too.
    assert_eq!(
        decide(&mut g, "bash", "git status $(rm x)").decision,
        Decision::Ask
    );
}

#[test]
fn bash_deny_and_ask_patterns_match_any_segment() {
    let mut g = gate_with(
        Mode::FullAccess,
        vec![
            rule("bash(rm *)", Decision::Deny),
            rule("bash(curl *)", Decision::Ask),
        ],
    );
    assert_eq!(
        decide(&mut g, "bash", "ls && rm file.txt").decision,
        Decision::Deny
    );
    assert_eq!(
        decide(&mut g, "bash", "ls | curl https://example.com").decision,
        Decision::Ask
    );
    assert_eq!(decide(&mut g, "bash", "ls").decision, Decision::Allow);
}

#[test]
fn plain_rule_specificity_exact_over_glob_over_star() {
    let mut g = gate_with(
        Mode::Ask,
        vec![
            rule("*", Decision::Allow),
            rule("write*", Decision::Ask),
            rule("write", Decision::Deny),
        ],
    );
    assert_eq!(decide(&mut g, "write", "x").decision, Decision::Deny);
    // `write` is the pre-rename spelling of `write_file`, so its exact rule
    // governs the new name too — and, being exact, it still outranks the
    // `write*` glob. Rule matching canonicalises both sides (see
    // aivora-gate/src/lib.rs `canonical_tool`).
    assert_eq!(decide(&mut g, "write_file", "x").decision, Decision::Deny);
    assert_eq!(decide(&mut g, "bash", "ls").decision, Decision::Allow);
    // Equal specificity: first in config order wins.
    let mut g2 = gate_with(
        Mode::Ask,
        vec![
            rule("write", Decision::Allow),
            rule("write", Decision::Deny),
        ],
    );
    assert_eq!(decide(&mut g2, "write", "x").decision, Decision::Allow);
}

#[test]
fn path_pattern_rules_match_relative_and_absolute() {
    let root = temp_dir("pathrule");
    let mut g = gate_with(
        Mode::AcceptEdits,
        vec![
            rule("write(src/*)", Decision::Deny),
            rule("write(*.pem)", Decision::Deny),
        ],
    )
    .with_workspace_root(root.clone());
    let in_src = root.join("src").join("main.rs");
    assert_eq!(
        decide(&mut g, "write", &in_src.to_string_lossy()).decision,
        Decision::Deny
    );
    assert_eq!(
        decide(&mut g, "write", "src/lib.rs").decision,
        Decision::Deny
    );
    assert_eq!(decide(&mut g, "write", "key.pem").decision, Decision::Deny);
    let ok = root.join("README.md");
    assert_eq!(
        decide(&mut g, "write", &ok.to_string_lossy()).decision,
        Decision::Allow
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn rule_parsing_and_errors() {
    let r = Rule::from_key_value("bash(git status*)", "allow").unwrap();
    assert_eq!(r.tool_name(), "bash");
    assert_eq!(r.pattern_str(), Some("git status*"));
    assert!(r.is_pattern());
    assert_eq!(r.key(), "bash(git status*)");
    // Patterns may contain parentheses.
    let r2 = Rule::parse_key("bash(echo (hi))", Decision::Allow).unwrap();
    assert_eq!(r2.pattern_str(), Some("echo (hi)"));
    for bad in ["", "bash(", "bash()", "(ls)", "ba sh", "bash)"] {
        assert!(Rule::parse_key(bad, Decision::Allow).is_err(), "{bad:?}");
    }
    assert!(Rule::from_key_value("bash", "maybe").is_err());
    assert_eq!(" ALLOW ".parse::<Decision>().unwrap(), Decision::Allow);
    assert_eq!(Rule::pattern("grep", "*", Decision::Ask).key(), "grep(*)");
}

#[test]
fn config_map_and_gate_config() {
    let mut map = BTreeMap::new();
    map.insert("bash(git status*)".to_string(), "allow".to_string());
    map.insert("write".to_string(), "deny".to_string());
    let rules = rules_from_map(&map).unwrap();
    assert_eq!(rules.len(), 2);
    let mut bad = BTreeMap::new();
    bad.insert("bash".to_string(), "perhaps".to_string());
    assert!(rules_from_map(&bad).is_err());

    let cfg: GateConfig =
        serde_json::from_str(r#"{"mode":"accept-edits","rules":{"bash":"ask"}}"#).unwrap();
    let mut g = Gate::from_config(cfg).unwrap();
    assert_eq!(g.mode(), Mode::AcceptEdits);
    assert_eq!(decide(&mut g, "bash", "ls").decision, Decision::Ask);
    // Defaults: ask mode, no rules.
    let g2 = Gate::from_config(GateConfig::default()).unwrap();
    assert_eq!(g2.mode(), Mode::Ask);
    assert!(g2.rules().is_empty());
}

#[test]
fn mode_decision_grant_parsing() {
    assert_eq!("read-only".parse::<Mode>().unwrap(), Mode::ReadOnly);
    assert_eq!("accept_edits".parse::<Mode>().unwrap(), Mode::AcceptEdits);
    assert_eq!("full".parse::<Mode>().unwrap(), Mode::FullAccess);
    assert_eq!("plan".parse::<Mode>().unwrap(), Mode::Plan);
    assert!("yolo".parse::<Mode>().is_err());
    assert_eq!(
        "file-edits".parse::<GrantGroup>().unwrap(),
        GrantGroup::FileEdits
    );
    assert!("everything".parse::<GrantGroup>().is_err());
    assert_eq!(
        GrantGroup::for_tool("edit_file"),
        Some(GrantGroup::FileEdits)
    );
    assert_eq!(
        GrantGroup::for_tool("write_file"),
        Some(GrantGroup::FileEdits)
    );
    assert_eq!(GrantGroup::for_tool("shell"), Some(GrantGroup::Bash));
    assert_eq!(GrantGroup::for_tool("web_fetch"), Some(GrantGroup::Web));
    assert_eq!(GrantGroup::for_tool("read_file"), None);
    assert_eq!(GrantGroup::for_tool("read_lines"), None);
    // The old spelling belongs to the same group as its new name.
    assert_eq!(
        GrantGroup::for_tool("edit"),
        GrantGroup::for_tool("edit_file")
    );
    assert_eq!(GrantGroup::for_tool("bash"), GrantGroup::for_tool("shell"));
    assert_eq!(
        GrantGroup::for_tool("read"),
        GrantGroup::for_tool("read_file")
    );
}

// -------------------------------------------------------------- blocklist

#[test]
fn blocklist_catastrophic_commands() {
    for cmd in [
        "rm -rf /",
        "rm -rf /*",
        "rm -rf ~",
        "rm -rf $HOME",
        "rm -rf /etc",
        "rm -rf /home/someuser",
        "rm --recursive --force /usr",
        "sudo rm -rf /",
        "sh -c 'rm -rf /'",
        "bash -lc \"rm -rf ~\"",
        "del /s C:\\",
        "rd /s /q C:\\Windows",
        "cmd /c del /s C:\\Users",
        "Remove-Item -Recurse ~",
        "format C:",
        "mkfs.ext4 /dev/sda1",
        "mkfs /dev/nvme0n1",
        "dd if=/dev/zero of=/dev/sda bs=1M",
        "shred /dev/sda",
        "echo x > /dev/sda",
        ":(){ :|:& };:",
        "ls && rm -rf /",
    ] {
        assert!(blocklist_hit(cmd).is_some(), "{cmd}");
        let mut g = gate_with(Mode::FullAccess, vec![rule("shell(*)", Decision::Allow)]);
        let v = decide(&mut g, "shell", cmd);
        assert_eq!(
            v.decision,
            Decision::Deny,
            "no rule overrides blocklist: {cmd}"
        );
        assert_eq!(v.layer, Layer::Blocklist);
    }
}

#[test]
fn blocklist_leaves_ordinary_commands_alone() {
    for cmd in [
        "rm -rf ./build",
        "rm -rf node_modules",
        "rm file.txt",
        "del file.txt",
        "rd /s build",
        "dd if=image.iso of=copy.iso",
        "dd if=/dev/zero of=/dev/null",
        "git status",
        "echo hello > out.txt",
        "Remove-Item -Recurse ./dist",
    ] {
        assert!(blocklist_hit(cmd).is_none(), "{cmd}");
    }
}

// ---------------------------------------------------------------- grants

#[test]
fn session_grants_satisfy_mode_ask_only() {
    let mut g = Gate::default();
    assert_eq!(decide(&mut g, "shell", "ls").decision, Decision::Ask);
    g.grant(GrantGroup::Bash);
    let v = decide(&mut g, "shell", "ls");
    assert_eq!(v.decision, Decision::Allow);
    assert_eq!(v.layer, Layer::Grant);
    // Other groups unaffected.
    assert_eq!(decide(&mut g, "write_file", "x.rs").decision, Decision::Ask);
    g.revoke_grant(GrantGroup::Bash);
    assert_eq!(decide(&mut g, "shell", "ls").decision, Decision::Ask);

    // A grant never overrides an explicit rule...
    let mut g2 = gate_with(Mode::Ask, vec![rule("shell", Decision::Deny)]);
    g2.grant(GrantGroup::Bash);
    assert_eq!(decide(&mut g2, "shell", "ls").decision, Decision::Deny);
    // ...nor read-only mode...
    let mut g3 = gate_with(Mode::ReadOnly, vec![]);
    g3.grant(GrantGroup::FileEdits);
    assert_eq!(
        decide(&mut g3, "write_file", "x.rs").decision,
        Decision::Deny
    );
    // ...nor the blocklist.
    let mut g4 = Gate::default();
    g4.grant(GrantGroup::Bash);
    assert_eq!(
        decide(&mut g4, "shell", "rm -rf /").decision,
        Decision::Deny
    );
}

#[test]
fn grant_set_serializes_for_session_storage() {
    let mut set = GrantSet::default();
    set.grant(GrantGroup::FileEdits);
    set.grant(GrantGroup::Web);
    assert!(set.contains(&GrantGroup::FileEdits));
    assert_eq!(
        set.granted_groups(),
        vec![GrantGroup::FileEdits, GrantGroup::Web]
    );
    let json = serde_json::to_string(&set).unwrap();
    let back: GrantSet = serde_json::from_str(&json).unwrap();
    assert_eq!(back, set);
    // Older stored blobs missing fields still load.
    let old: GrantSet = serde_json::from_str(r#"{"bash":true}"#).unwrap();
    assert!(old.bash && !old.web);
    let g = Gate::default().with_grants(set);
    assert!(g.has_grant(&GrantGroup::Web));
}

// -------------------------------------------------------------- approver

#[test]
fn approver_answer_decides_and_is_recorded() {
    let mut g = Gate::default();
    let mut yes = |_: &CallRequest, _: &Verdict| true;
    let v = g.decide_with_approver(&req("write_file", "x.rs"), Some(&mut yes));
    assert_eq!(v.decision, Decision::Allow);
    assert_eq!(v.layer, Layer::Approver);
    assert_eq!(g.log().last().unwrap().approved, Some(true));

    let mut no = |_: &CallRequest, _: &Verdict| false;
    let v = g.decide_with_approver(&req("write_file", "x.rs"), Some(&mut no));
    assert_eq!(v.decision, Decision::Deny);
    assert_eq!(g.log().last().unwrap().approved, Some(false));

    // Approver is not consulted for allow/deny verdicts.
    let mut calls = 0;
    let mut counting = |_: &CallRequest, _: &Verdict| {
        calls += 1;
        true
    };
    let v = g.decide_with_approver(&req("read_file", "x.rs"), Some(&mut counting));
    assert_eq!(v.decision, Decision::Allow);
    assert_eq!(calls, 0);
}

#[test]
fn no_approver_turns_ask_into_explained_deny() {
    let mut g = Gate::default();
    g.set_approver_available(false);
    let v = decide(&mut g, "shell", "cargo test");
    assert_eq!(v.decision, Decision::Deny);
    assert_eq!(v.layer, Layer::NoApprover);
    assert!(v.reason.contains("no approver"), "{}", v.reason);
    assert!(
        v.reason.contains("shell(cargo*)"),
        "hint names a rule: {}",
        v.reason
    );
    assert!(v.reason.contains("--yes"), "{}", v.reason);
    assert_eq!(g.log().last().unwrap().approved, Some(false));
    // Reads still pass without an approver.
    assert_eq!(
        decide(&mut g, "read_file", "x.rs").decision,
        Decision::Allow
    );
}

#[test]
fn unresolved_ask_is_returned_when_approver_may_exist() {
    let mut g = Gate::default();
    let v = decide(&mut g, "write_file", "x.rs");
    assert_eq!(v.decision, Decision::Ask);
    assert_eq!(g.log().last().unwrap().approved, None);
}

// ---------------------------------------------------------------- records

#[test]
fn decision_record_shape_and_no_secrets() {
    let mut g = Gate::default();
    let request = CallRequest::new("shell")
        .with_args(serde_json::json!({
            "command": "TOKEN=sekrit-value-123 deploy --key hunter2"
        }))
        .with_context(
            CallContext::new()
                .with_session("s1")
                .with_turn(2)
                .with_call("c9"),
        );
    let _ = g.decide(&request);
    let record = g.log().last().unwrap().clone();
    assert_eq!(record.session_id.as_deref(), Some("s1"));
    assert_eq!(record.turn_id.as_deref(), Some("2"));
    assert_eq!(record.call_id.as_deref(), Some("c9"));
    assert_eq!(record.tool, "shell");
    let hash = record.args_sha256.clone().expect("args fingerprint");
    assert_eq!(hash.len(), 64);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    let json = serde_json::to_string(&record).unwrap();
    assert!(
        !json.contains("sekrit-value-123"),
        "assignment value leaked: {json}"
    );
    assert!(!json.contains("hunter2"), "argument value leaked: {json}");
    assert!(record.timestamp_unix_ms > 0);
}

#[test]
fn subject_summaries_are_log_safe() {
    let mut g = gate_with(Mode::FullAccess, vec![]);
    // Web: host only, userinfo stripped.
    let v = decide(
        &mut g,
        "web_fetch",
        "https://user:p4ssw0rd@example.com:8443/path?k=v",
    );
    assert_eq!(v.subject_summary, "example.com");
    // Search: pattern itself is not logged.
    let v = g.decide(
        &CallRequest::new("search_text")
            .with_args(serde_json::json!({"pattern": "sekrit-pattern"})),
    );
    assert!(
        !v.subject_summary.contains("sekrit-pattern"),
        "{}",
        v.subject_summary
    );
    // A shell command: program names only.
    let v = decide(
        &mut g,
        "shell",
        "curl -H 'Authorization: Bearer abc123' https://x.test",
    );
    assert_eq!(v.subject_summary, "curl");
    // File tools: the path is the subject.
    let v = decide(&mut g, "write_file", "src/main.rs");
    assert_eq!(v.subject_summary, "src/main.rs");
}

#[test]
fn decide_logged_writes_jsonl_and_fails_closed() {
    let dir = temp_dir("log");
    let path = dir.join("nested").join("decisions.jsonl");
    let mut g = Gate::default();
    let v = g
        .decide_logged(&req("read_file", "a.rs"), None, Some(&path))
        .unwrap();
    assert_eq!(v.decision, Decision::Allow);
    let text = std::fs::read_to_string(&path).unwrap();
    let line: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(line["tool"], serde_json::json!("read_file"));
    assert_eq!(line["decision"], serde_json::json!("allow"));

    // Unwritable log path (parent is a file): Err, no verdict, and the
    // in-memory log does not pretend the decision was recorded.
    let blocker = dir.join("blocker");
    std::fs::write(&blocker, "x").unwrap();
    let before = g.log().len();
    let result = g.decide_logged(
        &req("read_file", "a.rs"),
        None,
        Some(&blocker.join("x.jsonl")),
    );
    assert!(result.is_err());
    assert_eq!(g.log().len(), before);
    let _ = std::fs::remove_dir_all(&dir);
}
/// Every decision reaches the log; the durability flag only decides how far the
/// line travels, never whether it is written. A refused call is recorded like an
/// allowed one, because the record of the refusal is all there is to point at.
#[test]
fn every_decision_reaches_the_log_whether_or_not_it_is_synced() {
    let dir = temp_dir("durable");
    let path = dir.join("decisions.jsonl");

    // A reading call the mode allows outright: written, not synced.
    let mut g = Gate::default();
    let v = g
        .decide_logged(&req("read_file", "a.rs"), None, Some(&path))
        .unwrap();
    assert_eq!(v.decision, Decision::Allow);

    // A write the mode allows: written and synced.
    let mut full = Gate::default().with_mode(Mode::FullAccess);
    let v = full
        .decide_logged(&req("write_file", "a.rs"), None, Some(&path))
        .unwrap();
    assert_eq!(v.decision, Decision::Allow);

    // A command refused because nobody is there to approve it: written and
    // synced, and still readable afterwards.
    let mut asked = Gate::default();
    asked.set_approver_available(false);
    let (v, error) = asked.decide_audited(&req("shell", "rm -rf build"), None, Some(&path));
    assert_eq!(v.decision, Decision::Deny);
    assert!(error.is_none(), "{error:?}");

    let text = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert_eq!(lines[0]["tool"], serde_json::json!("read_file"));
    assert_eq!(lines[0]["decision"], serde_json::json!("allow"));
    assert_eq!(lines[1]["tool"], serde_json::json!("write_file"));
    assert_eq!(lines[2]["decision"], serde_json::json!("deny"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Nothing to append means no file, and no file means no directory either: an
/// empty audit path must not appear as an empty trail.
#[test]
fn an_empty_append_creates_nothing() {
    let dir = temp_dir("durable-empty");
    for durable in [false, true] {
        let path = dir.join("nested").join("decisions.jsonl");
        append_records_jsonl(&path, &[], durable).unwrap();
        assert!(!dir.join("nested").exists(), "durable={durable}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn legacy_check_and_record_still_work() {
    let mut g = Gate::default();
    assert_eq!(g.check("read_file"), Decision::Allow);
    assert_eq!(g.check("shell"), Decision::Ask);
    g.set_approver_available(false);
    assert_eq!(g.check("shell"), Decision::Deny);
    g.record("shell", Decision::Ask, Some(true));
    assert_eq!(g.log().len(), 1);
    assert_eq!(g.take_log().len(), 1);
    assert!(g.log().is_empty());
}

// ---------------------------------------------------------------- helpers

#[test]
fn glob_match_basics() {
    assert!(glob_match("*", "anything/at/all"));
    assert!(glob_match("git status*", "git status --short"));
    assert!(glob_match("w?ite", "write"));
    assert!(!glob_match("w?ite", "wite"));
    assert!(glob_match("[a-c]x", "bx"));
    assert!(!glob_match("[!a-c]x", "bx"));
    assert!(
        glob_match("*.rs", "src/main.rs"),
        "* crosses / in gate globs"
    );
    assert!(!glob_match("read", "read_file"));
    assert!(glob_match("", ""));
    assert!(!glob_match("", "x"));
}

#[test]
fn split_segments_respects_quotes() {
    assert_eq!(split_segments("ls; pwd"), vec!["ls", "pwd"]);
    assert_eq!(
        split_segments("a && b || c | d & e"),
        vec!["a", "b", "c", "d", "e"]
    );
    assert_eq!(split_segments("echo 'a;b'"), vec!["echo 'a;b'"]);
    assert_eq!(
        split_segments("echo \"a;b\"; ls"),
        vec!["echo \"a;b\"", "ls"]
    );
    assert_eq!(split_segments("ls\npwd"), vec!["ls", "pwd"]);
    assert!(split_segments(" ; ").is_empty());
}

#[test]
fn sha256_known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn classify_tool_groups() {
    assert_eq!(classify_tool("read_file"), ToolKind::Read);
    assert_eq!(classify_tool("GREP"), ToolKind::Search);
    assert_eq!(classify_tool("search_text"), ToolKind::Search);
    assert_eq!(classify_tool("list_dir"), ToolKind::List);
    assert_eq!(classify_tool("update_todos"), ToolKind::Todo);
    assert_eq!(classify_tool("edit_file"), ToolKind::Write);
    assert_eq!(classify_tool("shell"), ToolKind::Bash);
    assert_eq!(classify_tool("fetch_url"), ToolKind::Web);
    assert_eq!(classify_tool("teleport"), ToolKind::Unknown);
    // The pre-rename spellings classify like the names they stood for, so a
    // stored session is decided the way a new one is.
    assert_eq!(classify_tool("read"), ToolKind::Read);
    assert_eq!(classify_tool("write"), ToolKind::Write);
    assert_eq!(classify_tool("edit"), ToolKind::Write);
    assert_eq!(classify_tool("bash"), ToolKind::Bash);
    assert_eq!(classify_tool("glob"), ToolKind::Search);
    assert_eq!(classify_tool("ls"), ToolKind::List);
    assert_eq!(classify_tool("todo"), ToolKind::Todo);
}

#[test]
fn subject_extraction_from_args_by_tool() {
    let r = CallRequest::new("shell").with_args(serde_json::json!({"command": "ls -la"}));
    assert_eq!(r.subject.as_deref(), Some("ls -la"));
    let r = CallRequest::new("write_file")
        .with_args(serde_json::json!({"path": "a.rs", "content": "x"}));
    assert_eq!(r.subject.as_deref(), Some("a.rs"));
    // An explicitly set subject is not overwritten by args.
    let r = CallRequest::new("shell")
        .with_subject("ls")
        .with_args(serde_json::json!({"command": "rm x"}));
    assert_eq!(r.subject.as_deref(), Some("ls"));
}

// ------------------------------------------------ both sides of a comparison

/// A comparison reads two files, so both of them are subjects of the call: a
/// pattern rule that names either side has exactly the effect it has on a
/// single-path tool. Without the second subject in the request, a deny written
/// for `read_file` would wave a comparison of the same pair straight through.
#[test]
fn a_rule_that_names_either_side_decides_the_comparison() {
    let call = |left: &str, right: &str| {
        CallRequest::new("compare_files")
            .with_args(serde_json::json!({"left": left, "right": right}))
    };

    // The tool key may be the tool or a glob over tools; the pattern names a path.
    for key in ["compare_files(**/secret*)", "*(**/secret*)"] {
        let mut g = gate_with(Mode::FullAccess, vec![rule(key, Decision::Deny)]);
        // The left side.
        let v = g.decide(&call("src/secret/a.txt", "src/b.txt"));
        assert_eq!(v.decision, Decision::Deny, "{key} left: {}", v.reason);
        assert_eq!(v.layer, Layer::Rule);
        assert_eq!(v.rule_key.as_deref(), Some(key));
        // The right side.
        let v = g.decide(&call("src/a.txt", "src/secret/b.txt"));
        assert_eq!(v.decision, Decision::Deny, "{key} right: {}", v.reason);
        assert_eq!(v.rule_key.as_deref(), Some(key));
        // Neither side: full access still allows.
        assert_eq!(
            g.decide(&call("src/a.txt", "src/b.txt")).decision,
            Decision::Allow,
            "{key} neither"
        );
    }

    // An ask-level rule on one side asks; it must not be skipped as "no subject".
    let mut g = gate_with(
        Mode::FullAccess,
        vec![rule("compare_files(**/secret*)", Decision::Ask)],
    );
    assert_eq!(
        g.decide(&call("src/a.txt", "src/secret/b.txt")).decision,
        Decision::Ask
    );
    assert_eq!(
        g.decide(&call("notes/secret.txt", "src/b.txt")).decision,
        Decision::Ask,
        "a relative path matches **/secret* as well"
    );
    assert_eq!(
        g.decide(&call("src/a.txt", "src/b.txt")).decision,
        Decision::Allow
    );

    // An allow covers a side only when it covers both: the side it does not name
    // must not be waved through.
    let mut g = gate_with(
        Mode::FullAccess,
        vec![
            rule("compare_files(src/*)", Decision::Allow),
            rule("compare_files", Decision::Ask),
        ],
    );
    assert_eq!(
        g.decide(&call("src/a.txt", "other/b.txt")).decision,
        Decision::Ask,
        "an allow on one side does not cover the other"
    );
    assert_eq!(
        g.decide(&call("src/a.txt", "src/b.txt")).decision,
        Decision::Allow
    );

    // The record names the tool as called and the rule that matched.
    let mut g = gate_with(
        Mode::FullAccess,
        vec![rule("*(**/secret*)", Decision::Deny)],
    );
    let _ = g.decide(&call("src/a.txt", "src/secret/b.txt"));
    let record = g.log().last().expect("the decision was logged");
    assert_eq!(record.tool, "compare_files");
    assert_eq!(record.rule_key.as_deref(), Some("*(**/secret*)"));
    assert!(
        record.subject_summary.contains("src/a.txt") && record.subject_summary.contains("b.txt"),
        "the record shows both sides: {}",
        record.subject_summary
    );
}

/// The single-path tools still carry exactly one subject, so their behaviour is
/// untouched by the second-subject plumbing.
#[test]
fn a_single_path_tool_still_carries_one_subject() {
    let call =
        CallRequest::new("read_file").with_args(serde_json::json!({"path": "src/secret/a.txt"}));
    assert_eq!(call.subject.as_deref(), Some("src/secret/a.txt"));
    assert!(call.extra_subjects.is_empty(), "{:?}", call.extra_subjects);
    let mut g = gate_with(
        Mode::FullAccess,
        vec![rule("read_file(**/secret*)", Decision::Deny)],
    );
    assert_eq!(g.decide(&call).decision, Decision::Deny);

    // The same for a search call: its pattern is the subject, and the directory
    // it searches is not a second one.
    let search = CallRequest::new("search_text")
        .with_args(serde_json::json!({"pattern": "x", "path": "src"}));
    assert_eq!(search.subject.as_deref(), Some("x"));
    assert!(search.extra_subjects.is_empty());
}

// -------------------------------------------------- the write-side surface

/// The six tools that change the file system take the class their effect names,
/// so a mode or a rule can talk about a delete separately from an edit.
#[test]
fn the_six_write_tools_classify_by_their_effect() {
    use aivora_gate::ToolKind;
    for tool in ["make_dir", "copy_path", "stamp_path", "write_many_files"] {
        assert_eq!(classify_tool(tool), ToolKind::Write, "{tool}");
    }
    assert_eq!(classify_tool("delete_path"), ToolKind::Delete);
    assert_eq!(classify_tool("move_path"), ToolKind::Move);
    // The old spellings follow them, and the pre-rename aliases still do.
    assert_eq!(classify_tool("delete_file"), ToolKind::Delete);
    assert_eq!(classify_tool("rename"), ToolKind::Move);
    // Nothing read-only slipped into the new classes.
    for tool in ["read_file", "count_file", "list_symbols", "read_lines"] {
        assert_eq!(classify_tool(tool), ToolKind::Read, "{tool}");
    }
    assert_eq!(classify_tool("search_text"), ToolKind::Search);
    assert_eq!(classify_tool("find_files"), ToolKind::Search);
    assert_eq!(classify_tool("list_dir"), ToolKind::List);
}

/// `read-only` and `plan` deny every tool that changes the file system, through
/// the gate itself: the modes decide nothing else about these calls.
#[test]
fn read_only_and_plan_modes_deny_every_write_tool() {
    let calls = [
        ("make_dir", serde_json::json!({"path": "made"})),
        ("delete_path", serde_json::json!({"path": "gone.txt"})),
        (
            "copy_path",
            serde_json::json!({"from": "a.txt", "to": "b.txt"}),
        ),
        (
            "move_path",
            serde_json::json!({"from": "a.txt", "to": "b.txt"}),
        ),
        ("stamp_path", serde_json::json!({"path": "a.txt"})),
        (
            "write_many_files",
            serde_json::json!({"paths": ["a.txt"], "content": "x"}),
        ),
    ];
    for mode in [Mode::ReadOnly, Mode::Plan] {
        let mut g = gate_with(mode, vec![]);
        for (tool, args) in &calls {
            let v = g.decide(&CallRequest::new(*tool).with_args(args.clone()));
            assert_eq!(v.decision, Decision::Deny, "{mode:?}/{tool}: {}", v.reason);
            assert_eq!(v.layer, Layer::Mode, "{mode:?}/{tool}");
        }
    }
    // In ask mode they ask, and in full access they run: the classes are not
    // denied outright.
    let mut g = Gate::default();
    for (tool, args) in &calls {
        assert_eq!(
            g.decide(&CallRequest::new(*tool).with_args(args.clone()))
                .decision,
            Decision::Ask,
            "{tool}"
        );
    }
    let mut g = gate_with(Mode::FullAccess, vec![]);
    for (tool, args) in &calls {
        assert_eq!(
            g.decide(&CallRequest::new(*tool).with_args(args.clone()))
                .decision,
            Decision::Allow,
            "{tool}"
        );
    }
}

/// Reading a job is reading: `read-only` and `plan` let a reader see what a
/// command that outlived its `shell` timeout said, because that is the only way
/// to know whether to stop it. Stopping one ends a process, is `ToolKind::Bash`
/// and is refused by name — there is no command line to inspect, and the job
/// only exists because a `shell` call those modes would refuse was approved.
///
/// No job tool carries a subject, so no command rule can allow or deny one by
/// accident.
#[test]
fn job_readers_are_reads_and_stopping_one_is_bash() {
    use aivora_gate::ToolKind;
    let readers = [
        ("job_output", serde_json::json!({"id": 1})),
        ("job_list", serde_json::json!({})),
    ];
    let stop = ("job_stop", serde_json::json!({"id": 1}));
    let calls: Vec<(&str, serde_json::Value)> = readers
        .iter()
        .cloned()
        .chain(std::iter::once(stop.clone()))
        .collect();

    for (tool, args) in &calls {
        assert!(aivora_gate::is_job_control(tool), "{tool}");
        // A job tool carries no subject: there is no command to rule on, so no
        // command rule can accidentally allow or deny it.
        let call = CallRequest::new(*tool).with_args(args.clone());
        assert_eq!(call.subject, None, "{tool}");
    }
    for (tool, _) in &readers {
        assert_eq!(classify_tool(tool), ToolKind::Read, "{tool}");
        assert!(!aivora_gate::is_job_stop(tool), "{tool}");
    }
    assert_eq!(classify_tool(stop.0), ToolKind::Bash, "job_stop");
    assert!(aivora_gate::is_job_stop(stop.0), "job_stop");

    // The cautious modes read a job freely and refuse to end one.
    for mode in [Mode::ReadOnly, Mode::Plan] {
        let mut g = gate_with(mode, vec![]);
        for (tool, args) in &readers {
            assert_eq!(
                g.decide(&CallRequest::new(*tool).with_args(args.clone()))
                    .decision,
                Decision::Allow,
                "{mode:?}/{tool}"
            );
        }
        let v = g.decide(&CallRequest::new(stop.0).with_args(stop.1.clone()));
        assert_eq!(v.decision, Decision::Deny, "{mode:?}/job_stop");
        assert_eq!(v.layer, Layer::Mode, "{mode:?}/job_stop");
        assert!(v.reason.contains("stopping a job"), "{}", v.reason);
    }
    // Ask and accept-edits ask about the stopper, and read freely too; full
    // access does whatever it is told.
    for mode in [Mode::Ask, Mode::AcceptEdits] {
        let mut g = gate_with(mode, vec![]);
        for (tool, args) in &readers {
            assert_eq!(
                g.decide(&CallRequest::new(*tool).with_args(args.clone()))
                    .decision,
                Decision::Allow,
                "{mode:?}/{tool}"
            );
        }
        assert_eq!(
            g.decide(&CallRequest::new(stop.0).with_args(stop.1.clone()))
                .decision,
            Decision::Ask,
            "{mode:?}/job_stop"
        );
    }
    let mut g = gate_with(Mode::FullAccess, vec![]);
    for (tool, args) in &calls {
        assert_eq!(
            g.decide(&CallRequest::new(*tool).with_args(args.clone()))
                .decision,
            Decision::Allow,
            "{tool}"
        );
    }
}

/// Every path a write carries is a subject: the source, the destination and each
/// tee target. A deny or an ask that names any one of them decides the call, the
/// same way it would on a single-path tool.
#[test]
fn a_rule_that_names_any_path_of_a_write_decides_it() {
    // The source of a copy.
    let mut g = gate_with(
        Mode::FullAccess,
        vec![rule("copy_path(**/secret*)", Decision::Deny)],
    );
    let copy = |from: &str, to: &str| {
        CallRequest::new("copy_path").with_args(serde_json::json!({"from": from, "to": to}))
    };
    assert_eq!(
        g.decide(&copy("src/secret/a.txt", "src/b.txt")).decision,
        Decision::Deny,
        "the source"
    );
    // The destination.
    assert_eq!(
        g.decide(&copy("src/a.txt", "src/secret/b.txt")).decision,
        Decision::Deny,
        "the destination"
    );
    assert_eq!(
        g.decide(&copy("src/a.txt", "src/b.txt")).decision,
        Decision::Allow,
        "neither"
    );

    // One element of a tee's `paths`.
    let mut g = gate_with(
        Mode::FullAccess,
        vec![rule("write_many_files(**/secret*)", Decision::Deny)],
    );
    let tee = |paths: &[&str]| {
        CallRequest::new("write_many_files")
            .with_args(serde_json::json!({"paths": paths, "content": "x"}))
    };
    assert_eq!(
        g.decide(&tee(&["plain.txt", "src/secret/tee.txt"]))
            .decision,
        Decision::Deny,
        "the second target"
    );
    assert_eq!(
        g.decide(&tee(&["plain.txt", "other.txt"])).decision,
        Decision::Allow
    );

    // An ask on the destination asks, and does not silently allow.
    let mut g = gate_with(
        Mode::FullAccess,
        vec![rule("move_path(**/secret*)", Decision::Ask)],
    );
    let moved = CallRequest::new("move_path")
        .with_args(serde_json::json!({"from": "src/a.txt", "to": "notes/secret.txt"}));
    let v = g.decide(&moved);
    assert_eq!(v.decision, Decision::Ask, "{}", v.reason);
    assert_eq!(v.rule_key.as_deref(), Some("move_path(**/secret*)"));

    // The record still names the tool as called and the rule that matched, with
    // both of a copy's paths in the summary.
    let mut g = gate_with(
        Mode::FullAccess,
        vec![rule("copy_path(**/secret*)", Decision::Deny)],
    );
    let _ = g.decide(&copy("src/a.txt", "src/secret/b.txt"));
    let record = g.log().last().expect("the decision was logged");
    assert_eq!(record.tool, "copy_path");
    assert_eq!(record.rule_key.as_deref(), Some("copy_path(**/secret*)"));
    assert!(
        record.subject_summary.contains("a.txt") && record.subject_summary.contains("b.txt"),
        "both ends in the record: {}",
        record.subject_summary
    );
}

// ------------------------------------------------------------------- mcp

/// One MCP call, built the way the agent builds it: the arguments are the
/// server's own schema, so nothing in them is a path, a command or a URL.
fn mcp_call(name: &str) -> CallRequest {
    CallRequest::new(name).with_args(serde_json::json!({"path": "ignored", "query": "x"}))
}

/// A qualified name is its own class, and only a whole qualified name is one:
/// a prefix with a half missing is not an MCP tool and is decided as unknown.
#[test]
fn a_qualified_name_is_its_own_tool_kind() {
    assert_eq!(classify_tool("mcp__srv__tool"), ToolKind::Mcp);
    assert_eq!(mcp_parts("mcp__srv__do_thing"), Some(("srv", "do_thing")));
    for name in [
        "mcp__",
        "mcp__srv",
        "mcp__srv__",
        "mcp____tool",
        "mcp_srv_tool",
    ] {
        assert_ne!(classify_tool(name), ToolKind::Mcp, "{name}");
        assert_eq!(mcp_parts(name), None, "{name}");
    }
    assert_eq!(classify_tool("read_file"), ToolKind::Read);
}

/// Every mode decides an MCP call the way it decides a command: two of them
/// ask, two of them refuse, and full-access allows. Never a read, in any mode:
/// what a server's tool does is not in the name or in its schema.
#[test]
fn the_modes_decide_an_mcp_call_like_a_command() {
    let expected = [
        (Mode::Ask, Decision::Ask),
        (Mode::AcceptEdits, Decision::Ask),
        (Mode::ReadOnly, Decision::Deny),
        (Mode::Plan, Decision::Deny),
        (Mode::FullAccess, Decision::Allow),
    ];
    for (mode, want) in expected {
        let mut g = gate_with(mode, vec![]);
        let v = g.decide(&mcp_call("mcp__srv__tool"));
        assert_eq!(v.decision, want, "{mode:?}: {}", v.reason);
        assert_eq!(v.layer, Layer::Mode, "{mode:?}");
    }
    // The refusal in a read-only mode says what would open it, in the rule
    // spelling that names a server rather than a qualified name.
    let mut g = gate_with(Mode::ReadOnly, vec![]);
    let v = g.decide(&mcp_call("mcp__git__status"));
    assert!(
        v.reason.contains("mcp(git/*)"),
        "the reason names the rule to add: {}",
        v.reason
    );
    // A run with nobody to approve asks and does not get it, and the hint for
    // adding a rule is the same one.
    let mut g = Gate::default();
    g.set_approver_available(false);
    let v = g.decide(&mcp_call("mcp__git__status"));
    assert_eq!(v.decision, Decision::Deny);
    assert_eq!(v.layer, Layer::NoApprover);
    assert!(v.reason.contains("mcp(git/*)"), "{}", v.reason);
}

/// The four rule spellings, and what each of them covers: one tool, one
/// server's table, every server, and a bare `mcp` that means the last of those.
#[test]
fn mcp_rules_name_a_server_and_a_tool() {
    // One tool.
    let mut g = gate_with(
        Mode::ReadOnly,
        vec![rule("mcp(git/status)", Decision::Allow)],
    );
    let v = g.decide(&mcp_call("mcp__git__status"));
    assert_eq!(v.decision, Decision::Allow, "{}", v.reason);
    assert_eq!(v.rule_key.as_deref(), Some("mcp(git/status)"));
    // A rule about one tool says nothing about the server's other tools.
    assert_eq!(
        g.decide(&mcp_call("mcp__git__commit")).decision,
        Decision::Deny
    );

    // One server's whole table.
    let mut g = gate_with(Mode::ReadOnly, vec![rule("mcp(git/*)", Decision::Allow)]);
    assert_eq!(
        g.decide(&mcp_call("mcp__git__status")).decision,
        Decision::Allow
    );
    assert_eq!(
        g.decide(&mcp_call("mcp__git__log")).decision,
        Decision::Allow
    );
    // A different server is a different rule: this is the case that proves the
    // subject is the pair and not the string's prefix.
    assert_eq!(
        g.decide(&mcp_call("mcp__fs__read")).decision,
        Decision::Deny
    );

    // Every server.
    let mut g = gate_with(Mode::ReadOnly, vec![rule("mcp(*)", Decision::Allow)]);
    for name in ["mcp__git__status", "mcp__fs__read", "mcp__srv__tool"] {
        assert_eq!(
            g.decide(&mcp_call(name)).decision,
            Decision::Allow,
            "{name}"
        );
    }

    // A bare `mcp`, which a config may write instead of `mcp(*)`.
    let mut g = gate_with(Mode::ReadOnly, vec![rule("mcp", Decision::Allow)]);
    let v = g.decide(&mcp_call("mcp__git__status"));
    assert_eq!(v.decision, Decision::Allow, "{}", v.reason);
    assert_eq!(v.rule_key.as_deref(), Some("mcp"));

    // A rule for a server that is not this one decides nothing at all.
    let mut g = gate_with(Mode::ReadOnly, vec![rule("mcp(fs/*)", Decision::Allow)]);
    let v = g.decide(&mcp_call("mcp__git__status"));
    assert_eq!(v.decision, Decision::Deny);
    assert_eq!(v.layer, Layer::Mode);
    assert_eq!(v.rule_key, None);

    // The qualified name is a tool name too, so a rule written that way governs
    // the call as any other plain rule does.
    let mut g = gate_with(Mode::ReadOnly, vec![rule("mcp__git__*", Decision::Allow)]);
    assert_eq!(
        g.decide(&mcp_call("mcp__git__status")).decision,
        Decision::Allow
    );
}

/// A deny outranks a weaker allow, the way it does for every other rule: the
/// mechanism is the one already there, so `mcp(*)`'s deny is not opened by an
/// allow that names one tool.
#[test]
fn a_deny_rule_outranks_an_allow_rule_for_mcp() {
    let mut g = gate_with(
        Mode::ReadOnly,
        vec![
            rule("mcp(srv/tool)", Decision::Allow),
            rule("mcp(*)", Decision::Deny),
        ],
    );
    let v = g.decide(&mcp_call("mcp__srv__tool"));
    assert_eq!(v.decision, Decision::Deny, "{}", v.reason);
    assert_eq!(v.rule_key.as_deref(), Some("mcp(*)"));

    // And the other way round: the most specific plain rule wins, so a deny
    // naming one tool is not opened by a bare `mcp` allow.
    let mut g = gate_with(
        Mode::FullAccess,
        vec![
            rule("mcp", Decision::Allow),
            rule("mcp(srv/tool)", Decision::Deny),
        ],
    );
    let v = g.decide(&mcp_call("mcp__srv__tool"));
    assert_eq!(v.decision, Decision::Deny, "{}", v.reason);
    assert_eq!(v.rule_key.as_deref(), Some("mcp(srv/tool)"));
}

/// "Always" on an MCP call covers MCP tools and nothing else: never a shell
/// command, never a file edit, and never a call in a mode that does not ask.
#[test]
fn an_mcp_grant_covers_mcp_and_nothing_else() {
    assert_eq!(
        GrantGroup::for_tool("mcp__srv__tool"),
        Some(GrantGroup::McpFor("srv".to_string()))
    );
    assert_eq!("mcp".parse::<GrantGroup>().unwrap(), GrantGroup::Mcp);
    assert_eq!(GrantGroup::Mcp.as_str(), "mcp");
    assert_eq!(GrantGroup::McpFor("srv".into()).as_str(), "mcp(srv)");

    let mut g = Gate::default();
    assert_eq!(
        g.decide(&mcp_call("mcp__srv__tool")).decision,
        Decision::Ask
    );
    g.grant(GrantGroup::Mcp);
    let v = g.decide(&mcp_call("mcp__srv__tool"));
    assert_eq!(v.decision, Decision::Allow);
    assert_eq!(v.layer, Layer::Grant);
    // The tools it must not open.
    assert_eq!(decide(&mut g, "shell", "ls").decision, Decision::Ask);
    assert_eq!(decide(&mut g, "write_file", "x.rs").decision, Decision::Ask);
    assert_eq!(
        decide(&mut g, "web_fetch", "http://x").decision,
        Decision::Ask
    );

    // A grant never overrides a mode that refuses, nor an explicit rule.
    let mut g = gate_with(Mode::ReadOnly, vec![]);
    g.grant(GrantGroup::Mcp);
    assert_eq!(
        g.decide(&mcp_call("mcp__srv__tool")).decision,
        Decision::Deny
    );
    let mut g = gate_with(Mode::Ask, vec![rule("mcp(srv/tool)", Decision::Deny)]);
    g.grant(GrantGroup::Mcp);
    assert_eq!(
        g.decide(&mcp_call("mcp__srv__tool")).decision,
        Decision::Deny
    );

    // The grant is a flag in the stored set, and a blob from before it existed
    // still loads with it switched off.
    let mut set = GrantSet::default();
    set.grant(GrantGroup::Mcp);
    assert!(set.contains(&GrantGroup::Mcp));
    assert_eq!(set.granted_groups(), vec![GrantGroup::Mcp]);
    let back: GrantSet = serde_json::from_str(&serde_json::to_string(&set).unwrap()).unwrap();
    assert_eq!(back, set);
    let old: GrantSet = serde_json::from_str(r#"{"bash":true}"#).unwrap();
    assert!(
        !old.contains(&GrantGroup::Mcp) && !old.contains(&GrantGroup::McpFor("git".into())),
        "a stored set from before MCP opens no server"
    );
}

/// "Always" on one tool is a statement about one server: the answer the reader
/// gave on `mcp__git__status` opens `git`'s table and leaves every other server
/// asking, because the other server was never on the screen they answered on.
#[test]
fn always_on_one_servers_tool_opens_that_server_only() {
    let mut g = Gate::default();
    g.grant(GrantGroup::McpFor("git".into()));

    let allowed = g.decide(&mcp_call("mcp__git__status"));
    assert_eq!(allowed.decision, Decision::Allow);
    assert_eq!(allowed.layer, Layer::Grant);
    assert_eq!(
        allowed.reason, "session grant: accept all mcp(git)",
        "the reason names the server the grant was given for"
    );
    // A sibling tool of the same server is the same answer.
    assert_eq!(
        g.decide(&mcp_call("mcp__git__log")).decision,
        Decision::Allow
    );

    // Another server is not covered, and neither is another group.
    for name in ["mcp__fs__read", "mcp__srv__tool"] {
        let verdict = g.decide(&mcp_call(name));
        assert_eq!(verdict.decision, Decision::Ask, "{name}");
        assert_eq!(verdict.layer, Layer::Mode, "{name}");
    }
    assert_eq!(decide(&mut g, "shell", "ls").decision, Decision::Ask);
    assert_eq!(decide(&mut g, "write_file", "x.rs").decision, Decision::Ask);
    assert_eq!(
        decide(&mut g, "web_fetch", "http://x").decision,
        Decision::Ask
    );

    // The whole set holds the server by name and nothing else.
    assert!(g.has_grant(&GrantGroup::McpFor("git".into())));
    assert!(!g.has_grant(&GrantGroup::McpFor("fs".into())));
    assert!(
        !g.has_grant(&GrantGroup::Mcp),
        "one server's table is not the whole surface"
    );
    assert_eq!(
        g.grants().granted_groups(),
        vec![GrantGroup::McpFor("git".into())]
    );

    // Two servers are two answers, and revoking one leaves the other.
    g.grant(GrantGroup::McpFor("fs".into()));
    assert_eq!(
        g.decide(&mcp_call("mcp__fs__read")).decision,
        Decision::Allow
    );
    g.revoke_grant(GrantGroup::McpFor("fs".into()));
    assert_eq!(g.decide(&mcp_call("mcp__fs__read")).decision, Decision::Ask);
    assert_eq!(
        g.decide(&mcp_call("mcp__git__status")).decision,
        Decision::Allow,
        "revoking one server's grant does not take the other back"
    );
}

/// A rule naming a server keeps deciding exactly as it did: the per-server grant
/// is a second way to open the same table, not a replacement for the rule, and
/// the rule does not become wider because the grant can be narrower.
#[test]
fn a_rule_for_one_server_still_opens_that_server_only() {
    let mut g = gate_with(Mode::ReadOnly, vec![rule("mcp(git/*)", Decision::Allow)]);
    assert_eq!(
        g.decide(&mcp_call("mcp__git__status")).decision,
        Decision::Allow
    );
    assert_eq!(
        g.decide(&mcp_call("mcp__fs__read")).decision,
        Decision::Deny
    );

    // And a grant given in the same session still cannot widen it.
    g.grant(GrantGroup::McpFor("git".into()));
    let v = g.decide(&mcp_call("mcp__git__status"));
    assert_eq!(v.decision, Decision::Allow);
    assert_eq!(
        v.layer,
        Layer::Rule,
        "the rule decides first, whatever the grant says"
    );
    assert_eq!(
        g.decide(&mcp_call("mcp__fs__read")).decision,
        Decision::Deny
    );
}

/// The field held one boolean before it held names, and a session saved by that
/// build still loads: `true` is read as every server, because that is the surface
/// the flag covered, `false` as none.
#[test]
fn a_stored_mcp_flag_is_read_as_every_server() {
    let open: GrantSet = serde_json::from_str(r#"{"mcp":true}"#).unwrap();
    assert!(open.contains(&GrantGroup::Mcp));
    for server in ["git", "fs", "srv"] {
        assert!(
            open.contains(&GrantGroup::McpFor(server.into())),
            "a flag that meant every server covers {server}"
        );
    }
    assert_eq!(open.granted_groups(), vec![GrantGroup::Mcp]);
    let mut g = Gate::default().with_grants(open);
    assert_eq!(
        g.decide(&mcp_call("mcp__srv__tool")).decision,
        Decision::Allow,
        "a resumed session keeps the answer it was given"
    );

    let closed: GrantSet = serde_json::from_str(r#"{"mcp":false}"#).unwrap();
    assert!(!closed.contains(&GrantGroup::Mcp));
    assert!(!closed.contains(&GrantGroup::McpFor("git".into())));

    // A name this build has never seen is still a server, and covers only itself.
    let named: GrantSet = serde_json::from_str(r#"{"mcp":["git"]}"#).unwrap();
    assert!(named.contains(&GrantGroup::McpFor("git".into())));
    assert!(!named.contains(&GrantGroup::McpFor("fs".into())));
    assert!(!named.contains(&GrantGroup::Mcp));
}

/// What is stored comes back as what was stored, for both shapes the field has:
/// a list of servers round-trips as that list, and the whole surface round-trips
/// as the boolean an older build would write.
#[test]
fn the_grant_set_round_trips_every_shape_of_its_mcp_field() {
    let mut set = GrantSet::default();
    set.grant(GrantGroup::FileEdits);
    set.grant(GrantGroup::McpFor("git".into()));
    set.grant(GrantGroup::McpFor("fs".into()));
    let json = serde_json::to_string(&set).unwrap();
    assert!(
        json.contains(r#""mcp":["fs","git"]"#),
        "the servers are written by name, in one order: {json}"
    );
    let back: GrantSet = serde_json::from_str(&json).unwrap();
    assert_eq!(back, set);
    assert_eq!(
        back.granted_groups(),
        vec![
            GrantGroup::FileEdits,
            GrantGroup::McpFor("fs".into()),
            GrantGroup::McpFor("git".into())
        ]
    );

    let mut every = GrantSet::default();
    every.grant(GrantGroup::Mcp);
    assert_eq!(
        serde_json::to_string(&every).unwrap(),
        r#"{"file_edits":false,"bash":false,"web":false,"mcp":true}"#,
        "the whole surface is the flag an older build knew how to read"
    );
    assert_eq!(
        serde_json::from_str::<GrantSet>(&serde_json::to_string(&every).unwrap()).unwrap(),
        every
    );

    // Nothing granted is an empty list, not a flag: "no server" is not a
    // statement about every server.
    assert_eq!(
        serde_json::to_string(&GrantSet::default()).unwrap(),
        r#"{"file_edits":false,"bash":false,"web":false,"mcp":[]}"#
    );
}

/// A session that revoked the whole surface has revoked it: the named servers go
/// with the flag, so `mcp(*)` taken back cannot keep one server open.
#[test]
fn revoking_every_server_takes_the_names_with_it() {
    let mut set = GrantSet::default();
    set.grant(GrantGroup::McpFor("git".into()));
    set.grant(GrantGroup::Mcp);
    assert!(set.contains(&GrantGroup::Mcp));
    assert!(set.contains(&GrantGroup::McpFor("git".into())));

    set.revoke(GrantGroup::Mcp);
    assert!(!set.contains(&GrantGroup::Mcp));
    assert!(
        !set.contains(&GrantGroup::McpFor("git".into())),
        "the whole surface was revoked, and the names were part of it"
    );
    assert!(set.granted_groups().is_empty());
    assert!(serde_json::from_str::<GrantSet>(&serde_json::to_string(&set).unwrap()).is_ok());
}

/// The record says whose tool it was, and never what was passed to it: the
/// arguments belong to the server's schema, not to this workspace's log.
#[test]
fn the_record_names_the_server_and_the_tool() {
    let mut g = gate_with(Mode::Ask, vec![]);
    let _ = g.decide(
        &CallRequest::new("mcp__git__status")
            .with_args(serde_json::json!({"token": "secret-value"})),
    );
    let record = g.log().last().expect("the decision was logged");
    assert_eq!(record.tool, "mcp__git__status");
    assert_eq!(record.subject_summary, "git/status");
    assert!(
        !serde_json::to_string(record)
            .unwrap()
            .contains("secret-value"),
        "an argument value reached the log"
    );
}
