//! Independent behavior tests for the wire protocol. Written from the
//! documented wire shapes, not from the implementation's internals.

use aivora_protocol::*;
use serde_json::{json, Value};

fn ev(s: &str) -> Event {
    Event::from_json(s).expect("event parses")
}
fn wire(e: &Event) -> Value {
    serde_json::from_str(&e.to_json()).expect("event serializes to JSON")
}
fn round_trip(e: Event) {
    assert_eq!(ev(&e.to_json()), e, "round trip for {}", e.type_tag());
}

#[test]
fn envelope_shape_and_round_trip() {
    let env = Envelope::new(
        "s123",
        7,
        Event::MessageChunk {
            message_id: "m1".into(),
            role: Role::Assistant,
            text: "hi".into(),
        },
    )
    .with_turn(2);
    let v: Value = serde_json::from_str(&env.to_json()).unwrap();
    assert_eq!(v["v"], json!(PROTOCOL_VERSION));
    assert_eq!(v["session"], json!("s123"));
    assert_eq!(v["seq"], json!(7));
    assert_eq!(v["turn"], json!(2));
    assert_eq!(v["origin"], json!("live"));
    assert_eq!(v["event"]["type"], json!("message_chunk"));
    assert_eq!(Envelope::from_json(&env.to_json()).unwrap(), env);
}

#[test]
fn envelope_omits_turn_when_absent_and_marks_replay() {
    let env = Envelope::replay("s", 0, Event::notice("again"));
    let v: Value = serde_json::from_str(&env.to_json()).unwrap();
    assert_eq!(v["origin"], json!("replay"));
    assert!(v.get("turn").is_none());
    assert_eq!(Envelope::from_json(&env.to_json()).unwrap(), env);
    let live = Envelope::new("s", 1, Event::notice("x")).with_origin(Origin::Replay);
    assert_eq!(live.origin, Origin::Replay);
}

#[test]
fn legacy_envelope_without_v_turn_or_origin_parses() {
    let env = Envelope::from_json(
        r#"{"session":"old","seq":3,"event":{"type":"user_message","text":"hey"}}"#,
    )
    .unwrap();
    assert_eq!(env.v, PROTOCOL_VERSION);
    assert_eq!(env.turn, None);
    assert_eq!(env.origin, Origin::Live);
    assert_eq!(env.event, Event::UserMessage { text: "hey".into() });
}

#[test]
fn unknown_envelope_and_event_fields_are_ignored() {
    let env = Envelope::from_json(
        r#"{"v":1,"session":"s","seq":0,"future":true,
            "event":{"type":"assistant_message","text":"x","extra":{"a":1}}}"#,
    )
    .unwrap();
    assert_eq!(env.event, Event::AssistantMessage { text: "x".into() });
}

