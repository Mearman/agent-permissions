//! Sans-I/O permission taxonomy, canonical tool mapping, `PermissionEventEntry` projection,
//! and `trilean` predicate evaluation for `agent-permissions`.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::convert::Infallible;

use serde::{Deserialize, Serialize};
use trilean_eval::evaluate::{Evaluation, Evaluator, Resolution, SyncResolvers};
use trilean_eval::schemas::read_predicate;
use trilean_eval::{ComputedValue, JsonValue};
use trilean_json_shape::{Shape, Value};

/// Canonical JSON Schema `$id` URL for `agent-permissions`.
pub const CANONICAL_SCHEMA_URL: &str =
    "https://raw.githubusercontent.com/ExaDev/agent-permissions/main/agent-permissions.schema.json";

/// Required Draft-07 meta-schema URI preserved by `agent-permissions.schema.json`.
pub const EXPECTED_META_SCHEMA: &str = "http://json-schema.org/draft-07/schema#";

/// Policy tier behavior for a permission rule or event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionBehavior {
    /// Permit tool execution without prompting.
    Allow,
    /// Block tool execution unconditionally.
    Deny,
    /// Require interactive user confirmation.
    Ask,
}

/// Permission mode supported by `agent-permissions.schema.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionMode {
    /// Standard interactive approval mode.
    #[serde(rename = "standard")]
    Standard,
    /// Auto-approve unless blocked by deny/ask rules.
    #[serde(rename = "autonomous")]
    Autonomous,
    /// Prompt on all tool operations.
    #[serde(rename = "restricted")]
    Restricted,
    /// Permit read-only operations only.
    #[serde(rename = "readonly")]
    Readonly,
    /// Claude Code plan-only mode.
    #[serde(rename = "plan")]
    Plan,
    /// Claude Code auto-approve mode.
    #[serde(rename = "dontAsk")]
    DontAsk,
    /// Claude Code auto-accept edits mode.
    #[serde(rename = "acceptEdits")]
    AcceptEdits,
    /// Claude Code bypass permissions mode.
    #[serde(rename = "bypassPermissions")]
    BypassPermissions,
    /// Claude Code default mode.
    #[serde(rename = "default")]
    Default,
    /// Auto permission mode.
    #[serde(rename = "auto")]
    Auto,
}

/// Duration/scope of a permission grant matching `agent-session.schema.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionScope {
    /// No explicit scope recorded.
    #[default]
    Unspecified,
    /// Single invocation approval.
    Once,
    /// Active conversation or session scope.
    Conversation,
    /// Current workspace scope.
    Workspace,
    /// Project-level scope.
    Project,
    /// Global user configuration scope.
    Global,
}

/// Normalized primitive tool category matching `agent-session.schema.json#/$defs/CanonicalToolName`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CanonicalToolName {
    /// Read file contents.
    ReadFile,
    /// Write or overwrite a file.
    WriteFile,
    /// Apply structured edits to a file.
    EditFile,
    /// Delete a file.
    DeleteFile,
    /// Execute shell/terminal commands.
    Shell,
    /// Search file contents.
    Grep,
    /// Match file paths by glob pattern.
    Glob,
    /// List directory contents.
    ListDir,
    /// Perform web search.
    WebSearch,
    /// Fetch remote web content.
    WebFetch,
    /// Spawn a subagent or delegated task.
    SpawnAgent,
    /// Prompt the user interactively.
    AskUser,
    /// External MCP server tool call.
    Mcp,
    /// Uncategorized native tool.
    Custom,
    /// Namespaced extension tool (`x-*:<tool>`).
    Extension(String),
}

impl CanonicalToolName {
    /// Returns the wire string representation defined by `agent-session.schema.json`.
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::ReadFile => "read_file",
            Self::WriteFile => "write_file",
            Self::EditFile => "edit_file",
            Self::DeleteFile => "delete_file",
            Self::Shell => "shell",
            Self::Grep => "grep",
            Self::Glob => "glob",
            Self::ListDir => "list_dir",
            Self::WebSearch => "web_search",
            Self::WebFetch => "web_fetch",
            Self::SpawnAgent => "spawn_agent",
            Self::AskUser => "ask_user",
            Self::Mcp => "mcp",
            Self::Custom => "custom",
            Self::Extension(name) => name.as_str(),
        }
    }
}

