//! Pure-Rust JSON-boundary core API backing `agent-perms-wasm` (`wasm32`-clean and natively testable).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fmt;

use agent_perms_core::CANONICAL_SCHEMA_URL;
use agent_perms_core::api::{
    ApiError, Format, SuggestOptions, check, convert, detect_format, detect_format_from_path,
    replay, replay_agent_session_json, resolve_format, suggest, suggest_agent_session_json,
    validate,
};
use agent_perms_core::compat::{
    AgentId, CODEX_EXECPOLICY_RULES_PATH, CodecError, KIRO_TOOL_NAMES, OMP_APPROVAL_MODES,
    OPENCODE_NATIVE_KEYS, UnsupportedCapabilityError, decode_for_agent, encode_codex,
    encode_for_agent, modelled_paths, omp_parse,
};
use agent_perms_core::confine::{ConfineOptions, OutsideBehaviour, confine};
use agent_perms_core::evaluate::{
    CompiledPolicy, EvaluationContext, PermissionPolicy, PolicyLayerInput, check_spawn, compile,
    deduplicate_rules, delegation_limits, evaluate, explain, is_tool_visible, merge_layer_policies,
    try_evaluate, try_explain, visible_tools,
};
use agent_perms_core::profiles::{profile_problems, resolve_profiles};
use agent_perms_core::prompt_tool::{
    PermissionPromptRequest, PermissionPromptResult, PromptResolution, default_deny_for_ask,
    evaluate_permission_prompt, prompt_tool_content, tool_subjects,
};
use agent_perms_core::remote::normalise_remote;
use agent_perms_core::replay::{parse_transcript, replay_calls, suggest_rules};
use agent_perms_core::schema::{Delegation, ProfileTiers, Rule, json_schema_text, safe_parse};
use agent_perms_core::shell::split_shell_command;
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// Error surfaced across the WASM JS boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WasmError {
    /// Policy validation or conversion failure (maps to JS `ConvertError`).
    Convert {
        /// Human-readable diagnostic message.
        message: String,
    },
    /// Native target codec capability refusal (maps to JS `UnsupportedCapabilityError`).
    UnsupportedCapability(UnsupportedCapabilityError),
    /// Invalid JS input or codec parse error (maps to JS `Error`).
    InvalidInput {
        /// Human-readable diagnostic message.
        message: String,
    },
}

impl fmt::Display for WasmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Convert { message } | Self::InvalidInput { message } => f.write_str(message),
            Self::UnsupportedCapability(err) => err.fmt(f),
        }
    }
}

impl std::error::Error for WasmError {}

impl From<ApiError> for WasmError {
    fn from(err: ApiError) -> Self {
        match err {
            ApiError::Validation { message, .. } => Self::Convert { message },
            ApiError::Codec(codec_err) => codec_err.into(),
            other => Self::InvalidInput {
                message: other.to_string(),
            },
        }
    }
}

impl From<CodecError> for WasmError {
    fn from(err: CodecError) -> Self {
        match err {
            CodecError::UnsupportedCapability(u) => Self::UnsupportedCapability(u),
            CodecError::InvalidNativeInput(message) | CodecError::SchemaValidation(message) => {
                Self::InvalidInput { message }
            }
        }
    }
}

fn to_value<T: serde::Serialize>(value: &T, label: &str) -> Result<Value, WasmError> {
    serde_json::to_value(value).map_err(|err| WasmError::InvalidInput {
        message: format!("failed serializing {label}: {err}"),
    })
}

fn parse_eval_policy(val: &Value) -> Result<PermissionPolicy, WasmError> {
    serde_json::from_value::<PermissionPolicy>(val.clone()).map_err(|err| WasmError::InvalidInput {
        message: format!("invalid PermissionPolicy: {err}"),
    })
}

