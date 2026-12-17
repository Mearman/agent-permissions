//! Policy replay over recorded session transcripts and native/canonical `agent-session`
//! bundles across all 7 built-in harnesses, plus automatic allow-rule suggestions.

use std::collections::{BTreeMap, BTreeSet};

use agent_session::{
    AgentSession, BuiltinCanonicalTool, CanonicalToolName as SessionCanonicalToolName,
    ContentBlock, NativeSessionPayload, PortableEngine, SessionEntry, TextOrBlocks,
    ToolExecutionStatus,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::evaluate::{
    CompiledPolicy, DecisionStep, EvaluationContext, PermissionDecision, PermissionPolicy, compile,
    explain,
};
use crate::schema::{PermissionMode, Rule, RuleTier};
use crate::shell::split_shell_command;
use crate::{canonicalize_tool_name, to_agent_perms_tool_name};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

/// How a recorded tool call ended in the transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RecordedOutcome {
    /// Call executed (either auto-allowed or user-approved on ask).
    Ran,
    /// Policy rule denied the call before user prompting.
    Denied,
    /// Policy prompted and the user declined execution.
    Rejected,
}

/// One tool call extracted from a session transcript or canonical `AgentSession`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCall {
    /// Native or canonical tool name evaluated against policy rules.
    pub tool: String,
    /// Match target string (command, file path, URL); `None` when tool has no subject field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    /// Evaluation context (`cwd`, `branch`, etc.) active when the call occurred.
    #[serde(default)]
    pub context: EvaluationContext,
    /// Recorded outcome if present in the log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<RecordedOutcome>,
}

/// One replayed call paired with its simulated policy decision and diagnostic steps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayedCall {
    /// Source tool call.
    pub call: ToolCall,
    /// Policy decision that would apply to `call`.
    pub decision: PermissionDecision,
    /// Step-by-step evaluation explanation.
    pub steps: Vec<DecisionStep>,
}

/// Tally of policy decisions across all replayed calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayCounts {
    /// Calls that would be auto-allowed.
    pub allow: usize,
    /// Calls that would trigger an interactive prompt.
    pub ask: usize,
    /// Calls that would be denied.
    pub deny: usize,
}

/// Report produced by [`replay_calls`] and [`crate::api::replay`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReplayReport {
    /// Total counts per policy decision.
    pub counts: ReplayCounts,
    /// Calls whose recorded outcome could not have been produced by `decision`.
    pub differing: Vec<ReplayedCall>,
}

/// Proposed `allow` rule together with how many approved units it covers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    /// Suggested canonical `allow` rule.
    pub rule: Rule,
    /// Number of approved invocations covered by `rule`.
    pub count: usize,
}

// ---------------------------------------------------------------------------
// Parsing Claude Code JSONL transcripts
// ---------------------------------------------------------------------------

const DENIED_PREFIX: &str = "Permission to use ";
const DENIED_MARKER: &str = " has been denied";
const REJECTED_PREFIX: &str = "The user doesn't want to proceed with this tool use.";

fn subject_field_for(tool: &str) -> Option<&'static str> {
    match tool.to_ascii_lowercase().as_str() {
        "bash" => Some("command"),
        "read" | "write" | "edit" | "multiedit" => Some("file_path"),
        "notebookedit" => Some("notebook_path"),
        "webfetch" => Some("url"),
        _ => None,
    }
}

