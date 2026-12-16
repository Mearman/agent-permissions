//! Sans-I/O permission-prompt evaluation and subject extraction for host MCP/library integration.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::confine::resolve_posix;
use crate::evaluate::{
    EvaluationContext, Explanation, PermissionDecision, PermissionPolicy, StepReason, explain,
    step_source,
};

/// Incoming permission-prompt request matching Claude Code `--permission-prompt-tool`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PermissionPromptRequest {
    /// Tool name requested by the agent.
    pub tool_name: String,
    /// Structured JSON input arguments passed to the tool.
    pub input: Map<String, Value>,
    /// Optional correlation ID for this tool invocation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
}

/// Answer returned to a host permission prompt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "behavior", rename_all = "lowercase")]
pub enum PermissionPromptResult {
    /// Allow the tool call with `updatedInput`.
    Allow {
        /// Tool input passed back to the harness (renamed to camelCase `updatedInput`).
        #[serde(rename = "updatedInput")]
        updated_input: Map<String, Value>,
    },
    /// Deny the tool call with a human-readable explanation message.
    Deny {
        /// Reason shown to the model/user.
        message: String,
    },
}

/// Host prompt outcome before settling an `ask` decision asynchronously.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PromptResolution {
    /// Policy immediately decided `allow` or `deny`.
    Immediate(PermissionPromptResult),
    /// Policy decided `ask`; host may resolve interactively using `subject` and `explanation`.
    Ask {
        /// Representative subject string chosen by judgement.
        subject: String,
        /// Full step-by-step explanation backing the `ask` decision.
        explanation: Explanation,
    },
}

/// Content item in an MCP tool response.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptTextBlock {
    /// Block type discriminator (`"text"`).
    #[serde(rename = "type")]
    pub kind: String,
    /// JSON-serialized [`PermissionPromptResult`] payload.
    pub text: String,
}

/// MCP tool content wrapper returned by [`prompt_tool_content`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptToolContent {
    /// Single text block carrying the JSON answer.
    pub content: Vec<PromptTextBlock>,
}

struct SubjectSpec {
    field: &'static str,
    is_path: bool,
}

const fn subject_spec_for(tool_name: &str) -> Option<SubjectSpec> {
    if tool_name.eq_ignore_ascii_case("bash") {
        Some(SubjectSpec {
            field: "command",
            is_path: false,
        })
    } else if tool_name.eq_ignore_ascii_case("read")
        || tool_name.eq_ignore_ascii_case("write")
        || tool_name.eq_ignore_ascii_case("edit")
        || tool_name.eq_ignore_ascii_case("multiedit")
    {
        Some(SubjectSpec {
            field: "file_path",
            is_path: true,
        })
    } else if tool_name.eq_ignore_ascii_case("notebookedit") {
        Some(SubjectSpec {
            field: "notebook_path",
            is_path: true,
        })
    } else if tool_name.eq_ignore_ascii_case("webfetch") {
        Some(SubjectSpec {
            field: "url",
            is_path: false,
        })
    } else if tool_name.eq_ignore_ascii_case("websearch") {
        Some(SubjectSpec {
            field: "query",
            is_path: false,
        })
    } else {
        None
    }
}

fn normalise_posix_path(path: &str) -> String {
    resolve_posix("/", path)
}

fn posix_relative(from: &str, to: &str) -> String {
    let from_norm = normalise_posix_path(from);
    let to_norm = normalise_posix_path(to);
    let from_segs: Vec<&str> = from_norm.split('/').filter(|s| !s.is_empty()).collect();
    let to_segs: Vec<&str> = to_norm.split('/').filter(|s| !s.is_empty()).collect();

    let mut common = 0usize;
    while common < from_segs.len() && common < to_segs.len() && from_segs[common] == to_segs[common]
    {
        common += 1;
    }

    if common == from_segs.len() && common == to_segs.len() {
        return String::new();
    }

    let mut parts = vec![".."; from_segs.len() - common];
    parts.extend_from_slice(&to_segs[common..]);
    parts.join("/")
}

/// Computes subject strings matched against rule patterns for `tool_name` and `input`.
///
/// For file tools (`Read`, `Write`, `Edit`, `MultiEdit`, `NotebookEdit`), returns both the resolved
/// POSIX absolute path and (when inside `root`) the `./`-relative form (or `"."` at `root`).
/// Returns `None` when a built-in tool lacks its required string subject field.
#[must_use]
pub fn tool_subjects(
    tool_name: &str,
    input: &Map<String, Value>,
    root: &str,
) -> Option<Vec<String>> {
    let Some(spec) = subject_spec_for(tool_name) else {
        return Some(vec![String::new()]);
    };
    let value = input.get(spec.field)?.as_str()?;
    if !spec.is_path {
        return Some(vec![value.to_owned()]);
    }

    let norm_root = normalise_posix_path(root);
    let absolute = resolve_posix(&norm_root, value);
    let rel = posix_relative(&norm_root, &absolute);
    if rel.is_empty() {
        return Some(vec![absolute, ".".to_owned()]);
    }
    if rel.starts_with('/') || rel == ".." || rel.starts_with("../") {
        return Some(vec![absolute]);
    }
    Some(vec![absolute, format!("./{rel}")])
}

