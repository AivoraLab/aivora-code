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
    for tool in ["read", "grep", "glob", "ls", "todo"] {
        assert_eq!(
            decide(&mut g, tool, "x").decision,
            Decision::Allow,
            "{tool}"
        );
    }
    for tool in ["write", "edit", "bash", "web_fetch", "mystery_tool"] {
        let v = decide(&mut g, tool, "x");
        assert_eq!(v.decision, Decision::Ask, "{tool}");
        assert_eq!(v.layer, Layer::Mode);
    }
}

#[test]
fn full_access_allows_everything_but_blocklist() {
    let mut g = gate_with(Mode::FullAccess, vec![]);
    assert_eq!(
        decide(&mut g, "write", "/etc/passwd").decision,
        Decision::Allow
    );
    assert_eq!(
        decide(&mut g, "bash", "rm -rf ./build").decision,
        Decision::Allow
    );
    assert_eq!(
        decide(&mut g, "mystery_tool", "x").decision,
        Decision::Allow
    );
    let v = decide(&mut g, "bash", "rm -rf /");
    assert_eq!(v.decision, Decision::Deny);
    assert_eq!(v.layer, Layer::Blocklist);
}

#[test]
fn read_only_and_plan_modes_deny_writes_web_and_unknown() {
    for mode in [Mode::ReadOnly, Mode::Plan] {
        let mut g = gate_with(mode, vec![]);
        assert!(mode.is_read_only());
        assert_eq!(decide(&mut g, "read", "a.rs").decision, Decision::Allow);
        assert_eq!(decide(&mut g, "todo", "").decision, Decision::Allow);
        assert_eq!(decide(&mut g, "write", "a.rs").decision, Decision::Deny);
        assert_eq!(decide(&mut g, "edit", "a.rs").decision, Decision::Deny);
        assert_eq!(
            decide(&mut g, "web_fetch", "https://example.com").decision,
            Decision::Deny
        );
        assert_eq!(decide(&mut g, "mystery_tool", "x").decision, Decision::Deny);
        // Bash with no command to inspect cannot be waved through.
        assert_eq!(g.decide(&CallRequest::new("bash")).decision, Decision::Deny);
    }
}

/// Issue #13 adds seven read-only text tools. The gate must classify every one
/// as a read, so read-only and plan modes allow it, and the fail-closed default
/// for an unknown name must stay exactly where it was.
#[test]
fn new_read_only_text_tools_classify_as_read() {
    for tool in ["slice", "head", "tail", "nl", "wc", "sed", "outline"] {
        assert_eq!(classify_tool(tool), ToolKind::Read, "{tool}");
    }
    // The classifier lowercases first for every other read tool, so it does
    // for these too: a model spelling them with a capital is still a read.
    assert_eq!(classify_tool("Slice"), ToolKind::Read);
    assert_eq!(classify_tool("OUTLINE"), ToolKind::Read);
    // An unknown tool is still unknown, and still denied in read-only mode.
    assert_eq!(classify_tool("teleport"), ToolKind::Unknown);
}