/// Canonical `agent-session` `PermissionEventEntry` projection payload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionEventRecord {
    /// Entry discriminator (`"permission_event"`).
    pub kind: String,
    /// Action or canonical tool identifier being authorized.
    pub action: String,
    /// Target path, command, or resource identifier.
    pub target: Option<String>,
    /// `Some(true)` if granted (`allow`), `Some(false)` if denied (`deny`), `None` if prompt/pending (`ask`).
    pub allow: Option<bool>,
    /// Permission grant duration/scope.
    pub scope: PermissionScope,
    /// Optional reason/instruction supplied on denial.
    pub user_deny_instruction: Option<String>,
    /// Short human-readable summary.
    pub summary: Option<String>,
    /// Full approved or denied command/payload text.
    pub content: Option<String>,
    /// Source of rule or decision (e.g., `"interactive_user"`, `"policy"`, `"project_saved"`).
    pub rule_source: Option<String>,
    /// Preserved metadata annotations (including `agent-permissions.behavior` when `allow` is `None`).
    pub annotations: BTreeMap<String, String>,
}

/// Parameters required to project an authorization decision into [`PermissionEventRecord`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PermissionDecisionInput<'a> {
    /// Action or tool name being evaluated.
    pub action: &'a str,
    /// Target path, command pattern, or resource identifier.
    pub target: Option<&'a str>,
    /// Policy tier outcome (`Allow`, `Deny`, `Ask`).
    pub behavior: PermissionBehavior,
    /// Grant scope/duration.
    pub scope: PermissionScope,
    /// Origin of the rule or prompt decision.
    pub rule_source: Option<&'a str>,
    /// Reason or instruction supplied when denied.
    pub user_deny_instruction: Option<&'a str>,
    /// Short summary string.
    pub summary: Option<&'a str>,
    /// Full command/request content.
    pub content: Option<&'a str>,
}

impl PermissionEventRecord {
    /// Projects an `agent-permissions` tier behavior and metadata onto a canonical `PermissionEventEntry` record.
    #[must_use]
    pub fn from_behavior(input: PermissionDecisionInput<'_>) -> Self {
        let mut annotations = BTreeMap::new();
        let allow = match input.behavior {
            PermissionBehavior::Allow => Some(true),
            PermissionBehavior::Deny => Some(false),
            PermissionBehavior::Ask => {
                annotations.insert("agent-permissions.behavior".to_owned(), "ask".to_owned());
                None
            }
        };
        Self {
            kind: "permission_event".to_owned(),
            action: canonicalize_tool_name(input.action).as_str().to_owned(),
            target: input.target.map(str::to_owned),
            allow,
            scope: input.scope,
            user_deny_instruction: input.user_deny_instruction.map(str::to_owned),
            summary: input.summary.map(str::to_owned),
            content: input.content.map(str::to_owned),
            rule_source: input.rule_source.map(str::to_owned),
            annotations,
        }
    }

    /// Recovers the `agent-permissions` tier [`PermissionBehavior`] from this record.
    #[must_use]
    pub fn behavior(&self) -> PermissionBehavior {
        match self.allow {
            Some(true) => PermissionBehavior::Allow,
            Some(false) => PermissionBehavior::Deny,
            None => PermissionBehavior::Ask,
        }
    }
}