/// Computes [`tool_subjects`] from a [`BTreeMap`] input map for convenience.
#[must_use]
pub fn tool_subjects_btree(
    tool_name: &str,
    input: &BTreeMap<String, Value>,
    root: &str,
) -> Option<Vec<String>> {
    let map: Map<String, Value> = input.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    tool_subjects(tool_name, &map, root)
}

const fn strictness(decision: PermissionDecision) -> u8 {
    match decision {
        PermissionDecision::Deny => 2,
        PermissionDecision::Ask => 1,
        PermissionDecision::Allow => 0,
    }
}

/// Judges a prompt against multiple subject representations (keeping strictest ruled outcome).
#[must_use]
pub fn judge_subjects(
    policy: &PermissionPolicy,
    tool_name: &str,
    subjects: &[String],
    ctx: &EvaluationContext,
) -> (String, Explanation) {
    let mut judged: Vec<(String, Explanation)> = subjects
        .iter()
        .map(|s| (s.clone(), explain(policy, tool_name, s, ctx)))
        .collect();

    let has_ruled = judged
        .iter()
        .any(|(_, exp)| exp.steps.iter().any(|st| st.reason != StepReason::Default));
    if has_ruled {
        judged.retain(|(_, exp)| exp.steps.iter().any(|st| st.reason != StepReason::Default));
    }

    let mut iter = judged.into_iter();
    let Some(mut best) = iter.next() else {
        let empty = explain(policy, tool_name, "", ctx);
        return (String::new(), empty);
    };
    for cand in iter {
        if strictness(cand.1.decision) > strictness(best.1.decision) {
            best = cand;
        }
    }
    best
}

fn reasons(explanation: &Explanation, decision: PermissionDecision) -> String {
    explanation
        .steps
        .iter()
        .filter(|step| step.decision == decision)
        .map(|step| format!("{} ({})", step.command, step_source(step)))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Evaluates a [`PermissionPromptRequest`] against `policy` synchronously.
///
/// Returns [`PromptResolution::Immediate`] for missing fields, `allow`, and `deny`, or
/// [`PromptResolution::Ask`] when interactive approval is required (call [`default_deny_for_ask`]
/// if no `onAsk` handler is configured).
#[must_use]
pub fn evaluate_permission_prompt(
    policy: &PermissionPolicy,
    request: &PermissionPromptRequest,
    root: &str,
    ctx: &EvaluationContext,
) -> PromptResolution {
    let Some(subjects) = tool_subjects(&request.tool_name, &request.input, root) else {
        let field = subject_spec_for(&request.tool_name).map_or("", |s| s.field);
        return PromptResolution::Immediate(PermissionPromptResult::Deny {
            message: format!(
                "agent-perms cannot judge {}: its input has no string \"{field}\".",
                request.tool_name
            ),
        });
    };

    let (subject, explanation) = judge_subjects(policy, &request.tool_name, &subjects, ctx);
    match explanation.decision {
        PermissionDecision::Allow => PromptResolution::Immediate(PermissionPromptResult::Allow {
            updated_input: request.input.clone(),
        }),
        PermissionDecision::Deny => PromptResolution::Immediate(PermissionPromptResult::Deny {
            message: format!(
                "agent-perms denied {}: {}.",
                request.tool_name,
                reasons(&explanation, PermissionDecision::Deny)
            ),
        }),
        PermissionDecision::Ask => PromptResolution::Ask {
            subject,
            explanation,
        },
    }
}

/// Converts an unhandled `Ask` resolution into a fail-closed `Deny` response matching
/// `createPermissionPrompt` when `onAsk` is omitted.
#[must_use]
pub fn default_deny_for_ask(tool_name: &str, explanation: &Explanation) -> PermissionPromptResult {
    PermissionPromptResult::Deny {
        message: format!(
            "agent-perms needs approval for {tool_name} and no approval handler is configured: {}.",
            reasons(explanation, PermissionDecision::Ask)
        ),
    }
}

/// Wraps a [`PermissionPromptResult`] as an MCP single-text-block response.
#[must_use]
pub fn prompt_tool_content(result: &PermissionPromptResult) -> PromptToolContent {
    PromptToolContent {
        content: vec![PromptTextBlock {
            kind: "text".to_owned(),
            text: serde_json::to_string(result).unwrap_or_default(),
        }],
    }
}