/// Parses a Claude Code JSON Lines transcript into [`ToolCall`] records in call order.
///
/// # Errors
///
/// Returns an error naming the 1-based line number if any non-blank line is invalid JSON.
pub fn parse_transcript(text: &str) -> Result<Vec<ToolCall>, String> {
    let mut call_order: Vec<String> = Vec::new();
    let mut calls: BTreeMap<String, ToolCall> = BTreeMap::new();
    let mut outcomes: BTreeMap<String, RecordedOutcome> = BTreeMap::new();

    for (index, line) in text.split('\n').enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let entry: Value = serde_json::from_str(line)
            .map_err(|err| format!("transcript line {} is not JSON: {err}", index + 1))?;

        let Some(entry_obj) = entry.as_object() else {
            continue;
        };
        let Some(msg_obj) = entry_obj.get("message").and_then(Value::as_object) else {
            continue;
        };
        let Some(content) = msg_obj.get("content").and_then(Value::as_array) else {
            continue;
        };

        for block in content {
            let Some(block_obj) = block.as_object() else {
                continue;
            };
            let kind = block_obj.get("type").and_then(Value::as_str);
            if kind == Some("tool_use")
                && let (Some(id), Some(name)) = (
                    block_obj.get("id").and_then(Value::as_str),
                    block_obj.get("name").and_then(Value::as_str),
                )
                && !calls.contains_key(id)
            {
                let input = block_obj.get("input");
                call_order.push(id.to_owned());
                calls.insert(id.to_owned(), read_call(name, input, entry_obj));
            } else if kind == Some("tool_result")
                && let Some(tool_use_id) = block_obj.get("tool_use_id").and_then(Value::as_str)
            {
                outcomes.insert(tool_use_id.to_owned(), read_outcome(block_obj));
            }
        }
    }

    let mut result = Vec::with_capacity(call_order.len());
    for id in call_order {
        if let Some(mut call) = calls.remove(&id) {
            if let Some(outcome) = outcomes.get(&id).copied() {
                call.outcome = Some(outcome);
            }
            result.push(call);
        }
    }
    Ok(result)
}

fn read_call(tool: &str, input: Option<&Value>, entry: &Map<String, Value>) -> ToolCall {
    let mut context = EvaluationContext::default();
    if let Some(cwd) = entry.get("cwd").and_then(Value::as_str) {
        context.cwd = Some(cwd.to_owned());
    }
    if let Some(branch) = entry.get("gitBranch").and_then(Value::as_str) {
        context.branch = Some(branch.to_owned());
    }

    let subject = subject_field_for(tool).and_then(|field| {
        input
            .and_then(Value::as_object)
            .and_then(|obj| obj.get(field))
            .and_then(Value::as_str)
            .map(str::to_owned)
    });

    ToolCall {
        tool: tool.to_owned(),
        subject,
        context,
        outcome: None,
    }
}

fn classify_error_text(text: &str) -> RecordedOutcome {
    if text.starts_with(DENIED_PREFIX) && text.contains(DENIED_MARKER) {
        return RecordedOutcome::Denied;
    }
    if text.starts_with(REJECTED_PREFIX) {
        return RecordedOutcome::Rejected;
    }
    RecordedOutcome::Ran
}

fn read_outcome(block: &Map<String, Value>) -> RecordedOutcome {
    if block.get("is_error").and_then(Value::as_bool) != Some(true) {
        return RecordedOutcome::Ran;
    }
    let text = match block.get("content") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| item.as_object()?.get("text")?.as_str())
            .collect::<Vec<_>>()
            .join(""),
        _ => String::new(),
    };
    classify_error_text(&text)
}

// ---------------------------------------------------------------------------
// Parsing canonical AgentSession & 7-harness native payloads
// ---------------------------------------------------------------------------

fn normalise_session_tool_name(
    native_name: &str,
    canonical: Option<&SessionCanonicalToolName>,
) -> String {
    let lower = native_name.to_ascii_lowercase();
    if lower.starts_with("mcp__") || matches!(lower.as_str(), "notebookedit" | "multiedit") {
        return native_name.to_owned();
    }

    if let Some(canon) = canonical {
        match canon {
            SessionCanonicalToolName::Builtin(b) => match b {
                BuiltinCanonicalTool::ReadFile => return "Read".to_owned(),
                BuiltinCanonicalTool::WriteFile => return "Write".to_owned(),
                BuiltinCanonicalTool::EditFile => return "Edit".to_owned(),
                BuiltinCanonicalTool::DeleteFile => return "Delete".to_owned(),
                BuiltinCanonicalTool::Shell => return "Bash".to_owned(),
                BuiltinCanonicalTool::Grep => return "Grep".to_owned(),
                BuiltinCanonicalTool::Glob => return "Glob".to_owned(),
                BuiltinCanonicalTool::ListDir => return "LS".to_owned(),
                BuiltinCanonicalTool::WebSearch => return "WebSearch".to_owned(),
                BuiltinCanonicalTool::WebFetch => return "WebFetch".to_owned(),
                BuiltinCanonicalTool::SpawnAgent => return "Agent".to_owned(),
                BuiltinCanonicalTool::AskUser => return "AskUserQuestion".to_owned(),
                BuiltinCanonicalTool::Mcp => {
                    return if native_name.is_empty() {
                        "MCP".to_owned()
                    } else {
                        native_name.to_owned()
                    };
                }
                BuiltinCanonicalTool::Custom => {}
                _ => {}
            },
            SessionCanonicalToolName::Extension(ext) => return ext.clone(),
            _ => {}
        }
    }

    match lower.as_str() {
        "exec_command" | "apply_patch" => {
            if lower == "exec_command" {
                return "Bash".to_owned();
            }
            return "Edit".to_owned();
        }
        "create_agent" => return "Agent".to_owned(),
        _ => {}
    }

    let mapped = canonicalize_tool_name(native_name);
    if !matches!(
        mapped,
        crate::CanonicalToolName::Custom | crate::CanonicalToolName::Mcp
    ) {
        return to_agent_perms_tool_name(&mapped).to_owned();
    }
    native_name.to_owned()
}