fn parse_context(val: Option<&Value>) -> Result<EvaluationContext, WasmError> {
    match val {
        None | Some(Value::Null) => Ok(EvaluationContext::default()),
        Some(v) => serde_json::from_value::<EvaluationContext>(v.clone()).map_err(|err| {
            WasmError::InvalidInput {
                message: format!("invalid EvaluationContext: {err}"),
            }
        }),
    }
}

fn parse_agent_id(agent: &str) -> Result<AgentId, WasmError> {
    agent
        .parse::<AgentId>()
        .map_err(|_| WasmError::InvalidInput {
            message: format!("unknown agent id: {agent}"),
        })
}

/// Validates a canonical policy value using Draft-07 and semantic checks.
///
/// # Errors
///
/// Returns [`WasmError`] only if serializing the validation report fails.
pub fn validate_json(value: &Value) -> Result<Value, WasmError> {
    to_value(&validate(value), "ValidateResult")
}

/// Validates a policy matching Zod's `AgentPermissionPolicy.safeParse` result shape.
///
/// # Errors
///
/// Returns [`WasmError`] only if serializing the parse result fails.
pub fn safe_parse_policy_json(value: &Value) -> Result<Value, WasmError> {
    to_value(&safe_parse(value), "SafeParseResult")
}

/// Evaluates a single tool call against a prepared `PermissionPolicy`.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `policy` or `context` fails deserialization.
pub fn evaluate_json(
    policy: &Value,
    tool_name: &str,
    input: &str,
    context: Option<&Value>,
) -> Result<Value, WasmError> {
    let pol = parse_eval_policy(policy)?;
    let ctx = parse_context(context)?;
    to_value(
        &evaluate(&pol, tool_name, input, &ctx),
        "PermissionDecision",
    )
}

/// Fallible evaluation variant returning an error on invalid rule predicates.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] on invalid inputs or malformed trilean predicates.
pub fn try_evaluate_json(
    policy: &Value,
    tool_name: &str,
    input: &str,
    context: Option<&Value>,
) -> Result<Value, WasmError> {
    let pol = parse_eval_policy(policy)?;
    let ctx = parse_context(context)?;
    let decision = try_evaluate(&pol, tool_name, input, &ctx)
        .map_err(|message| WasmError::InvalidInput { message })?;
    to_value(&decision, "PermissionDecision")
}

/// Evaluates a tool call and returns step-by-step diagnostic explanation.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `policy` or `context` fails deserialization.
pub fn explain_json(
    policy: &Value,
    tool_name: &str,
    input: &str,
    context: Option<&Value>,
) -> Result<Value, WasmError> {
    let pol = parse_eval_policy(policy)?;
    let ctx = parse_context(context)?;
    to_value(&explain(&pol, tool_name, input, &ctx), "Explanation")
}

/// Fallible explanation variant returning an error on invalid rule predicates.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] on invalid inputs or malformed trilean predicates.
pub fn try_explain_json(
    policy: &Value,
    tool_name: &str,
    input: &str,
    context: Option<&Value>,
) -> Result<Value, WasmError> {
    let pol = parse_eval_policy(policy)?;
    let ctx = parse_context(context)?;
    let out = try_explain(&pol, tool_name, input, &ctx)
        .map_err(|message| WasmError::InvalidInput { message })?;
    to_value(&out, "Explanation")
}

/// Pre-compiled permission policy handle for repeated synchronous evaluations.
pub struct CoreCompiledPolicy {
    inner: CompiledPolicy,
}

impl CoreCompiledPolicy {
    /// Compiles a `PermissionPolicy` JSON object.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::InvalidInput`] if `policy` fails deserialization.
    pub fn compile(policy: &Value) -> Result<Self, WasmError> {
        let pol = parse_eval_policy(policy)?;
        Ok(Self {
            inner: compile(&pol),
        })
    }

    /// Evaluates a tool call against the compiled policy.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::InvalidInput`] if `context` fails deserialization.
    pub fn evaluate(
        &self,
        tool_name: &str,
        input: &str,
        context: Option<&Value>,
    ) -> Result<Value, WasmError> {
        let ctx = parse_context(context)?;
        to_value(
            &self.inner.evaluate(tool_name, input, &ctx),
            "PermissionDecision",
        )
    }