/// Maps native harness/policy tool names (Claude Code, Codex, OpenCode, AGY, etc.) to [`CanonicalToolName`].
#[must_use]
pub fn canonicalize_tool_name(name: &str) -> CanonicalToolName {
    let trimmed = name.trim();
    if is_extension_tool_name(trimmed) {
        return CanonicalToolName::Extension(trimmed.to_owned());
    }
    if trimmed.starts_with("mcp__") || trimmed.eq_ignore_ascii_case("mcp") {
        return CanonicalToolName::Mcp;
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "read" | "read_file" | "view_file" | "readfile" => CanonicalToolName::ReadFile,
        "write" | "write_file" | "write_to_file" | "writefile" | "create_file" => {
            CanonicalToolName::WriteFile
        }
        "edit"
        | "edit_file"
        | "replace_file_content"
        | "multi_replace_file_content"
        | "notebookedit"
        | "patch" => CanonicalToolName::EditFile,
        "delete" | "delete_file" | "rm" | "remove_file" => CanonicalToolName::DeleteFile,
        "bash" | "shell" | "run_command" | "command" | "terminal" => CanonicalToolName::Shell,
        "grep" | "grep_search" | "search" => CanonicalToolName::Grep,
        "glob" | "find_by_name" => CanonicalToolName::Glob,
        "ls" | "list" | "list_dir" | "list_directory" => CanonicalToolName::ListDir,
        "websearch" | "web_search" | "search_web" => CanonicalToolName::WebSearch,
        "webfetch" | "web_fetch" | "fetch_url" | "browse" => CanonicalToolName::WebFetch,
        "agent" | "task" | "spawn_agent" | "subagent" => CanonicalToolName::SpawnAgent,
        "askuserquestion" | "question" | "ask_user" => CanonicalToolName::AskUser,
        _ => CanonicalToolName::Custom,
    }
}

/// Maps a [`CanonicalToolName`] to its canonical `agent-permissions` PascalCase tool name.
#[must_use]
pub fn to_agent_perms_tool_name(tool: &CanonicalToolName) -> &str {
    match tool {
        CanonicalToolName::ReadFile => "Read",
        CanonicalToolName::WriteFile => "Write",
        CanonicalToolName::EditFile => "Edit",
        CanonicalToolName::DeleteFile => "Delete",
        CanonicalToolName::Shell => "Bash",
        CanonicalToolName::Grep => "Grep",
        CanonicalToolName::Glob => "Glob",
        CanonicalToolName::ListDir => "LS",
        CanonicalToolName::WebSearch => "WebSearch",
        CanonicalToolName::WebFetch => "WebFetch",
        CanonicalToolName::SpawnAgent => "Agent",
        CanonicalToolName::AskUser => "AskUserQuestion",
        CanonicalToolName::Mcp => "MCP",
        CanonicalToolName::Custom => "Custom",
        CanonicalToolName::Extension(name) => name.as_str(),
    }
}

fn is_extension_tool_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("x-") else {
        return false;
    };
    let Some((namespace, tool)) = rest.split_once(':') else {
        return false;
    };
    !namespace.is_empty()
        && namespace
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
        && !tool.is_empty()
        && tool.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || byte == b'_'
                || byte == b'-'
                || byte == b'.'
        })
}

/// Three-valued evaluation outcome from evaluating a `trilean` predicate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Truth {
    /// Predicate evaluated definitely true.
    True,
    /// Predicate evaluated definitely false.
    False,
    /// Predicate could not be resolved to a definite boolean, with reason text.
    Indeterminate(String),
}

struct JsonContextResolvers;

impl SyncResolvers<Value> for JsonContextResolvers {
    type Error = Infallible;

    fn resolve_value(&self, key: &JsonValue, context: &Value) -> Result<Resolution, Self::Error> {
        let Value::String(path) = &key.0 else {
            return Ok(Resolution::Absent {
                not_yet_known: false,
            });
        };
        let Some(found) = lookup_path(context, path) else {
            return Ok(Resolution::Absent {
                not_yet_known: false,
            });
        };
        match value_to_computed(found) {
            Ok(Some(computed)) => Ok(Resolution::Found(computed)),
            Ok(None) | Err(_) => Ok(Resolution::Absent {
                not_yet_known: false,
            }),
        }
    }

    fn resolve_lookup(
        &self,
        _table: &JsonValue,
        _keys: &[ComputedValue],
        _context: &Value,
    ) -> Result<Resolution, Self::Error> {
        Ok(Resolution::Absent {
            not_yet_known: false,
        })
    }