fn first_str_key<'a>(map: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter()
        .find_map(|key| map.get(*key).and_then(Value::as_str))
}

fn extract_subject(
    tool: &str,
    arguments: Option<&Map<String, Value>>,
    arguments_raw: Option<&str>,
) -> Option<String> {
    let parsed_raw: Option<Map<String, Value>> = if arguments.is_none() {
        arguments_raw
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
            .and_then(|val| val.as_object().cloned())
    } else {
        None
    };
    let map = arguments.or(parsed_raw.as_ref());

    match tool.to_ascii_lowercase().as_str() {
        "bash" => {
            if let Some(m) = map
                && let Some(val) =
                    first_str_key(m, &["command", "cmd", "CommandLine", "script", "input"])
            {
                return Some(val.to_owned());
            }
            if parsed_raw.is_none()
                && let Some(raw) = arguments_raw
                && !raw.trim().is_empty()
            {
                return Some(raw.to_owned());
            }
            None
        }
        "read" | "write" | "edit" | "multiedit" | "delete" | "ls" => map.and_then(|m| {
            first_str_key(
                m,
                &[
                    "file_path",
                    "TargetFile",
                    "AbsolutePath",
                    "path",
                    "filePath",
                    "DirectoryPath",
                    "target_file",
                ],
            )
            .map(str::to_owned)
        }),
        "notebookedit" => {
            map.and_then(|m| first_str_key(m, &["notebook_path", "file_path"]).map(str::to_owned))
        }
        "webfetch" => map.and_then(|m| first_str_key(m, &["url", "Url", "uri"]).map(str::to_owned)),
        "websearch" => {
            map.and_then(|m| first_str_key(m, &["query", "Query", "q"]).map(str::to_owned))
        }
        "glob" | "grep" => map.and_then(|m| {
            first_str_key(
                m,
                &["pattern", "Pattern", "Query", "query", "SearchPath", "path"],
            )
            .map(str::to_owned)
        }),
        _ => None,
    }
}

fn text_or_blocks_to_string(tb: &TextOrBlocks) -> String {
    match tb {
        TextOrBlocks::Text(s) => s.clone(),
        TextOrBlocks::Blocks(blocks) => blocks
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join(""),
    }
}

fn outcome_from_tool_result(
    status: Option<&str>,
    is_error: Option<bool>,
    text: &str,
) -> RecordedOutcome {
    match status {
        Some("denied") => return RecordedOutcome::Denied,
        Some("rejected" | "declined") => return RecordedOutcome::Rejected,
        _ => {}
    }
    if is_error == Some(true) {
        let lower = text.to_ascii_lowercase();
        if (text.starts_with(DENIED_PREFIX) && text.contains(DENIED_MARKER))
            || lower.contains("denied by permission policy")
        {
            return RecordedOutcome::Denied;
        }
        if text.starts_with(REJECTED_PREFIX) {
            return RecordedOutcome::Rejected;
        }
    }
    RecordedOutcome::Ran
}