/// A read-only tool needs no grant and no prompt: read-only mode, plan mode and
/// ask mode all allow it, and it belongs to no grant group, so nothing about it
/// is ever remembered by the session.
#[test]
fn new_read_only_text_tools_are_allowed_without_a_grant() {
    let tools = ["slice", "head", "tail", "nl", "wc", "sed", "outline"];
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
            decide(&mut g, "bash", cmd).decision,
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
            decide(&mut g, "bash", cmd).decision,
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
            decide(&mut g, "bash", cmd).decision,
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
        decide(&mut g, "write", &inside.to_string_lossy()).decision,
        Decision::Allow
    );
    assert_eq!(
        decide(&mut g, "edit", &root.to_string_lossy()).decision,
        Decision::Allow
    );
    // Outside the root asks; a sibling sharing a name prefix is outside.
    let sibling = format!("{}-evil/x.rs", root.to_string_lossy());
    assert_eq!(decide(&mut g, "write", &sibling).decision, Decision::Ask);
    assert_eq!(
        decide(&mut g, "write", "/definitely/elsewhere/x.rs").decision,
        Decision::Ask
    );
    // No path at all asks.
    assert_eq!(g.decide(&CallRequest::new("write")).decision, Decision::Ask);
    // Bash and web still ask; reads are free.
    assert_eq!(decide(&mut g, "bash", "ls").decision, Decision::Ask);
    assert_eq!(
        decide(&mut g, "web_fetch", "https://example.com").decision,
        Decision::Ask
    );
    assert_eq!(decide(&mut g, "read", "x").decision, Decision::Allow);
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
            decide(&mut g, "write", &p.to_string_lossy()).decision,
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
    assert_eq!(decide(&mut g, "write_file", "x").decision, Decision::Ask);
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
    assert_eq!(GrantGroup::for_tool("edit"), Some(GrantGroup::FileEdits));
    assert_eq!(GrantGroup::for_tool("bash"), Some(GrantGroup::Bash));
    assert_eq!(GrantGroup::for_tool("web_fetch"), Some(GrantGroup::Web));
    assert_eq!(GrantGroup::for_tool("read"), None);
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
        let mut g = gate_with(Mode::FullAccess, vec![rule("bash(*)", Decision::Allow)]);
        let v = decide(&mut g, "bash", cmd);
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
    assert_eq!(decide(&mut g, "bash", "ls").decision, Decision::Ask);
    g.grant(GrantGroup::Bash);
    let v = decide(&mut g, "bash", "ls");
    assert_eq!(v.decision, Decision::Allow);
    assert_eq!(v.layer, Layer::Grant);
    // Other groups unaffected.
    assert_eq!(decide(&mut g, "write", "x.rs").decision, Decision::Ask);
    g.revoke_grant(GrantGroup::Bash);
    assert_eq!(decide(&mut g, "bash", "ls").decision, Decision::Ask);

    // A grant never overrides an explicit rule...
    let mut g2 = gate_with(Mode::Ask, vec![rule("bash", Decision::Deny)]);
    g2.grant(GrantGroup::Bash);
    assert_eq!(decide(&mut g2, "bash", "ls").decision, Decision::Deny);
    // ...nor read-only mode...
    let mut g3 = gate_with(Mode::ReadOnly, vec![]);
    g3.grant(GrantGroup::FileEdits);
    assert_eq!(decide(&mut g3, "write", "x.rs").decision, Decision::Deny);
    // ...nor the blocklist.
    let mut g4 = Gate::default();
    g4.grant(GrantGroup::Bash);
    assert_eq!(decide(&mut g4, "bash", "rm -rf /").decision, Decision::Deny);
}

#[test]
fn grant_set_serializes_for_session_storage() {
    let mut set = GrantSet::default();
    set.grant(GrantGroup::FileEdits);
    set.grant(GrantGroup::Web);
    assert!(set.contains(GrantGroup::FileEdits));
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
    assert!(g.has_grant(GrantGroup::Web));
}

// -------------------------------------------------------------- approver

#[test]
fn approver_answer_decides_and_is_recorded() {
    let mut g = Gate::default();
    let mut yes = |_: &CallRequest, _: &Verdict| true;
    let v = g.decide_with_approver(&req("write", "x.rs"), Some(&mut yes));
    assert_eq!(v.decision, Decision::Allow);
    assert_eq!(v.layer, Layer::Approver);
    assert_eq!(g.log().last().unwrap().approved, Some(true));

    let mut no = |_: &CallRequest, _: &Verdict| false;
    let v = g.decide_with_approver(&req("write", "x.rs"), Some(&mut no));
    assert_eq!(v.decision, Decision::Deny);
    assert_eq!(g.log().last().unwrap().approved, Some(false));

    // Approver is not consulted for allow/deny verdicts.
    let mut calls = 0;
    let mut counting = |_: &CallRequest, _: &Verdict| {
        calls += 1;
        true
    };
    let v = g.decide_with_approver(&req("read", "x.rs"), Some(&mut counting));
    assert_eq!(v.decision, Decision::Allow);
    assert_eq!(calls, 0);
}

