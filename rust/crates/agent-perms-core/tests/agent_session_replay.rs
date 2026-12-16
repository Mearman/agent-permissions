#![allow(missing_docs, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use agent_perms_core::api::{
    SuggestOptions, replay_agent_session, replay_native_session, suggest_agent_session,
};
use agent_perms_core::replay::{
    RecordedOutcome, parse_agent_session_transcript, parse_native_session_transcript,
};
use agent_session::{
    AgentSession, BuiltinHarness, ConvertOptions, HarnessName, LowerOptions, PortableEngine,
    TunnelPolicy,
};
use serde_json::{Value, json};

fn build_harness_session(harness: BuiltinHarness) -> Value {
    let slug = harness.as_str();
    let bash_tool = match harness {
        BuiltinHarness::Agy => "run_command",
        BuiltinHarness::Codex => "shell",
        _ => "Bash",
    };
    let write_tool = match harness {
        BuiltinHarness::Agy => "write_to_file",
        BuiltinHarness::Codex
        | BuiltinHarness::Pi
        | BuiltinHarness::Kilo
        | BuiltinHarness::Strix => "write",
        _ => "Write",
    };

    json!({
        "spec_version": "1.0.0",
        "session": {
            "id": format!("as-{slug}-test-session"),
            "title": format!("Test session for {slug}"),
            "created_at": "2026-10-10T10:00:00Z",
            "updated_at": "2026-10-10T10:05:00Z",
            "workspace": {
                "cwd": "/workspace/app",
                "git": {
                    "branch": "main"
                }
            },
            "origin": {
                "harness": slug,
                "native_session_id": format!("{slug}-native-1")
            }
        },
        "streams": [
            {
                "id": "main",
                "kind": "main",
                "depth": 0,
                "status": "idle"
            }
        ],
        "entries": [
            {
                "id": "e1",
                "stream_id": "main",
                "seq": 0,
                "kind": "user_message",
                "timestamp": "2026-10-10T10:00:00Z",
                "content": [{ "type": "text", "text": "Run tests and update README" }],
                "origin": { "harness": slug, "native_id": "n0", "native_type": "user" }
            },
            {
                "id": "e2",
                "stream_id": "main",
                "seq": 1,
                "parent_id": "e1",
                "kind": "assistant_message",
                "timestamp": "2026-10-10T10:01:00Z",
                "content": [
                    {
                        "type": "tool_call",
                        "call_id": "call_git_1",
                        "name": bash_tool,
                        "canonical_tool": "shell",
                        "arguments": { "command": "git status" }
                    },
                    {
                        "type": "tool_call",
                        "call_id": "call_git_2",
                        "name": bash_tool,
                        "canonical_tool": "shell",
                        "arguments": { "command": "git diff --stat" }
                    },
                    {
                        "type": "tool_call",
                        "call_id": "call_secret_write",
                        "name": write_tool,
                        "canonical_tool": "write_file",
                        "arguments": { "file_path": "./secrets/token.txt" }
                    }
                ],
                "origin": { "harness": slug, "native_id": "n1", "native_type": "assistant" }
            },
            {
                "id": "e3",
                "stream_id": "main",
                "seq": 2,
                "parent_id": "e2",
                "kind": "tool_execution",
                "timestamp": "2026-10-10T10:01:05Z",
                "call_id": "call_git_1",
                "tool_name": bash_tool,
                "canonical_tool": "shell",
                "status": "completed",
                "is_error": false,
                "origin": { "harness": slug, "native_id": "n2", "native_type": "tool_exec" }
            },
            {
                "id": "e4",
                "stream_id": "main",
                "seq": 3,
                "parent_id": "e3",
                "kind": "tool_execution",
                "timestamp": "2026-10-10T10:01:10Z",
                "call_id": "call_git_2",
                "tool_name": bash_tool,
                "canonical_tool": "shell",
                "status": "completed",
                "is_error": false,
                "origin": { "harness": slug, "native_id": "n3", "native_type": "tool_exec" }
            },
            {
                "id": "e5",
                "stream_id": "main",
                "seq": 4,
                "parent_id": "e4",
                "kind": "tool_execution",
                "timestamp": "2026-10-10T10:01:15Z",
                "call_id": "call_secret_write",
                "tool_name": write_tool,
                "canonical_tool": "write_file",
                "status": "rejected",
                "is_error": true,
                "content": [
                    { "type": "text", "text": "Permission to use Write has been denied by policy." }
                ],
                "origin": { "harness": slug, "native_id": "n4", "native_type": "tool_exec" }
            }
        ]
    })
}