fn outcome_from_execution(
    status: ToolExecutionStatus,
    is_error: Option<bool>,
    content: Option<&[ContentBlock]>,
) -> Option<RecordedOutcome> {
    let text = content
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::Text(t) => Some(t.text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();

    match status {
        ToolExecutionStatus::Pending | ToolExecutionStatus::Running => None,
        ToolExecutionStatus::Completed => {
            let classified = classify_error_text(&text);
            if classified != RecordedOutcome::Ran {
                Some(classified)
            } else if is_error == Some(true)
                && text
                    .to_ascii_lowercase()
                    .contains("denied by permission policy")
            {
                Some(RecordedOutcome::Denied)
            } else {
                Some(RecordedOutcome::Ran)
            }
        }
        ToolExecutionStatus::Canceled => Some(RecordedOutcome::Rejected),
        ToolExecutionStatus::Rejected => Some(
            if classify_error_text(&text) == RecordedOutcome::Denied
                || text.to_ascii_lowercase().contains("denied")
            {
                RecordedOutcome::Denied
            } else {
                RecordedOutcome::Rejected
            },
        ),
        ToolExecutionStatus::Error => Some(outcome_from_tool_result(
            None,
            is_error.or(Some(true)),
            &text,
        )),
        _ => None,
    }
}

/// Extracts [`ToolCall`] records from any canonical [`AgentSession`] (supporting tool call/result
/// content blocks, `ToolExecutionEntry`, and standalone `PermissionEventEntry` across all 7
/// built-in harnesses).
#[must_use]
pub fn parse_agent_session_transcript(session: &AgentSession) -> Vec<ToolCall> {
    let mut base_context = EvaluationContext::default();
    if !session.session.workspace.cwd.is_empty() {
        base_context.cwd = Some(session.session.workspace.cwd.clone());
    }
    if let Some(branch) = session
        .session
        .workspace
        .git
        .as_ref()
        .and_then(|g| g.branch.as_ref())
    {
        base_context.branch = Some(branch.clone());
    }

    // Pass 1: collect ToolResult and ToolExecution outcomes keyed by call_id.
    let mut result_outcomes: BTreeMap<String, RecordedOutcome> = BTreeMap::new();
    for entry in &session.entries {
        match entry {
            SessionEntry::UserMessage(u) => {
                for block in &u.content {
                    if let ContentBlock::ToolResult(tr) = block
                        && let Some(call_id) = &tr.call_id
                    {
                        let text = tr
                            .content
                            .as_ref()
                            .map(text_or_blocks_to_string)
                            .unwrap_or_default();
                        let outcome =
                            outcome_from_tool_result(tr.status.as_deref(), tr.is_error, &text);
                        result_outcomes.insert(call_id.clone(), outcome);
                    }
                }
            }
            SessionEntry::AssistantMessage(a) => {
                for block in &a.content {
                    if let ContentBlock::ToolResult(tr) = block
                        && let Some(call_id) = &tr.call_id
                    {
                        let text = tr
                            .content
                            .as_ref()
                            .map(text_or_blocks_to_string)
                            .unwrap_or_default();
                        let outcome =
                            outcome_from_tool_result(tr.status.as_deref(), tr.is_error, &text);
                        result_outcomes.insert(call_id.clone(), outcome);
                    }
                }
            }
            SessionEntry::ToolExecution(te) => {
                if let Some(call_id) = &te.call_id
                    && let Some(outcome) =
                        outcome_from_execution(te.status, te.is_error, te.content.as_deref())
                {
                    result_outcomes.entry(call_id.clone()).or_insert(outcome);
                }
            }
            _ => {}
        }
    }

    // Pass 2: collect tool calls / executions in timeline order.
    let mut calls: Vec<ToolCall> = Vec::new();
    let mut call_index_by_id: BTreeMap<String, usize> = BTreeMap::new();
    let mut seen_tool_subjects: BTreeSet<(String, Option<String>)> = BTreeSet::new();

    for entry in &session.entries {
        match entry {
            SessionEntry::AssistantMessage(msg) => {
                for block in &msg.content {
                    if let ContentBlock::ToolCall(tc) = block {
                        let tool =
                            normalise_session_tool_name(&tc.name, tc.canonical_tool.as_ref());
                        let subject = extract_subject(
                            &tool,
                            tc.arguments.as_ref(),
                            tc.arguments_raw.as_deref(),
                        );
                        let outcome = tc
                            .call_id
                            .as_ref()
                            .and_then(|id| result_outcomes.get(id).copied());
                        if let Some(call_id) = &tc.call_id
                            && let Some(&existing_idx) = call_index_by_id.get(call_id)
                        {
                            if calls[existing_idx].subject.is_none() && subject.is_some() {
                                calls[existing_idx].subject = subject.clone();
                                seen_tool_subjects.insert((tool.to_ascii_lowercase(), subject));
                            }
                            if calls[existing_idx].outcome.is_none() && outcome.is_some() {
                                calls[existing_idx].outcome = outcome;
                            }
                            continue;
                        }
                        if let Some(call_id) = &tc.call_id {
                            call_index_by_id.insert(call_id.clone(), calls.len());
                        }
                        seen_tool_subjects.insert((tool.to_ascii_lowercase(), subject.clone()));
                        calls.push(ToolCall {
                            tool,
                            subject,
                            context: base_context.clone(),
                            outcome,
                        });
                    }
                }
            }
            SessionEntry::ToolExecution(te) => {
                let outcome = outcome_from_execution(te.status, te.is_error, te.content.as_deref())
                    .or_else(|| {
                        te.call_id
                            .as_ref()
                            .and_then(|id| result_outcomes.get(id).copied())
                    });
                let tool = normalise_session_tool_name(&te.tool_name, te.canonical_tool.as_ref());
                let subject =
                    extract_subject(&tool, te.arguments.as_ref(), te.arguments_raw.as_deref());

                if let Some(call_id) = &te.call_id
                    && let Some(&existing_idx) = call_index_by_id.get(call_id)
                {
                    if calls[existing_idx].subject.is_none() && subject.is_some() {
                        calls[existing_idx].subject = subject.clone();
                        seen_tool_subjects.insert((tool.to_ascii_lowercase(), subject));
                    }
                    if calls[existing_idx].outcome.is_none() && outcome.is_some() {
                        calls[existing_idx].outcome = outcome;
                    }
                    continue;
                }
                if let Some(call_id) = &te.call_id {
                    call_index_by_id.insert(call_id.clone(), calls.len());
                }
                seen_tool_subjects.insert((tool.to_ascii_lowercase(), subject.clone()));
                calls.push(ToolCall {
                    tool,
                    subject,
                    context: base_context.clone(),
                    outcome,
                });
            }
            _ => {}
        }
    }

    // Pass 3: include standalone PermissionEventEntry records not already covered by a call.
    for entry in &session.entries {
        if let SessionEntry::PermissionEvent(pe) = entry {
            let tool = normalise_session_tool_name(&pe.action, None);
            let subject = pe.target.clone().or_else(|| pe.content.clone());
            let key = (tool.to_ascii_lowercase(), subject.clone());
            if seen_tool_subjects.contains(&key) {
                continue;
            }
            seen_tool_subjects.insert(key);
            let outcome = match pe.allow {
                Some(true) => Some(RecordedOutcome::Ran),
                Some(false) => Some(if pe.user_deny_instruction.is_some() {
                    RecordedOutcome::Rejected
                } else {
                    RecordedOutcome::Denied
                }),
                None => None,
            };
            calls.push(ToolCall {
                tool,
                subject,
                context: base_context.clone(),
                outcome,
            });
        }
    }

    calls
}

/// Decodes a native session payload across any of the 7 built-in harnesses (Codex, Claude Code,
/// AGY, Pi, T3 Code, Strix, Kilo) using [`PortableEngine`] and extracts [`ToolCall`] records.
///
/// # Errors
///
/// Propagates [`agent_session::Error`] if native decoding fails.
pub fn parse_native_session_transcript(
    engine: &PortableEngine,
    payload: &NativeSessionPayload,
) -> Result<Vec<ToolCall>, agent_session::Error> {
    let decoded = engine.decode_native(payload)?;
    Ok(parse_agent_session_transcript(&decoded.session))
}

// ---------------------------------------------------------------------------
// Replay
// ---------------------------------------------------------------------------

fn produced_by(outcome: RecordedOutcome, decision: PermissionDecision) -> bool {
    match outcome {
        RecordedOutcome::Ran => {
            matches!(
                decision,
                PermissionDecision::Allow | PermissionDecision::Ask
            )
        }
        RecordedOutcome::Denied => decision == PermissionDecision::Deny,
        RecordedOutcome::Rejected => decision == PermissionDecision::Ask,
    }
}

fn judge(policy: &CompiledPolicy, call: &ToolCall) -> ReplayedCall {
    let exp = policy.explain(
        &call.tool,
        call.subject.as_deref().unwrap_or(""),
        &call.context,
    );
    ReplayedCall {
        call: call.clone(),
        decision: exp.decision,
        steps: exp.steps,
    }
}

/// Replays `calls` against `policy`, counting decisions and listing calls whose recorded outcome
/// contradicts the simulated policy decision.
#[must_use]
pub fn replay_calls(policy: &PermissionPolicy, calls: &[ToolCall]) -> ReplayReport {
    let mut counts = ReplayCounts::default();
    let mut differing = Vec::new();
    let compiled = compile(policy);

    for call in calls {
        let replayed = judge(&compiled, call);
        match replayed.decision {
            PermissionDecision::Allow => counts.allow += 1,
            PermissionDecision::Ask => counts.ask += 1,
            PermissionDecision::Deny => counts.deny += 1,
        }
        if let Some(outcome) = call.outcome
            && !produced_by(outcome, replayed.decision)
        {
            differing.push(replayed);
        }
    }

    ReplayReport { counts, differing }
}

// ---------------------------------------------------------------------------
// Suggest allow rules
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct Unit {
    tool: String,
    subject: Option<String>,
}

fn unit_key(unit: &Unit) -> String {
    let subj = match &unit.subject {
        Some(s) => Value::String(s.clone()),
        None => Value::Null,
    };
    serde_json::to_string(&Value::Array(vec![
        Value::String(unit.tool.to_ascii_lowercase()),
        subj,
    ]))
    .unwrap_or_default()
}

fn units_of(call: &ToolCall) -> Option<Vec<Unit>> {
    if !call.tool.eq_ignore_ascii_case("bash") {
        return Some(vec![Unit {
            tool: call.tool.clone(),
            subject: call.subject.clone(),
        }]);
    }
    let Some(subject) = &call.subject else {
        return Some(vec![Unit {
            tool: call.tool.clone(),
            subject: None,
        }]);
    };
    split_shell_command(subject).map(|cmds| {
        cmds.into_iter()
            .map(|cmd| Unit {
                tool: call.tool.clone(),
                subject: Some(cmd),
            })
            .collect()
    })
}

fn escape_pattern_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '(' | ')' | '*') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn covers(rule: &Rule, unit: &Unit) -> bool {
    let policy = PermissionPolicy {
        default_mode: PermissionMode::Readonly,
        rules: vec![rule.clone()],
        ..PermissionPolicy::default()
    };
    explain(
        &policy,
        &unit.tool,
        unit.subject.as_deref().unwrap_or(""),
        &EvaluationContext::default(),
    )
    .steps
    .iter()
    .any(|step| step.rule.as_ref() == Some(rule))
}