#[test]
fn no_approver_turns_ask_into_explained_deny() {
    let mut g = Gate::default();
    g.set_approver_available(false);
    let v = decide(&mut g, "bash", "cargo test");
    assert_eq!(v.decision, Decision::Deny);
    assert_eq!(v.layer, Layer::NoApprover);
    assert!(v.reason.contains("no approver"), "{}", v.reason);
    assert!(
        v.reason.contains("bash(cargo*)"),
        "hint names a rule: {}",
        v.reason
    );
    assert!(v.reason.contains("--yes"), "{}", v.reason);
    assert_eq!(g.log().last().unwrap().approved, Some(false));
    // Reads still pass without an approver.
    assert_eq!(decide(&mut g, "read", "x.rs").decision, Decision::Allow);
}

#[test]
fn unresolved_ask_is_returned_when_approver_may_exist() {
    let mut g = Gate::default();
    let v = decide(&mut g, "write", "x.rs");
    assert_eq!(v.decision, Decision::Ask);
    assert_eq!(g.log().last().unwrap().approved, None);
}

// ---------------------------------------------------------------- records

#[test]
fn decision_record_shape_and_no_secrets() {
    let mut g = Gate::default();
    let request = CallRequest::new("bash")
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
    assert_eq!(record.tool, "bash");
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
        &CallRequest::new("grep").with_args(serde_json::json!({"pattern": "sekrit-pattern"})),
    );
    assert!(
        !v.subject_summary.contains("sekrit-pattern"),
        "{}",
        v.subject_summary
    );
    // Bash: program names only.
    let v = decide(
        &mut g,
        "bash",
        "curl -H 'Authorization: Bearer abc123' https://x.test",
    );
    assert_eq!(v.subject_summary, "curl");
    // File tools: the path is the subject.
    let v = decide(&mut g, "write", "src/main.rs");
    assert_eq!(v.subject_summary, "src/main.rs");
}

#[test]
fn decide_logged_writes_jsonl_and_fails_closed() {
    let dir = temp_dir("log");
    let path = dir.join("nested").join("decisions.jsonl");
    let mut g = Gate::default();
    let v = g
        .decide_logged(&req("read", "a.rs"), None, Some(&path))
        .unwrap();
    assert_eq!(v.decision, Decision::Allow);
    let text = std::fs::read_to_string(&path).unwrap();
    let line: serde_json::Value = serde_json::from_str(text.trim()).unwrap();
    assert_eq!(line["tool"], serde_json::json!("read"));
    assert_eq!(line["decision"], serde_json::json!("allow"));

    // Unwritable log path (parent is a file): Err, no verdict, and the
    // in-memory log does not pretend the decision was recorded.
    let blocker = dir.join("blocker");
    std::fs::write(&blocker, "x").unwrap();
    let before = g.log().len();
    let result = g.decide_logged(&req("read", "a.rs"), None, Some(&blocker.join("x.jsonl")));
    assert!(result.is_err());
    assert_eq!(g.log().len(), before);
    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn legacy_check_and_record_still_work() {
    let mut g = Gate::default();
    assert_eq!(g.check("read"), Decision::Allow);
    assert_eq!(g.check("bash"), Decision::Ask);
    g.set_approver_available(false);
    assert_eq!(g.check("bash"), Decision::Deny);
    g.record("bash", Decision::Ask, Some(true));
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
    assert_eq!(classify_tool("read"), ToolKind::Read);
    assert_eq!(classify_tool("GREP"), ToolKind::Search);
    assert_eq!(classify_tool("ls"), ToolKind::List);
    assert_eq!(classify_tool("todo"), ToolKind::Todo);
    assert_eq!(classify_tool("edit"), ToolKind::Write);
    assert_eq!(classify_tool("bash"), ToolKind::Bash);
    assert_eq!(classify_tool("fetch_url"), ToolKind::Web);
    assert_eq!(classify_tool("teleport"), ToolKind::Unknown);
}

#[test]
fn subject_extraction_from_args_by_tool() {
    let r = CallRequest::new("bash").with_args(serde_json::json!({"command": "ls -la"}));
    assert_eq!(r.subject.as_deref(), Some("ls -la"));
    let r =
        CallRequest::new("write").with_args(serde_json::json!({"path": "a.rs", "content": "x"}));
    assert_eq!(r.subject.as_deref(), Some("a.rs"));
    // An explicitly set subject is not overwritten by args.
    let r = CallRequest::new("bash")
        .with_subject("ls")
        .with_args(serde_json::json!({"command": "rm x"}));
    assert_eq!(r.subject.as_deref(), Some("ls"));
}