    /// Fallible evaluation against the compiled policy.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::InvalidInput`] on invalid context or malformed predicates.
    pub fn try_evaluate(
        &self,
        tool_name: &str,
        input: &str,
        context: Option<&Value>,
    ) -> Result<Value, WasmError> {
        let ctx = parse_context(context)?;
        let decision = self
            .inner
            .try_evaluate(tool_name, input, &ctx)
            .map_err(|message| WasmError::InvalidInput { message })?;
        to_value(&decision, "PermissionDecision")
    }

    /// Evaluates and explains a tool call against the compiled policy.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::InvalidInput`] if `context` fails deserialization.
    pub fn explain(
        &self,
        tool_name: &str,
        input: &str,
        context: Option<&Value>,
    ) -> Result<Value, WasmError> {
        let ctx = parse_context(context)?;
        to_value(&self.inner.explain(tool_name, input, &ctx), "Explanation")
    }

    /// Fallible explanation against the compiled policy.
    ///
    /// # Errors
    ///
    /// Returns [`WasmError::InvalidInput`] on invalid context or malformed predicates.
    pub fn try_explain(
        &self,
        tool_name: &str,
        input: &str,
        context: Option<&Value>,
    ) -> Result<Value, WasmError> {
        let ctx = parse_context(context)?;
        let out = self
            .inner
            .try_explain(tool_name, input, &ctx)
            .map_err(|message| WasmError::InvalidInput { message })?;
        to_value(&out, "Explanation")
    }
}

/// Checks a tool invocation against a canonical `.agents/permissions.json` object.
///
/// # Errors
///
/// Returns [`WasmError::Convert`] if `policy_json` fails canonical validation or
/// [`WasmError::InvalidInput`] if `context` fails deserialization.
pub fn check_json(
    tool: &str,
    input: &str,
    policy_json: &Value,
    context: Option<&Value>,
) -> Result<Value, WasmError> {
    let ctx = parse_context(context)?;
    let res = check(tool, input, policy_json, Some(&ctx))?;
    to_value(&res, "CheckResult")
}

/// Converts a canonical or agent-native configuration between formats.
///
/// # Errors
///
/// Returns [`WasmError::Convert`] on validation failures,
/// [`WasmError::UnsupportedCapability`] when the target codec refuses rules/settings, or
/// [`WasmError::InvalidInput`] on unknown format strings or undetectable input shapes.
pub fn convert_json(from: Option<&str>, to: &str, input: &Value) -> Result<Value, WasmError> {
    let from_fmt = match from {
        None => None,
        Some(spec) => Some(
            spec.parse::<Format>()
                .map_err(|_| WasmError::InvalidInput {
                    message: format!("unknown format: {spec}"),
                })?,
        ),
    };
    let to_fmt = to.parse::<Format>().map_err(|_| WasmError::InvalidInput {
        message: format!("unknown format: {to}"),
    })?;
    let res = convert(from_fmt, to_fmt, input)?;
    to_value(&res, "ConvertResult")
}

/// Auto-detects format identifier from a parsed JSON configuration value.
#[must_use]
pub fn detect_format_json(value: &Value) -> Option<String> {
    detect_format(value).map(|f| f.as_str().to_owned())
}

/// Auto-detects format identifier from a filesystem path.
#[must_use]
pub fn detect_format_from_path_str(file_path: &str) -> Option<String> {
    detect_format_from_path(file_path).map(|f| f.as_str().to_owned())
}

/// Resolves an agent alias or config path into a canonical format identifier.
#[must_use]
pub fn resolve_format_str(spec: &str) -> Option<String> {
    resolve_format(spec).map(|f| f.as_str().to_owned())
}