#[test]
fn replays_and_suggests_across_all_seven_builtin_harnesses() {
    let engine = PortableEngine::new();
    let policy_json = json!({
        "defaultMode": "restricted",
        "rules": [
            {
                "tool": "Bash",
                "pattern": "git:*",
                "tier": "allow"
            },
            {
                "tool": "Write",
                "pattern": "./secrets/**",
                "tier": "deny",
                "when": {
                    "cwd": "/workspace/**",
                    "branch": "main"
                }
            }
        ]
    });

    let harnesses = [
        BuiltinHarness::Codex,
        BuiltinHarness::ClaudeCode,
        BuiltinHarness::Agy,
        BuiltinHarness::Pi,
        BuiltinHarness::T3Code,
        BuiltinHarness::Strix,
        BuiltinHarness::Kilo,
    ];

    for harness in harnesses {
        let session_val = build_harness_session(harness);
        let session: AgentSession = engine
            .parse_session(&serde_json::to_string(&session_val).unwrap())
            .unwrap_or_else(|e| panic!("{}: failed parsing session: {e}", harness.as_str()));

        // 1. Canonical AgentSession call extraction & replay
        let calls = parse_agent_session_transcript(&session);
        assert_eq!(
            calls.len(),
            3,
            "{}: unexpected call count",
            harness.as_str()
        );
        assert_eq!(calls[0].tool, "Bash");
        assert_eq!(calls[0].subject.as_deref(), Some("git status"));
        assert_eq!(calls[0].outcome, Some(RecordedOutcome::Ran));
        assert_eq!(calls[0].context.cwd.as_deref(), Some("/workspace/app"));
        assert_eq!(calls[0].context.branch.as_deref(), Some("main"));

        assert_eq!(calls[2].tool, "Write");
        assert_eq!(calls[2].subject.as_deref(), Some("./secrets/token.txt"));
        assert_eq!(calls[2].outcome, Some(RecordedOutcome::Denied));

        let report = replay_agent_session(&policy_json, &session).unwrap();
        assert_eq!(report.counts.allow, 2, "{}: allow count", harness.as_str());
        assert_eq!(report.counts.deny, 1, "{}: deny count", harness.as_str());
        assert_eq!(report.counts.ask, 0, "{}: ask count", harness.as_str());
        assert!(
            report.differing.is_empty(),
            "{}: differing={:?}",
            harness.as_str(),
            report.differing
        );

        // 2. Native bundle round-trip (convert -> encode -> decode_native -> replay_native_session)
        let foreign_harness = if harness == BuiltinHarness::ClaudeCode {
            BuiltinHarness::Codex
        } else {
            BuiltinHarness::ClaudeCode
        };
        let source_session = engine
            .parse_session(&serde_json::to_string(&build_harness_session(foreign_harness)).unwrap())
            .unwrap();
        let mut conv_opts = ConvertOptions::new(HarnessName::Builtin(harness));
        conv_opts.tunnel_policy = TunnelPolicy::Auto;
        let converted = engine
            .convert_session(&source_session, &conv_opts)
            .unwrap_or_else(|e| panic!("{}: convert_session failed: {e}", harness.as_str()));
        let lower_opts = LowerOptions::new(HarnessName::Builtin(harness));
        let encoded = engine
            .encode_native(&converted.canonical_session, harness, &lower_opts)
            .unwrap_or_else(|e| panic!("{}: encode_native failed: {e}", harness.as_str()));

        let native_calls = parse_native_session_transcript(&engine, &encoded.native)
            .unwrap_or_else(|e| panic!("{}: decode_native replay failed: {e}", harness.as_str()));
        assert!(
            !native_calls.is_empty(),
            "{}: expected tool calls after native roundtrip",
            harness.as_str()
        );
        let native_report = replay_native_session(&policy_json, &engine, &encoded.native).unwrap();
        assert!(
            native_report.differing.is_empty(),
            "{}: native differing={:?}",
            harness.as_str(),
            native_report.differing
        );

        // 3. Suggest rules over empty baseline proposes a prefix rule for repeated git calls
        let suggestions = suggest_agent_session(
            &session,
            &SuggestOptions {
                min_count: 2,
                policy: None,
            },
        )
        .unwrap();
        assert!(
            suggestions.iter().any(|s| s.rule.tool == "Bash"
                && s.rule.pattern.as_deref() == Some("git:*")
                && s.count == 2),
            "{}: expected git:* suggestion, got {suggestions:?}",
            harness.as_str()
        );
    }
}