#[test]
fn unknown_event_type_preserved_verbatim() {
    let e = ev(r#"{"type":"hologram","depth":3,"nested":{"a":[1,2]},"flag":true}"#);
    assert!(e.is_unknown());
    assert_eq!(e.type_tag(), "hologram");
    assert_eq!(
        wire(&e),
        json!({"type":"hologram","depth":3,"nested":{"a":[1,2]},"flag":true})
    );
    round_trip(e);
}

#[test]
fn unknown_enum_values_degrade_instead_of_failing() {
    // Newer producer: unknown origin / role / level / status strings.
    let env = Envelope::from_json(
        r#"{"v":9,"session":"s","seq":0,"origin":"telepathy",
            "event":{"type":"message_chunk","message_id":"m","role":"narrator","text":"t"}}"#,
    )
    .unwrap();
    assert_eq!(env.origin, Origin::Other);
    assert_eq!(
        env.event,
        Event::MessageChunk {
            message_id: "m".into(),
            role: Role::Other,
            text: "t".into()
        }
    );
    assert_eq!(
        ev(r#"{"type":"notice","level":"shout","text":"x"}"#),
        Event::Notice {
            level: NoticeLevel::Other,
            text: "x".into()
        }
    );
    assert_eq!(Origin::parse("replay"), Origin::Replay);
    assert_eq!(Role::parse("tool"), Role::Tool);
    assert_eq!(NoticeLevel::parse("warn"), NoticeLevel::Warning);
    assert_eq!(PlanStatus::parse("done"), PlanStatus::Other);
    assert_eq!(ToolStatus::parse("queued"), ToolStatus::Other);
}

#[test]
fn every_known_event_variant_round_trips() {
    for e in [
        Event::TurnStarted { turn: 1 },
        Event::UserMessage { text: "u".into() },
        Event::AssistantMessage { text: "a".into() },
        Event::MessageStarted {
            message_id: "m".into(),
            role: Role::Assistant,
        },
        Event::MessageChunk {
            message_id: "m".into(),
            role: Role::Assistant,
            text: "c".into(),
        },
        Event::MessageEnded {
            message_id: "m".into(),
        },
        Event::ThoughtChunk {
            message_id: "m".into(),
            text: "thinking".into(),
        },
        Event::ToolCall {
            id: "c1".into(),
            name: "read".into(),
            arguments: json!({"path":"a.rs"}),
        },
        Event::ToolCallState {
            id: "c1".into(),
            name: "bash".into(),
            kind: ToolKind::Execute,
            status: ToolStatus::InProgress,
        },
        Event::ToolGate {
            id: "c1".into(),
            name: "write".into(),
            decision: "ask".into(),
        },
        Event::ToolResult {
            id: "c1".into(),
            name: "bash".into(),
            ok: true,
            output: "done".into(),
        },
        Event::Usage {
            usage: Usage::new(10, 5, 2),
        },
        Event::notice_with_level(NoticeLevel::Warning, "heads up"),
        Event::Plan {
            entries: vec![
                PlanEntry::new("read", PlanStatus::Completed),
                PlanEntry::new("fix", PlanStatus::InProgress),
                PlanEntry::new("test", PlanStatus::Pending),
            ],
        },
        Event::TurnEnded {
            turn: 1,
            stop: "end_turn".into(),
        },
        Event::TurnFinished {
            stop: StopReason::Error,
            error: Some("down".into()),
        },
        Event::TurnFinished {
            stop: StopReason::Cancelled,
            error: None,
        },
    ] {
        round_trip(e);
    }
}

#[test]
fn malformed_events_are_errors_not_panics() {
    assert!(Event::from_json(r#""just a string""#).is_err());
    assert!(Event::from_json(r#"{"text":"no type"}"#).is_err());
    assert!(Event::from_json(r#"{"type":42}"#).is_err());
    assert!(Envelope::from_json(r#"{"v":1,"event":{"type":"notice","text":"x"}}"#).is_err());
}

#[test]
fn usage_wire_flat_and_legacy_forms_agree() {
    let legacy =
        ev(r#"{"type":"usage","usage":{"input_tokens":10,"output_tokens":5,"cached_tokens":2}}"#);
    let flat = ev(r#"{"type":"usage","input_tokens":10,"output_tokens":5,
            "cached_input_tokens":2,"total_tokens":15,"reasoning_tokens":3}"#);
    assert_eq!(legacy, flat);
    let v = wire(&legacy);
    assert_eq!(v["cached_input_tokens"], json!(2));
    assert_eq!(v["total_tokens"], json!(15));
    assert!(v.get("usage").is_none(), "wire form is flat");
    // Standalone Usage: new spelling out, old spelling in.
    let u: Usage =
        serde_json::from_str(r#"{"input_tokens":1,"output_tokens":2,"cached_tokens":3}"#).unwrap();
    assert_eq!(u, Usage::new(1, 2, 3));
    let s = serde_json::to_string(&u).unwrap();
    assert!(s.contains("cached_input_tokens"), "got {s}");
}

#[test]
fn usage_math_saturates_and_accumulates() {
    let mut total = Usage::default();
    assert!(total.is_zero());
    total.accumulate(&Usage::new(10, 5, 2));
    total.accumulate(&Usage::new(3, 1, 0));
    assert_eq!(total, Usage::new(13, 6, 2));
    assert_eq!(total.total_tokens(), 19, "cached is a subset of input");
    assert_eq!(Usage::new(u64::MAX, 1, 0).total_tokens(), u64::MAX);
    assert_eq!(ResultUsage::from(&total), ResultUsage::new(13, 6));
    assert_eq!(ResultUsage::from(total).total_tokens, 19);
}

#[test]
fn tool_call_announcement_vs_state_discrimination() {
    // With arguments: the announcement form; kind inferred, pending.
    let ann = Event::ToolCall {
        id: "c1".into(),
        name: "run_bash".into(),
        arguments: json!({"command": "ls"}),
    };
    let v = wire(&ann);
    assert_eq!(v["kind"], json!("execute"));
    assert_eq!(v["status"], json!("pending"));
    round_trip(ann);
    // Without arguments: the explicit state form.
    let state =
        ev(r#"{"type":"tool_call","id":"c1","name":"anything","kind":"fetch","status":"failed"}"#);
    assert_eq!(
        state,
        Event::ToolCallState {
            id: "c1".into(),
            name: "anything".into(),
            kind: ToolKind::Fetch,
            status: ToolStatus::Failed,
        }
    );
    // Legacy state form with neither kind nor status: infer + pending.
    let bare = ev(r#"{"type":"tool_call","id":"c2","name":"grep_search"}"#);
    assert_eq!(
        bare,
        Event::ToolCallState {
            id: "c2".into(),
            name: "grep_search".into(),
            kind: ToolKind::Search,
            status: ToolStatus::Pending,
        }
    );
}

#[test]
fn tool_result_dual_shape_and_preview_truncation() {
    let long = "é".repeat(OUTPUT_PREVIEW_MAX_CHARS + 50);
    let e = Event::ToolResult {
        id: "c".into(),
        name: "bash".into(),
        ok: false,
        output: long,
    };
    let v = wire(&e);
    assert_eq!(v["is_error"], json!(true));
    assert_eq!(v["ok"], json!(false));
    let preview = v["output_preview"].as_str().unwrap();
    assert_eq!(
        preview.chars().count(),
        OUTPUT_PREVIEW_MAX_CHARS + 1,
        "512 chars + ellipsis"
    );
    assert!(preview.ends_with('…'));
    round_trip(e);
    // Short output is not truncated and carries no ellipsis.
    let short = Event::ToolResult {
        id: "c".into(),
        name: "ls".into(),
        ok: true,
        output: "a".into(),
    };
    assert_eq!(wire(&short)["output_preview"], json!("a"));
    assert_eq!(wire(&short)["is_error"], json!(false));
    // Foreign consumer form: only is_error + output_preview.
    assert_eq!(
        ev(
            r#"{"type":"tool_result","id":"c","name":"bash","is_error":true,"output_preview":"boom"}"#
        ),
        Event::ToolResult {
            id: "c".into(),
            name: "bash".into(),
            ok: false,
            output: "boom".into()
        }
    );
}

#[test]
fn turn_ended_legacy_and_explicit_forms() {
    // Legacy: turn + raw stop string, preserved verbatim.
    let legacy = ev(r#"{"type":"turn_ended","turn":4,"stop":"max_rounds"}"#);
    assert_eq!(
        legacy,
        Event::TurnEnded {
            turn: 4,
            stop: "max_rounds".into()
        }
    );
    round_trip(legacy);
    // Explicit: typed stop, optional error, no turn field.
    let explicit = ev(r#"{"type":"turn_ended","stop":"refusal"}"#);
    assert_eq!(
        explicit,
        Event::TurnFinished {
            stop: StopReason::Refusal,
            error: None
        }
    );
    assert!(wire(&explicit).get("error").is_none());
    let with_err = ev(r#"{"type":"turn_ended","turn":2,"stop":"error","error":"provider down"}"#);
    assert_eq!(
        with_err,
        Event::TurnFinished {
            stop: StopReason::Error,
            error: Some("provider down".into())
        }
    );
}

#[test]
fn notice_and_plan_defaults_on_read() {
    assert_eq!(
        ev(r#"{"type":"notice","text":"old"}"#),
        Event::notice("old")
    );
    let plan =
        ev(r#"{"type":"plan","entries":[{"content":"a"},{"content":"b","status":"completed"}]}"#);
    assert_eq!(
        plan,
        Event::Plan {
            entries: vec![
                PlanEntry::new("a", PlanStatus::Pending),
                PlanEntry::new("b", PlanStatus::Completed),
            ]
        }
    );
    assert_eq!(ev(r#"{"type":"plan"}"#), Event::Plan { entries: vec![] });
}

#[test]
fn a_plan_offered_for_approval_carries_its_words_and_its_steps() {
    let event = ev(
        r#"{"type":"plan_ready","plan":"add a settings row","todos":[{"content":"write it","status":"in_progress"}]}"#,
    );
    assert_eq!(
        event,
        Event::PlanReady {
            plan: "add a settings row".to_string(),
            todos: vec![PlanEntry::new("write it", PlanStatus::InProgress)],
        }
    );
    // An older surface's reading of a plan_ready it does not know, and a plan
    // with nothing recorded yet, are both readable rather than refused.
    assert_eq!(
        ev(r#"{"type":"plan_ready"}"#),
        Event::PlanReady {
            plan: String::new(),
            todos: vec![],
        }
    );
    assert_eq!(
        serde_json::to_value(ev(r#"{"type":"mode_changed","mode":"plan"}"#))
            .expect("re-serializes"),
        json!({"type": "mode_changed", "mode": "plan"})
    );
}

#[test]
fn stop_reason_parsing_table() {
    for (s, want) in [
        ("end_turn", StopReason::EndTurn),
        ("max_tokens", StopReason::MaxTokens),
        ("max_turn_requests", StopReason::MaxTurnRequests),
        ("max_rounds", StopReason::MaxTurnRequests), // older spelling
        ("refusal", StopReason::Refusal),
        ("cancelled", StopReason::Cancelled),
        ("canceled", StopReason::Cancelled),
        ("error", StopReason::Error),
        ("repeat_loop", StopReason::RepeatLoop),
        ("other", StopReason::Other),
        ("brand_new_reason", StopReason::Other),
        ("", StopReason::Other),
    ] {
        assert_eq!(StopReason::parse(s), want, "parse {s:?}");
        assert_eq!(s.parse::<StopReason>().unwrap(), want);
    }
    for r in [
        StopReason::EndTurn,
        StopReason::MaxTokens,
        StopReason::MaxTurnRequests,
        StopReason::Refusal,
        StopReason::Cancelled,
        StopReason::RepeatLoop,
        StopReason::Error,
    ] {
        assert_eq!(StopReason::parse(r.as_str()), r);
        assert_eq!(
            serde_json::from_str::<StopReason>(&format!("\"{}\"", r.as_str())).unwrap(),
            r
        );
    }
    assert!(StopReason::EndTurn.is_completed());
    assert!(!StopReason::MaxTokens.is_completed());
}

#[test]
fn stop_reason_exit_codes() {
    assert_eq!(StopReason::EndTurn.exit_code(), EXIT_COMPLETED);
    assert_eq!(StopReason::Cancelled.exit_code(), EXIT_CANCELLED);
    for r in [
        StopReason::MaxTokens,
        StopReason::MaxTurnRequests,
        StopReason::Refusal,
        StopReason::Error,
        StopReason::Other,
    ] {
        assert_eq!(r.exit_code(), EXIT_FAILED, "{r:?}");
    }
    assert_eq!(
        (EXIT_COMPLETED, EXIT_FAILED, EXIT_USAGE, EXIT_CANCELLED),
        (0, 1, 2, 130)
    );
}

#[test]
fn print_result_completed_shape() {
    let r = PrintResult::completed("s1", "done", ResultUsage::new(120, 40));
    let v: Value = serde_json::from_str(&r.to_json()).unwrap();
    assert_eq!(
        v,
        json!({
            "type": "result", "session": "s1", "stop": "end_turn", "text": "done",
            "usage": {"input_tokens": 120, "output_tokens": 40, "total_tokens": 160},
            "error": null, "exit_code": 0
        })
    );
    assert_eq!(PrintResult::from_json(&r.to_json()).unwrap(), r);
}

#[test]
fn print_result_constructors_and_exit_codes() {
    let u = ResultUsage::new(10, 5);
    let failed = PrintResult::failed("s", "partial", u, "provider down");
    assert_eq!(failed.stop, StopReason::Error);
    assert_eq!(failed.exit_code, 1);
    assert_eq!(failed.error.as_deref(), Some("provider down"));

    let capped = PrintResult::incomplete("s", StopReason::MaxTurnRequests, "partial", u);
    assert_eq!(capped.exit_code, 1);
    assert_eq!(capped.error, None);

    let cancelled = PrintResult::cancelled("s", "", u);
    assert_eq!(cancelled.exit_code, 130);
    assert_eq!(cancelled.error, None);

    let usage = PrintResult::usage_error("s", "missing --model");
    assert_eq!(usage.exit_code, 2);
    assert_eq!(usage.text, "");
    assert_eq!(usage.usage, ResultUsage::default());

    // An error message forces failure even on a completed stop;
    // cancellation wins over an error message.
    let weird = PrintResult::new("s", StopReason::EndTurn, "done?", u, Some("late".into()));
    assert_eq!(weird.exit_code, 1);
    let cancelled_err =
        PrintResult::new("s", StopReason::Cancelled, "", u, Some("cancelled".into()));
    assert_eq!(cancelled_err.exit_code, 130);
}

#[test]
fn print_result_legacy_read_defaults() {
    let r = PrintResult::from_json(r#"{"session":"s","stop":"max_rounds","text":"x"}"#).unwrap();
    assert_eq!(r.kind, "result");
    assert_eq!(r.stop, StopReason::MaxTurnRequests);
    assert_eq!(r.error, None);
    assert_eq!(r.usage, ResultUsage::default());
}

#[test]
fn tool_kind_from_name_is_token_based() {
    for (name, want) in [
        // The name the model is offered, and the spelling stored sessions and
        // old exports still carry: both are reads on the wire.
        ("read_file", ToolKind::Read),
        ("read", ToolKind::Read),
        // The six readers the whole-name arm carries, so a session JSON or
        // JSONL export does not file them under `other`. They match as a whole
        // name, because the token loop returns on the first token it knows:
        // `count_file` has none, and `sed_replace` would read as `sed`.
        ("read_lines", ToolKind::Read),
        ("read_start", ToolKind::Read),
        ("read_end", ToolKind::Read),
        ("read_numbered", ToolKind::Read),
        ("count_file", ToolKind::Read),
        ("list_symbols", ToolKind::Read),
        ("sed_replace", ToolKind::Edit),
        ("outline_edit", ToolKind::Edit),
        ("tail_scale", ToolKind::Other),
        ("write_file", ToolKind::Edit),
        ("write", ToolKind::Edit),
        ("edit_file", ToolKind::Edit),
        ("edit", ToolKind::Edit),
        ("delete_file", ToolKind::Delete),
        ("rename_file", ToolKind::Move),
        // The write-side surface, matched as whole names: the edits, the delete
        // and the move each land in the kind the stream already has for them.
        ("make_dir", ToolKind::Edit),
        ("copy_path", ToolKind::Edit),
        ("stamp_path", ToolKind::Edit),
        ("write_many_files", ToolKind::Edit),
        ("delete_path", ToolKind::Delete),
        ("move_path", ToolKind::Move),
        // Job control acts on a running command, so it is an execute on the wire
        // — matched as a whole name, or `job_list` would read as `list`.
        ("job_output", ToolKind::Execute),
        ("job_list", ToolKind::Execute),
        ("job_stop", ToolKind::Execute),
        ("search_text", ToolKind::Search),
        ("grep", ToolKind::Search),
        ("find_files", ToolKind::Search),
        ("glob", ToolKind::Search),
        ("list_dir", ToolKind::Read),
        ("ls", ToolKind::Read),
        ("shell", ToolKind::Execute),
        ("bash", ToolKind::Execute),
        ("run_command", ToolKind::Execute),
        ("fetch_url", ToolKind::Fetch),
        ("think", ToolKind::Think),
        ("update_todos", ToolKind::Other),
        ("todo", ToolKind::Other),
        ("thread_dump", ToolKind::Other), // no substring false positive
        ("already", ToolKind::Other),
    ] {
        assert_eq!(ToolKind::from_tool_name(name), want, "{name}");
    }
    assert_eq!(ToolKind::parse("execute"), ToolKind::Execute);
    assert_eq!(ToolKind::parse("dance"), ToolKind::Other);
}

#[test]
fn client_command_wire_shapes() {
    let cases = [
        (
            ClientCommand::Prompt {
                session: "s1".to_string(),
                content: "hello".to_string(),
            },
            json!({"type": "prompt", "session": "s1", "content": "hello"}),
        ),
        (
            ClientCommand::Cancel {
                session: "s1".to_string(),
            },
            json!({"type": "cancel", "session": "s1"}),
        ),
        (
            ClientCommand::ApprovalResponse {
                id: "i1".to_string(),
                outcome: ApprovalOutcome::Always,
            },
            json!({"type": "approval_response", "id": "i1", "outcome": "always"}),
        ),
        (
            ClientCommand::Steer {
                session: "s1".to_string(),
                content: "also check the tests".to_string(),
            },
            json!({"type": "steer", "session": "s1", "content": "also check the tests"}),
        ),
        (
            ClientCommand::FollowUp {
                session: "s1".to_string(),
                content: "and then the changelog".to_string(),
            },
            json!({"type": "follow_up", "session": "s1", "content": "and then the changelog"}),
        ),
        (
            ClientCommand::PlanDecision {
                session: "s1".to_string(),
                decision: PlanDecision::Run,
            },
            json!({"type": "plan_decision", "session": "s1", "decision": "run"}),
        ),
        (
            ClientCommand::PlanDecision {
                session: "s1".to_string(),
                decision: PlanDecision::Revise {
                    feedback: "one step per crate".to_string(),
                },
            },
            json!({
                "type": "plan_decision",
                "session": "s1",
                "decision": {"revise": {"feedback": "one step per crate"}}
            }),
        ),
        (
            ClientCommand::PlanDecision {
                session: "s1".to_string(),
                decision: PlanDecision::Cancel,
            },
            json!({"type": "plan_decision", "session": "s1", "decision": "cancel"}),
        ),
    ];
    for (command, wire_value) in cases {
        let encoded = serde_json::to_value(&command).expect("command serializes");
        assert_eq!(encoded, wire_value, "{command:?}");
        let decoded: ClientCommand = serde_json::from_value(encoded).expect("command parses");
        assert_eq!(decoded, command);
    }
}

#[test]
fn prompt_request_maps_to_its_command() {
    let request = PromptRequest {
        session: "s1".to_string(),
        content: "hi".to_string(),
    };
    assert_eq!(
        ClientCommand::from(request.clone()),
        ClientCommand::Prompt {
            session: "s1".to_string(),
            content: "hi".to_string(),
        }
    );
    assert_eq!(
        serde_json::to_value(&request).expect("request serializes"),
        json!({"session": "s1", "content": "hi"})
    );
}

#[test]
fn approval_outcome_wire_names() {
    for (outcome, name) in [
        (ApprovalOutcome::Once, "once"),
        (ApprovalOutcome::Always, "always"),
        (ApprovalOutcome::Deny, "deny"),
    ] {
        assert_eq!(outcome.as_str(), name);
        assert_eq!(
            serde_json::to_value(outcome).expect("outcome serializes"),
            json!(name)
        );
    }
}