    fn resolve_collection(
        &self,
        collection: &JsonValue,
        context: &Value,
    ) -> Result<Vec<Value>, Self::Error> {
        let Value::String(path) = &collection.0 else {
            return Ok(Vec::new());
        };
        let Some(Value::Array(items)) = lookup_path(context, path) else {
            return Ok(Vec::new());
        };
        Ok(items.clone())
    }
}

fn lookup_path<'v>(context: &'v Value, path: &str) -> Option<&'v Value> {
    let mut current = context;
    for segment in path.split('.') {
        let Value::Object(entries) = current else {
            return None;
        };
        let (_, next) = entries.iter().find(|(key, _)| key == segment)?;
        current = next;
    }
    Some(current)
}

fn value_to_computed(value: &Value) -> Result<Option<ComputedValue>, String> {
    match value {
        Value::Null => Ok(None),
        Value::Bool(flag) => Ok(Some(ComputedValue::Boolean { value: *flag })),
        Value::Number(number) => Ok(Some(ComputedValue::Number {
            value: *number,
            unit: None,
        })),
        Value::String(text) => Ok(Some(ComputedValue::Text {
            value: text.clone(),
        })),
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match value_to_computed(item)? {
                    Some(converted) => out.push(converted),
                    None => {
                        return Err(
                            "list elements passed in JSON context cannot be null".to_owned()
                        );
                    }
                }
            }
            Ok(Some(ComputedValue::List { items: out }))
        }
        Value::Object(entries) => {
            if entries.iter().any(|(key, _)| key == "kind") {
                ComputedValue::from_json(value)
                    .map(Some)
                    .map_err(|issues| issues.to_string())
            } else {
                Err("object without ComputedValue kind".to_owned())
            }
        }
    }
}