/// Decodes a native agent payload into a canonical `AgentPermissionPolicy` JSON value.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `agent` is unknown or decoding fails.
pub fn decode_agent_json(agent: &str, native: &Value) -> Result<Value, WasmError> {
    let id = parse_agent_id(agent)?;
    let policy = decode_for_agent(id, native)?;
    to_value(&policy, "AgentPermissionPolicy")
}

/// Encodes a canonical policy JSON value into a native agent format.
///
/// # Errors
///
/// Returns [`WasmError::UnsupportedCapability`] when `agent` cannot enforce restrictive rules or
/// [`WasmError::Convert`]/[`WasmError::InvalidInput`] on schema/serialization errors.
pub fn encode_agent_json(agent: &str, policy: &Value) -> Result<Value, WasmError> {
    let id = parse_agent_id(agent)?;
    let parsed: agent_perms_core::schema::AgentPermissionPolicy =
        serde_json::from_value(policy.clone()).map_err(|err| WasmError::Convert {
            message: format!("invalid AgentPermissionPolicy: {err}"),
        })?;
    Ok(encode_for_agent(id, &parsed)?)
}

/// Encodes a canonical policy into Codex `config` + optional `execpolicy` rules string.
///
/// # Errors
///
/// Propagates codec validation or capability refusals.
pub fn encode_codex_json(policy: &Value) -> Result<Value, WasmError> {
    let parsed: agent_perms_core::schema::AgentPermissionPolicy =
        serde_json::from_value(policy.clone()).map_err(|err| WasmError::Convert {
            message: format!("invalid AgentPermissionPolicy: {err}"),
        })?;
    to_value(&encode_codex(&parsed)?, "CodexEncoding")
}