fn command_words(command: &str) -> Vec<&str> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        vec![""]
    } else {
        trimmed.split_whitespace().collect()
    }
}

fn shared_words<'a>(commands: &[&'a str]) -> Vec<&'a str> {
    let tokenized: Vec<Vec<&'a str>> = commands.iter().map(|c| command_words(c)).collect();
    let Some(first) = tokenized.first() else {
        return Vec::new();
    };
    let rest = &tokenized[1..];
    let mut shared = Vec::new();
    for (i, &word) in first.iter().enumerate() {
        if word
            .chars()
            .any(|c| matches!(c, '"' | '\'' | '\\' | '(' | ')' | '*'))
        {
            break;
        }
        if !rest.iter().all(|other| other.get(i).copied() == Some(word)) {
            break;
        }
        shared.push(word);
    }
    shared
}

struct Tally {
    unit: Unit,
    count: usize,
}

fn rules_for_group(tallies: &[Tally], excluded: &[Unit], min_count: usize) -> Vec<Suggestion> {
    let make_exact = |tally: &Tally| Suggestion {
        rule: Rule {
            tool: tally.unit.tool.clone(),
            pattern: tally.unit.subject.as_deref().map(escape_pattern_literal),
            tier: RuleTier::Allow,
            approvers: None,
            hidden: None,
            when: None,
        },
        count: tally.count,
    };
    let exacts = || -> Vec<Suggestion> {
        tallies
            .iter()
            .filter(|t| t.count >= min_count)
            .map(make_exact)
            .collect()
    };

    if tallies.len() == 1 {
        return exacts();
    }
    let Some(first_tally) = tallies.first() else {
        return Vec::new();
    };
    let subjects: Vec<&str> = tallies
        .iter()
        .map(|t| t.unit.subject.as_deref().unwrap_or(""))
        .collect();
    let shared = shared_words(&subjects);
    if shared.is_empty() {
        return exacts();
    }

    let prefix = Rule {
        tool: first_tally.unit.tool.clone(),
        pattern: Some(format!("{}:*", escape_pattern_literal(&shared.join(" ")))),
        tier: RuleTier::Allow,
        approvers: None,
        hidden: None,
        when: None,
    };
    let count: usize = tallies.iter().map(|t| t.count).sum();
    if count < min_count || excluded.iter().any(|u| covers(&prefix, u)) {
        return exacts();
    }
    vec![Suggestion {
        rule: prefix,
        count,
    }]
}