/// Evaluates a `trilean-eval 3.9.0` predicate JSON AST against a JSON context object.
///
/// # Errors
///
/// Returns an error string when `predicate` fails schema validation or evaluator execution fails.
pub fn evaluate_when_predicate(predicate: &Value, context: &Value) -> Result<Truth, String> {
    let node = read_predicate(predicate)
        .map_err(|issues| format!("invalid trilean predicate: {issues:?}"))?;
    let evaluator = Evaluator::new();
    match evaluator.evaluate_predicate(&node, context, &JsonContextResolvers) {
        Ok(Evaluation::Definite(true)) => Ok(Truth::True),
        Ok(Evaluation::Definite(false)) => Ok(Truth::False),
        Ok(Evaluation::Indeterminate(reason)) => Ok(Truth::Indeterminate(reason.message)),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMITTED_SCHEMA: &str = include_str!("../../../../agent-permissions.schema.json");

    #[test]
    fn committed_schema_matches_canonical_url_meta_schema_and_modes() {
        let parsed: serde_json::Value = match serde_json::from_str(COMMITTED_SCHEMA) {
            Ok(value) => value,
            Err(error) => unreachable!("schema JSON must parse: {error}"),
        };
        assert_eq!(
            parsed.get("$id").and_then(serde_json::Value::as_str),
            Some(CANONICAL_SCHEMA_URL)
        );
        assert_eq!(
            parsed.get("$schema").and_then(serde_json::Value::as_str),
            Some(EXPECTED_META_SCHEMA)
        );
        let enum_values = parsed
            .pointer("/properties/defaultMode/enum")
            .and_then(serde_json::Value::as_array);
        assert!(enum_values.is_some());
        if let Some(modes) = enum_values {
            assert_eq!(modes.len(), 10);
            for raw_mode in modes {
                let decoded: Result<PermissionMode, _> = serde_json::from_value(raw_mode.clone());
                assert!(decoded.is_ok(), "unexpected mode in schema: {raw_mode}");
            }
        }
    }

    #[test]
    fn permission_behavior_round_trips_through_permission_event_record() {
        for behavior in [
            PermissionBehavior::Allow,
            PermissionBehavior::Deny,
            PermissionBehavior::Ask,
        ] {
            let record = PermissionEventRecord::from_behavior(PermissionDecisionInput {
                action: "Bash",
                target: Some("git status"),
                behavior,
                scope: PermissionScope::Workspace,
                rule_source: Some("policy"),
                user_deny_instruction: (behavior == PermissionBehavior::Deny)
                    .then_some("blocked by policy"),
                summary: Some("Check git status"),
                content: Some("git status"),
            });
            assert_eq!(record.kind, "permission_event");
            assert_eq!(record.action, "shell");
            assert_eq!(record.behavior(), behavior);
            match behavior {
                PermissionBehavior::Allow => assert_eq!(record.allow, Some(true)),
                PermissionBehavior::Deny => assert_eq!(record.allow, Some(false)),
                PermissionBehavior::Ask => {
                    assert_eq!(record.allow, None);
                    assert_eq!(
                        record
                            .annotations
                            .get("agent-permissions.behavior")
                            .map(String::as_str),
                        Some("ask")
                    );
                }
            }
        }
    }

    #[test]
    fn tool_canonicalization_handles_harnesses_mcp_and_extensions() {
        assert_eq!(canonicalize_tool_name("Read"), CanonicalToolName::ReadFile);
        assert_eq!(canonicalize_tool_name("read"), CanonicalToolName::ReadFile);
        assert_eq!(
            canonicalize_tool_name("Write"),
            CanonicalToolName::WriteFile
        );
        assert_eq!(
            canonicalize_tool_name("NotebookEdit"),
            CanonicalToolName::EditFile
        );
        assert_eq!(canonicalize_tool_name("bash"), CanonicalToolName::Shell);
        assert_eq!(
            canonicalize_tool_name("webfetch"),
            CanonicalToolName::WebFetch
        );
        assert_eq!(
            canonicalize_tool_name("Task"),
            CanonicalToolName::SpawnAgent
        );
        assert_eq!(
            canonicalize_tool_name("question"),
            CanonicalToolName::AskUser
        );
        assert_eq!(
            canonicalize_tool_name("mcp__github__get_issue"),
            CanonicalToolName::Mcp
        );
        assert_eq!(
            canonicalize_tool_name("x-cursor:composer_apply"),
            CanonicalToolName::Extension("x-cursor:composer_apply".to_owned())
        );
        assert_eq!(to_agent_perms_tool_name(&CanonicalToolName::Shell), "Bash");
        assert_eq!(
            to_agent_perms_tool_name(&CanonicalToolName::ReadFile),
            "Read"
        );
    }

    #[test]
    fn trilean_390_path_matches_and_any_match_evaluate_cleanly() {
        let predicate: Value = match serde_json::from_str(
            r#"{
              "kind": "allOf",
              "operands": [
                {
                  "kind": "textCompare",
                  "op": "pathMatches",
                  "left": { "kind": "reference", "key": "path" },
                  "right": { "kind": "textLiteral", "value": "src/**/*.rs" }
                },
                {
                  "kind": "anyMatch",
                  "operand": { "kind": "reference", "key": "scopes" },
                  "item": {
                    "kind": "textCompare",
                    "op": "startsWith",
                    "left": { "kind": "item" },
                    "right": { "kind": "textLiteral", "value": "work" }
                  }
                }
              ]
            }"#,
        ) {
            Ok(v) => v,
            Err(e) => unreachable!("predicate parses: {e}"),
        };
        let matching_ctx: Value = match serde_json::from_str(
            r#"{"path": "src/core/lib.rs", "scopes": ["session", "workspace"]}"#,
        ) {
            Ok(v) => v,
            Err(e) => unreachable!("context parses: {e}"),
        };
        let non_matching_ctx: Value = match serde_json::from_str(
            r#"{"path": "docs/README.md", "scopes": ["session", "workspace"]}"#,
        ) {
            Ok(v) => v,
            Err(e) => unreachable!("context parses: {e}"),
        };
        assert_eq!(
            evaluate_when_predicate(&predicate, &matching_ctx),
            Ok(Truth::True)
        );
        assert_eq!(
            evaluate_when_predicate(&predicate, &non_matching_ctx),
            Ok(Truth::False)
        );
    }
}