/// Validates and passes through an OMP `config.yml` JSON object.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if the OMP payload shape is invalid.
pub fn parse_omp_json(native: &Value) -> Result<Value, WasmError> {
    Ok(omp_parse(native)?)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfineOptionsInput {
    roots: Vec<String>,
    cwd: String,
    #[serde(default)]
    outside: Option<String>,
}

/// Generates a file-confinement canonical policy restricting `Read`, `Edit`, and `Write` to
/// configured roots.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] on malformed options, unknown `outside` mode, or empty roots.
pub fn confine_json(options: &Value) -> Result<Value, WasmError> {
    let input: ConfineOptionsInput =
        serde_json::from_value(options.clone()).map_err(|err| WasmError::InvalidInput {
            message: format!("invalid ConfineOptions: {err}"),
        })?;
    let outside = match input.outside.as_deref() {
        None | Some("ask") => OutsideBehaviour::Ask,
        Some("deny") => OutsideBehaviour::Deny,
        Some(other) => {
            return Err(WasmError::InvalidInput {
                message: format!("unknown confine outside behaviour: {other}"),
            });
        }
    };
    let policy = confine(&ConfineOptions {
        roots: input.roots,
        cwd: input.cwd,
        outside,
    })
    .map_err(|message| WasmError::InvalidInput { message })?;
    to_value(&policy, "AgentPermissionPolicy")
}

/// Parses a Claude Code JSONL transcript into `ToolCall` records.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if any non-empty line is invalid JSON.
pub fn parse_transcript_json(text: &str) -> Result<Value, WasmError> {
    let calls = parse_transcript(text).map_err(|message| WasmError::InvalidInput { message })?;
    to_value(&calls, "ToolCall[]")
}

/// Replays a Claude Code JSONL transcript against a canonical policy JSON object.
///
/// # Errors
///
/// Propagates policy validation and transcript parse errors.
pub fn replay_json(policy: &Value, transcript: &str) -> Result<Value, WasmError> {
    let report = replay(policy, transcript)?;
    to_value(&report, "ReplayReport")
}

/// Replays pre-parsed `ToolCall` records against a `PermissionPolicy`.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `policy` or `calls` fails deserialization.
pub fn replay_calls_json(policy: &Value, calls: &Value) -> Result<Value, WasmError> {
    let pol = parse_eval_policy(policy)?;
    let parsed_calls: Vec<agent_perms_core::replay::ToolCall> =
        serde_json::from_value(calls.clone()).map_err(|err| WasmError::InvalidInput {
            message: format!("invalid ToolCall list: {err}"),
        })?;
    to_value(&replay_calls(&pol, &parsed_calls), "ReplayReport")
}

/// Suggests narrow `allow` rules from a Claude Code JSONL transcript.
///
/// # Errors
///
/// Propagates policy validation, transcript parsing, and option deserialization errors.
pub fn suggest_json(transcript: &str, options: Option<&Value>) -> Result<Value, WasmError> {
    let opts = parse_suggest_options(options)?;
    let suggestions = suggest(transcript, &opts)?;
    to_value(&suggestions, "Suggestion[]")
}

fn parse_suggest_options(options: Option<&Value>) -> Result<SuggestOptions, WasmError> {
    match options {
        None | Some(Value::Null) => Ok(SuggestOptions::default()),
        Some(v) => serde_json::from_value::<SuggestOptions>(v.clone()).map_err(|err| {
            WasmError::InvalidInput {
                message: format!("invalid SuggestOptions: {err}"),
            }
        }),
    }
}

/// Suggests narrow `allow` rules from pre-parsed `ToolCall` records.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if inputs fail deserialization.
pub fn suggest_rules_json(
    calls: &Value,
    policy: &Value,
    min_count: Option<usize>,
) -> Result<Value, WasmError> {
    let parsed_calls: Vec<agent_perms_core::replay::ToolCall> =
        serde_json::from_value(calls.clone()).map_err(|err| WasmError::InvalidInput {
            message: format!("invalid ToolCall list: {err}"),
        })?;
    let pol = parse_eval_policy(policy)?;
    let suggestions = suggest_rules(&parsed_calls, &pol, min_count.unwrap_or(1));
    to_value(&suggestions, "Suggestion[]")
}

/// Replays a canonical `AgentSession` document across any supported harness against a canonical
/// policy JSON object.
///
/// # Errors
///
/// Returns [`WasmError::Convert`] if `policy` is invalid or [`WasmError::InvalidInput`] if
/// `session` fails `AgentSession` schema parsing.
pub fn replay_agent_session_json_value(
    policy: &Value,
    session: &Value,
) -> Result<Value, WasmError> {
    let report = replay_agent_session_json(policy, session)?;
    to_value(&report, "ReplayReport")
}

/// Suggests narrow `allow` rules from a canonical `AgentSession` document across any harness.
///
/// # Errors
///
/// Propagates session parsing, option deserialization, or policy validation errors.
pub fn suggest_from_agent_session_json_value(
    session: &Value,
    options: Option<&Value>,
) -> Result<Value, WasmError> {
    let opts = parse_suggest_options(options)?;
    let suggestions = suggest_agent_session_json(session, &opts)?;
    to_value(&suggestions, "Suggestion[]")
}

/// Splits a shell command line into simple leaf commands; returns `None` when compound/unsafe
/// syntax requires whole-command matching.
#[must_use]
pub fn split_shell_command_vec(command: &str) -> Option<Vec<String>> {
    split_shell_command(command)
}

/// Normalises a Git remote URL or `host/owner/repo` string cleanly.
#[must_use]
pub fn normalise_remote_str(remote: &str) -> String {
    normalise_remote(remote)
}

/// Resolves profile inheritance (`extends`), returning flattened `PermissionTiers` by profile name.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] on missing parent references, cycles, or invalid JSON.
pub fn resolve_profiles_json(profiles: Option<&Value>) -> Result<Value, WasmError> {
    let parsed: Option<BTreeMap<String, ProfileTiers>> = match profiles {
        None | Some(Value::Null) => None,
        Some(v) => {
            Some(
                serde_json::from_value(v.clone()).map_err(|err| WasmError::InvalidInput {
                    message: format!("invalid profiles map: {err}"),
                })?,
            )
        }
    };
    let resolved =
        resolve_profiles(parsed.as_ref()).map_err(|message| WasmError::InvalidInput { message })?;
    to_value(&resolved, "ResolvedProfiles")
}

/// Inspects profile inheritance definitions for missing parents or cycles.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `profiles` fails deserialization.
pub fn profile_problems_json(profiles: Option<&Value>) -> Result<Value, WasmError> {
    let parsed: Option<BTreeMap<String, ProfileTiers>> = match profiles {
        None | Some(Value::Null) => None,
        Some(v) => {
            Some(
                serde_json::from_value(v.clone()).map_err(|err| WasmError::InvalidInput {
                    message: format!("invalid profiles map: {err}"),
                })?,
            )
        }
    };
    to_value(&profile_problems(parsed.as_ref()), "ProfileProblem[]")
}

/// Extracts pattern-matching subject strings for a permission prompt tool invocation.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `input` is not a JSON object.
pub fn tool_subjects_json(
    tool_name: &str,
    input: &Value,
    root: &str,
) -> Result<Option<Vec<String>>, WasmError> {
    let map: Map<String, Value> =
        serde_json::from_value(input.clone()).map_err(|err| WasmError::InvalidInput {
            message: format!("invalid tool input object: {err}"),
        })?;
    Ok(tool_subjects(tool_name, &map, root))
}

/// Evaluates an incoming permission-prompt request against a prepared `PermissionPolicy`.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `policy`, `request`, or `context` fails deserialization.
pub fn evaluate_permission_prompt_json(
    policy: &Value,
    request: &Value,
    root: &str,
    context: Option<&Value>,
) -> Result<Value, WasmError> {
    let pol = parse_eval_policy(policy)?;
    let req: PermissionPromptRequest =
        serde_json::from_value(request.clone()).map_err(|err| WasmError::InvalidInput {
            message: format!("invalid PermissionPromptRequest: {err}"),
        })?;
    let ctx = parse_context(context)?;
    let out = match evaluate_permission_prompt(&pol, &req, root, &ctx) {
        PromptResolution::Immediate(res) => json!({ "kind": "immediate", "result": res }),
        PromptResolution::Ask {
            subject,
            explanation,
        } => json!({
            "kind": "ask",
            "subject": subject,
            "explanation": explanation,
            "defaultDeny": default_deny_for_ask(&req.tool_name, &explanation),
        }),
    };
    Ok(out)
}

/// Formats a `PermissionPromptResult` into an MCP single-text-block response payload.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `result` fails deserialization.
pub fn prompt_tool_content_json(result: &Value) -> Result<Value, WasmError> {
    let res: PermissionPromptResult =
        serde_json::from_value(result.clone()).map_err(|err| WasmError::InvalidInput {
            message: format!("invalid PermissionPromptResult: {err}"),
        })?;
    to_value(&prompt_tool_content(&res), "PromptToolContent")
}

/// Checks whether `tool_name` is visible (not hidden by a `hidden: true` deny rule) under
/// `context`.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `policy` or `context` fails deserialization.
pub fn is_tool_visible_json(
    policy: &Value,
    tool_name: &str,
    context: Option<&Value>,
) -> Result<bool, WasmError> {
    let pol = parse_eval_policy(policy)?;
    let ctx = parse_context(context)?;
    Ok(is_tool_visible(&pol, tool_name, &ctx))
}

/// Filters `tool_names` to those visible under `policy` and `context`.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if inputs fail deserialization.
pub fn visible_tools_json(
    policy: &Value,
    tool_names: &Value,
    context: Option<&Value>,
) -> Result<Value, WasmError> {
    let pol = parse_eval_policy(policy)?;
    let names: Vec<String> =
        serde_json::from_value(tool_names.clone()).map_err(|err| WasmError::InvalidInput {
            message: format!("invalid tool_names array: {err}"),
        })?;
    let ctx = parse_context(context)?;
    to_value(&visible_tools(&pol, &names, &ctx), "string[]")
}

/// Checks whether a subagent spawn at `depth` is permitted by `policy.delegation`.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `policy` fails deserialization.
pub fn check_spawn_json(policy: &Value, depth: u64) -> Result<Value, WasmError> {
    let pol = parse_eval_policy(policy)?;
    to_value(&check_spawn(&pol, depth), "PermissionDecision")
}

/// Merges a sequence of optional `Delegation` blocks (or a single block/policy) into effective
/// [`agent_perms_core::evaluate::DelegationLimits`].
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if input JSON does not match delegation schemas.
pub fn delegation_limits_json(blocks: &Value) -> Result<Value, WasmError> {
    let parsed: Vec<Option<Delegation>> = match blocks {
        Value::Array(_) => {
            serde_json::from_value(blocks.clone()).map_err(|err| WasmError::InvalidInput {
                message: format!("invalid delegation list: {err}"),
            })?
        }
        Value::Object(map) if map.contains_key("delegation") => {
            let del = map
                .get("delegation")
                .map(|v| serde_json::from_value::<Option<Delegation>>(v.clone()))
                .transpose()
                .map_err(|err| WasmError::InvalidInput {
                    message: format!("invalid delegation block: {err}"),
                })?
                .flatten();
            vec![del]
        }
        Value::Null => Vec::new(),
        other => {
            let del: Option<Delegation> =
                serde_json::from_value(other.clone()).map_err(|err| WasmError::InvalidInput {
                    message: format!("invalid delegation block: {err}"),
                })?;
            vec![del]
        }
    };
    let refs: Vec<Option<&Delegation>> = parsed.iter().map(Option::as_ref).collect();
    to_value(&delegation_limits(&refs), "DelegationLimits")
}

/// Deduplicates canonical `Rule` entries in insertion order keeping stricter tiers.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `rules` fails deserialization.
pub fn deduplicate_rules_json(rules: &Value) -> Result<Value, WasmError> {
    let parsed: Vec<Rule> =
        serde_json::from_value(rules.clone()).map_err(|err| WasmError::InvalidInput {
            message: format!("invalid Rule array: {err}"),
        })?;
    to_value(&deduplicate_rules(&parsed), "Rule[]")
}

/// Merges outermost-first policy layer inputs with provenance and ceiling enforcement.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if `layers` fails deserialization.
pub fn merge_layer_policies_json(layers: &Value) -> Result<Value, WasmError> {
    let parsed: Vec<PolicyLayerInput> =
        serde_json::from_value(layers.clone()).map_err(|err| WasmError::InvalidInput {
            message: format!("invalid PolicyLayerInput array: {err}"),
        })?;
    to_value(&merge_layer_policies(&parsed), "PermissionPolicy")
}

/// Returns the canonical raw GitHub URL for `agent-permissions.schema.json`.
#[must_use]
pub const fn canonical_schema_url() -> &'static str {
    CANONICAL_SCHEMA_URL
}