/// Proposes narrow `allow` rules for invocations approved at least `min_count` times.
#[must_use]
pub fn suggest_rules(
    calls: &[ToolCall],
    policy: &PermissionPolicy,
    min_count: usize,
) -> Vec<Suggestion> {
    let mut approved_order: Vec<String> = Vec::new();
    let mut approved: BTreeMap<String, Tally> = BTreeMap::new();
    let mut excluded_keys: BTreeSet<String> = BTreeSet::new();
    let mut excluded_units: Vec<Unit> = Vec::new();
    let compiled = compile(policy);

    for call in calls {
        let units = units_of(call);
        let replayed = judge(&compiled, call);
        let refused = matches!(
            call.outcome,
            Some(RecordedOutcome::Denied | RecordedOutcome::Rejected)
        ) || replayed.steps.iter().any(|s| {
            s.reason == crate::evaluate::StepReason::Rule && s.decision == PermissionDecision::Deny
        });

        if refused {
            let fallback_units = [Unit {
                tool: call.tool.clone(),
                subject: call.subject.clone(),
            }];
            let list = units.as_deref().unwrap_or(&fallback_units);
            for unit in list {
                let k = unit_key(unit);
                if excluded_keys.insert(k) {
                    excluded_units.push(unit.clone());
                }
            }
            continue;
        }

        if call.outcome != Some(RecordedOutcome::Ran) {
            continue;
        }
        let Some(units) = units else {
            continue;
        };

        for unit in units {
            let target = unit.subject.as_deref().unwrap_or("");
            let settled = replayed.steps.iter().any(|s| {
                s.command == target
                    && (s.decision == PermissionDecision::Allow
                        || s.reason == crate::evaluate::StepReason::Rule)
            });
            if settled {
                continue;
            }
            let k = unit_key(&unit);
            if let Some(tally) = approved.get_mut(&k) {
                tally.count += 1;
            } else {
                approved_order.push(k.clone());
                approved.insert(k, Tally { unit, count: 1 });
            }
        }
    }

    let mut group_order: Vec<String> = Vec::new();
    let mut groups: BTreeMap<String, Vec<Tally>> = BTreeMap::new();

    for key in approved_order {
        if excluded_keys.contains(&key) {
            continue;
        }
        let Some(tally) = approved.remove(&key) else {
            continue;
        };
        let group_key = if tally.unit.tool.eq_ignore_ascii_case("bash")
            && let Some(subject) = &tally.unit.subject
        {
            let first_word = command_words(subject).first().copied().unwrap_or("");
            serde_json::to_string(&Value::Array(vec![
                Value::String("bash".to_owned()),
                Value::String(first_word.to_owned()),
            ]))
            .unwrap_or(key)
        } else {
            key
        };
        if let Some(group) = groups.get_mut(&group_key) {
            group.push(tally);
        } else {
            group_order.push(group_key.clone());
            groups.insert(group_key, vec![tally]);
        }
    }

    let mut suggestions = Vec::new();
    for gkey in group_order {
        if let Some(group) = groups.remove(&gkey) {
            suggestions.extend(rules_for_group(&group, &excluded_units, min_count));
        }
    }
    suggestions.sort_by_key(|a| std::cmp::Reverse(a.count));
    suggestions
}