#[test]
fn replays_native_agy_bundle_directly() {
    fn json_obj(val: Value) -> serde_json::Map<String, Value> {
        val.as_object().cloned().unwrap_or_default()
    }

    let engine = PortableEngine::new();
    let policy_json = json!({
        "defaultMode": "restricted",
        "rules": [
            {
                "tool": "Bash",
                "pattern": "git:*",
                "tier": "allow"
            },
            {
                "tool": "Write",
                "pattern": "./secrets/**",
                "tier": "deny",
                "when": {
                    "cwd": "/workspace/**"
                }
            }
        ]
    });

    let payload = agent_session::NativeSessionPayload::Agy(agent_session::AgyNativeBundle {
        conversation_id: Some("agy-direct-conv-1".to_owned()),
        cwd: Some("/workspace/app".to_owned()),
        steps: vec![
            agent_session::AgyStepRecord {
                step_index: 0,
                native_id: Some("s0".to_owned()),
                step_type: "USER_INPUT".to_owned(),
                timestamp: Some("2026-10-10T10:00:00Z".to_owned()),
                completed_at: None,
                stream_id: Some("main".to_owned()),
                raw_protobuf: Vec::new(),
                payload: Some(json_obj(json!({
                    "text": "Check repo state and block secrets writes"
                }))),
                transcript_full_override: None,
            },
            agent_session::AgyStepRecord {
                step_index: 1,
                native_id: Some("s1".to_owned()),
                step_type: "PLANNER_RESPONSE".to_owned(),
                timestamp: Some("2026-10-10T10:00:05Z".to_owned()),
                completed_at: None,
                stream_id: Some("main".to_owned()),
                raw_protobuf: Vec::new(),
                payload: Some(json_obj(json!({
                    "response": "Running commands...",
                    "tool_calls": [
                        {
                            "id": "agy_c1",
                            "name": "run_command",
                            "arguments": { "CommandLine": "git status" }
                        },
                        {
                            "id": "agy_c2",
                            "name": "write_to_file",
                            "arguments": { "TargetFile": "./secrets/token.txt" }
                        }
                    ]
                }))),
                transcript_full_override: None,
            },
            agent_session::AgyStepRecord {
                step_index: 2,
                native_id: Some("s2".to_owned()),
                step_type: "GENERIC".to_owned(),
                timestamp: Some("2026-10-10T10:00:06Z".to_owned()),
                completed_at: None,
                stream_id: Some("main".to_owned()),
                raw_protobuf: Vec::new(),
                payload: Some(json_obj(json!({
                    "call_id": "agy_c1",
                    "tool_name": "run_command",
                    "output": "clean",
                    "is_error": false
                }))),
                transcript_full_override: None,
            },
            agent_session::AgyStepRecord {
                step_index: 3,
                native_id: Some("s3".to_owned()),
                step_type: "GENERIC".to_owned(),
                timestamp: Some("2026-10-10T10:00:07Z".to_owned()),
                completed_at: None,
                stream_id: Some("main".to_owned()),
                raw_protobuf: Vec::new(),
                payload: Some(json_obj(json!({
                    "call_id": "agy_c2",
                    "tool_name": "write_to_file",
                    "output": "Permission to use Write has been denied by policy.",
                    "is_error": true
                }))),
                transcript_full_override: None,
            },
            agent_session::AgyStepRecord {
                step_index: 4,
                native_id: Some("s4".to_owned()),
                step_type: "TrajectoryPermissions".to_owned(),
                timestamp: Some("2026-10-10T10:00:08Z".to_owned()),
                completed_at: None,
                stream_id: Some("main".to_owned()),
                raw_protobuf: Vec::new(),
                payload: Some(json_obj(json!({
                    "action": "run_command",
                    "target": "git diff --stat",
                    "allow": true,
                    "scope": "conversation"
                }))),
                transcript_full_override: None,
            },
        ],
        ..Default::default()
    });

    let calls = parse_native_session_transcript(&engine, &payload)
        .expect("native AGY bundle should decode");
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].tool, "Bash");
    assert_eq!(calls[0].subject.as_deref(), Some("git status"));
    assert_eq!(calls[0].outcome, Some(RecordedOutcome::Ran));
    assert_eq!(calls[1].tool, "Write");
    assert_eq!(calls[1].subject.as_deref(), Some("./secrets/token.txt"));
    assert_eq!(calls[1].outcome, Some(RecordedOutcome::Denied));
    assert_eq!(calls[2].tool, "Bash");
    assert_eq!(calls[2].subject.as_deref(), Some("git diff --stat"));
    assert_eq!(calls[2].outcome, Some(RecordedOutcome::Ran));

    let report = replay_native_session(&policy_json, &engine, &payload)
        .expect("native AGY replay should succeed");
    assert_eq!(report.counts.allow, 2);
    assert_eq!(report.counts.deny, 1);
    assert_eq!(report.counts.ask, 0);
    assert!(
        report.differing.is_empty(),
        "unexpected AGY differing calls: {:?}",
        report.differing
    );
}