/// Returns the validated Draft-07 JSON Schema document as a JSON value.
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] if schema invariant checks fail.
pub fn json_schema_value() -> Result<Value, WasmError> {
    let text = json_schema_text().map_err(|message| WasmError::InvalidInput { message })?;
    serde_json::from_str(&text).map_err(|err| WasmError::InvalidInput {
        message: format!("failed parsing schema JSON: {err}"),
    })
}

/// Returns codec metadata constants matching the TS exports (`CODEX_EXECPOLICY_RULES_PATH`,
/// `OMP_APPROVAL_MODES`, `OPENCODE_NATIVE_KEYS`, `KIRO_TOOL_NAMES`, `MODELLED_PATHS`).
///
/// # Errors
///
/// Returns [`WasmError::InvalidInput`] only on internal JSON serialization error.
pub fn codec_metadata_json() -> Result<Value, WasmError> {
    let mut paths = Map::new();
    for id in AgentId::ALL {
        if let Some(p) = modelled_paths(*id) {
            paths.insert(id.as_str().to_owned(), json!(p));
        }
    }
    Ok(json!({
        "codexExecpolicyRulesPath": CODEX_EXECPOLICY_RULES_PATH,
        "ompApprovalModes": OMP_APPROVAL_MODES,
        "opencodeNativeKeys": OPENCODE_NATIVE_KEYS,
        "kiroToolNames": KIRO_TOOL_NAMES,
        "modelledPaths": paths,
    }))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn validate_evaluate_explain_and_compile_roundtrip() {
        let policy_doc = json!({
            "defaultMode": "standard",
            "rules": [
                { "tool": "Bash", "pattern": "git status", "tier": "allow" },
                { "tool": "Bash", "pattern": "rm:*", "tier": "deny" }
            ]
        });
        let val = validate_json(&policy_doc).unwrap();
        assert_eq!(val.get("valid"), Some(&Value::Bool(true)));

        let decision = evaluate_json(&policy_doc, "Bash", "rm -rf /tmp/x", None).unwrap();
        assert_eq!(decision, json!("deny"));

        let expl = explain_json(&policy_doc, "Bash", "git status", None).unwrap();
        assert_eq!(expl.get("decision"), Some(&json!("allow")));

        let compiled = CoreCompiledPolicy::compile(&policy_doc).unwrap();
        assert_eq!(
            compiled.evaluate("Bash", "rm -rf /", None).unwrap(),
            json!("deny")
        );
        assert_eq!(
            compiled
                .explain("Bash", "git status", None)
                .unwrap()
                .get("decision"),
            Some(&json!("allow"))
        );
    }

    #[test]
    fn convert_surfaces_convert_and_unsupported_errors() {
        let bad = json!({ "rules": [{ "notTool": "Bash" }] });
        let err = convert_json(Some("canonical"), "claude-code", &bad).unwrap_err();
        assert!(matches!(err, WasmError::Convert { .. }));

        let refuse_omp = json!({
            "rules": [{ "tool": "Write", "pattern": "./secrets", "tier": "deny" }]
        });
        let err2 = convert_json(Some("canonical"), "omp", &refuse_omp).unwrap_err();
        match err2 {
            WasmError::UnsupportedCapability(u) => {
                assert_eq!(u.agent, "omp");
                assert_eq!(u.unsupported.len(), 1);
            }
            other => panic!("expected UnsupportedCapability, got {other:?}"),
        }
    }

    #[test]
    fn replay_agent_session_json_value_works_across_harnesses() {
        let policy = json!({
            "rules": [
                { "tool": "Read", "pattern": "README.md", "tier": "allow" },
                { "tool": "Bash", "pattern": "rm:*", "tier": "deny" }
            ]
        });
        let session = json!({
            "$schema": "https://raw.githubusercontent.com/ExaDev/agent-session/main/schema/agent-session.schema.json",
            "spec_version": "1.0.0",
            "session": {
                "id": "01950f4b-2b7a-7c90-8c1a-123456789abc",
                "title": "WASM replay fixture",
                "created_at": "2026-12-01T10:00:00Z",
                "updated_at": "2026-12-01T10:01:00Z",
                "workspace": { "cwd": "/repo" },
                "origin": { "harness": "codex", "native_session_id": "codex-wasm-1" }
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
                    "kind": "tool_execution",
                    "timestamp": "2026-12-01T10:00:30Z",
                    "call_id": "c1",
                    "tool_name": "exec_command",
                    "canonical_tool": "shell",
                    "arguments": { "command": "rm -rf /" },
                    "status": "rejected",
                    "is_error": true,
                    "content": [{ "type": "text", "text": "Permission to use Bash has been denied." }],
                    "origin": { "harness": "codex", "native_id": "n1", "native_type": "exec_command" }
                }
            ]
        });
        let report = replay_agent_session_json_value(&policy, &session).unwrap();
        assert_eq!(report["counts"]["deny"], json!(1));
        assert_eq!(report["differing"], json!([]));
    }
}
