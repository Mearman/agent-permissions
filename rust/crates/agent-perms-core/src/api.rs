//! Programmatic side-effect-free API for converting, validating, checking, and replaying
//! permission policies across native formats, JSONL transcripts, and canonical `agent-session`
//! bundles.

use std::fmt;
use std::str::FromStr;

use agent_session::{AgentSession, NativeSessionPayload, PortableEngine};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::CANONICAL_SCHEMA_URL;
use crate::compat::{
    AgentId, CODEX_EXECPOLICY_RULES_PATH, CodecError, OMP_APPROVAL_MODES, OPENCODE_NATIVE_KEYS,
    decode_for_agent, encode_codex, encode_for_agent,
};
use crate::evaluate::{
    DecisionStep, EvaluationContext, PermissionDecision, PermissionPolicy, collect_rules,
    delegation_limits, explain,
};
use crate::replay::{
    ReplayReport, Suggestion, parse_agent_session_transcript, parse_native_session_transcript,
    parse_transcript, replay_calls, suggest_rules,
};
use crate::schema::{
    AgentPermissionPolicy, PermissionMode, PolicyValidation, ValidationError, validate_policy,
};

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Supported configuration format identifier, including `"canonical"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    /// Canonical `.agents/permissions.json` format.
    Canonical,
    /// Native agent configuration format.
    Agent(AgentId),
}

impl Format {
    /// Canonical string representation of this format.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Canonical => "canonical",
            Self::Agent(agent) => agent.as_str(),
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Format {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s == "canonical" {
            return Ok(Self::Canonical);
        }
        AgentId::from_str(s).map(Self::Agent)
    }
}

impl Serialize for Format {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Format {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(serde::de::Error::custom)
    }
}

/// Companion file generated alongside a converted configuration (e.g., Codex execpolicy rules).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompanionFile {
    /// Path relative to the directory holding the main converted configuration file.
    pub path: String,
    /// UTF-8 file contents to write beside the configuration file.
    pub content: String,
}

/// Output produced by [`convert`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConvertResult {
    /// Converted native or canonical configuration payload.
    pub output: Value,
    /// Source format used for decoding (explicit or auto-detected).
    pub from: Format,
    /// Number of structured `rules` in the intermediate canonical policy.
    pub rule_count: usize,
    /// Companion files needed beside the converted config (e.g. `rules/agent-perms.rules`).
    pub companions: Vec<CompanionFile>,
}

/// Result produced by [`validate`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidateResult {
    /// True when the input satisfied schema and semantic checks cleanly.
    pub valid: bool,
    /// Structured validation errors (empty when valid).
    pub errors: Vec<ValidationError>,
}

/// Result produced by [`check`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    /// Effective decision across all judged steps.
    pub decision: PermissionDecision,
    /// Per-command diagnostic explanation steps.
    pub steps: Vec<DecisionStep>,
    /// True when a `hidden: true` deny rule matched.
    pub hidden: bool,
}

/// Options accepted by [`suggest`] and [`suggest_agent_session`].
#[derive(Clone, Debug, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuggestOptions {
    /// Minimum approved call count required before proposing a rule.
    pub min_count: usize,
    /// Optional parsed canonical policy whose deny rules exclude suggestions and allow rules settle calls.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<Value>,
}

/// Error returned by top-level [`api`](self) operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApiError {
    /// Schema or semantic validation failed (`ConvertError` in JS API).
    Validation {
        /// Combined human-readable error message.
        message: String,
        /// Per-field validation diagnostics.
        errors: Vec<ValidationError>,
    },
    /// Native codec decode or capability-lowering failure.
    Codec(CodecError),
    /// Format auto-detection failed when `from` was omitted.
    DetectFormat(String),
    /// Unrecognized format identifier string.
    InvalidFormat(String),
    /// Transcript JSON Lines syntax error (`SyntaxError` in JS API).
    TranscriptParse(String),
    /// Upstream `agent-session` native decoding failure.
    AgentSession(String),
}

impl ApiError {
    /// Returns the matching error class name expected by conformance checks.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Validation { .. } => "ConvertError",
            Self::Codec(err) => err.name(),
            Self::DetectFormat(_) => "Error",
            Self::InvalidFormat(_) => "TypeError",
            Self::TranscriptParse(_) => "SyntaxError",
            Self::AgentSession(_) => "Error",
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation { message, .. } => f.write_str(message),
            Self::Codec(err) => err.fmt(f),
            Self::DetectFormat(msg)
            | Self::InvalidFormat(msg)
            | Self::TranscriptParse(msg)
            | Self::AgentSession(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for ApiError {}

impl From<CodecError> for ApiError {
    fn from(value: CodecError) -> Self {
        Self::Codec(value)
    }
}

// ---------------------------------------------------------------------------
// Format detection & resolution
// ---------------------------------------------------------------------------

/// Detects a configuration [`Format`] from a file path matching known config filenames.
#[must_use]
pub fn detect_format_from_path(file_path: &str) -> Option<Format> {
    let dir = file_path.replace('\\', "/");
    let base = dir.rsplit('/').next().unwrap_or(&dir);

    if dir.ends_with("/.claude/settings.json") || dir.ends_with("/.claude/settings.local.json") {
        return Some(Format::Agent(AgentId::ClaudeCode));
    }
    if dir.ends_with("/.agents/permissions.json")
        || dir.ends_with("/.agents/permissions.local.json")
    {
        return Some(Format::Canonical);
    }
    if dir.ends_with("/.kiro/permissions.json") {
        return Some(Format::Agent(AgentId::Kiro));
    }

    if base == "opencode.json" {
        return Some(Format::Agent(AgentId::Opencode));
    }
    if base == "codex.toml" {
        return Some(Format::Agent(AgentId::Codex));
    }
    if base == ".crush.json" {
        return Some(Format::Agent(AgentId::Crush));
    }
    if dir.ends_with("/.omp/config.yml") || dir.ends_with("/.omp/agent/config.yml") {
        return Some(Format::Agent(AgentId::Omp));
    }
    None
}

/// Resolves either an explicit format name or a known config file path into a [`Format`].
#[must_use]
pub fn resolve_format(spec: &str) -> Option<Format> {
    if let Ok(fmt) = Format::from_str(spec) {
        return Some(fmt);
    }
    detect_format_from_path(spec)
}

/// Inspects a parsed JSON value to infer its permission [`Format`].
#[must_use]
pub fn detect_format(value: &Value) -> Option<Format> {
    if let Some(s) = value.as_str() {
        return if s == "allow" || s == "deny" {
            Some(Format::Agent(AgentId::Opencode))
        } else {
            None
        };
    }

    let obj = value.as_object()?;

    if obj.get("allowed_tools").is_some_and(Value::is_array) {
        return Some(Format::Agent(AgentId::Crush));
    }
    if obj.get("allowedTools").is_some_and(Value::is_array) || obj.contains_key("toolsSettings") {
        return Some(Format::Agent(AgentId::Kiro));
    }

    if let Some(pats) = obj
        .get("bash")
        .and_then(Value::as_object)
        .and_then(|b| b.get("patterns"))
        .and_then(Value::as_array)
        && pats.iter().all(|e| {
            e.as_object()
                .is_some_and(|m| m.contains_key("match") && m.contains_key("approval"))
        })
    {
        return Some(Format::Agent(AgentId::Omp));
    }

    if let Some(mode) = obj
        .get("tools")
        .and_then(Value::as_object)
        .and_then(|t| t.get("approvalMode"))
        .and_then(Value::as_str)
        && OMP_APPROVAL_MODES.contains(&mode)
    {
        return Some(Format::Agent(AgentId::Omp));
    }

    if obj.contains_key("approval_policy")
        || obj.contains_key("sandbox_mode")
        || obj.contains_key("default_permissions")
    {
        return Some(Format::Agent(AgentId::Codex));
    }

    let has_non_empty_string_arr = |key: &str| -> bool {
        obj.get(key)
            .and_then(Value::as_array)
            .is_some_and(|arr| arr.first().is_some_and(Value::is_string))
    };
    if has_non_empty_string_arr("allow")
        || has_non_empty_string_arr("deny")
        || has_non_empty_string_arr("ask")
    {
        return Some(Format::Agent(AgentId::ClaudeCode));
    }

    if let Some(first_rule) = obj
        .get("rules")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_object)
        && first_rule.contains_key("tool")
        && first_rule.contains_key("tier")
    {
        return Some(Format::Canonical);
    }

    if [
        "sandbox",
        "profiles",
        "delegation",
        "network",
        "activeProfile",
    ]
    .iter()
    .any(|k| obj.contains_key(*k))
    {
        return Some(Format::Canonical);
    }

    if let Some(perms) = obj.get("permissions").and_then(Value::as_object)
        && (perms.contains_key("allow") || perms.contains_key("deny"))
    {
        return Some(Format::Canonical);
    }

    if obj
        .keys()
        .any(|k| OPENCODE_NATIVE_KEYS.contains(&k.as_str()))
    {
        return Some(Format::Agent(AgentId::Opencode));
    }

    if obj.contains_key("defaultMode") {
        return Some(Format::Canonical);
    }

    None
}

// ---------------------------------------------------------------------------
// Core programmatic entrypoints
// ---------------------------------------------------------------------------

/// Converts a parsed permission configuration between agent formats (`from` auto-detected when `None`).
///
/// # Errors
///
/// Returns [`ApiError`] on format detection failure, native decode/schema validation failure, or
/// capability refusal (`UnsupportedCapabilityError`).
pub fn convert(from: Option<Format>, to: Format, json: &Value) -> Result<ConvertResult, ApiError> {
    let from_format = match from {
        Some(f) => f,
        None => detect_format(json).ok_or_else(|| {
            ApiError::DetectFormat(
                "could not auto-detect input format. Specify from explicitly.".to_owned(),
            )
        })?,
    };

    let canonical: AgentPermissionPolicy = match from_format {
        Format::Canonical => validate_or_err(json)?,
        Format::Agent(agent) => {
            let decoded = decode_for_agent(agent, json)?;
            let encoded_val =
                serde_json::to_value(&decoded).map_err(|err| ApiError::Validation {
                    message: err.to_string(),
                    errors: Vec::new(),
                })?;
            validate_or_err(&encoded_val)?
        }
    };

    let rule_count = canonical.rules.as_ref().map_or(0, Vec::len);
    let mut companions = Vec::new();
    let output = match to {
        Format::Canonical => {
            let serialized =
                serde_json::to_value(&canonical).map_err(|err| ApiError::Validation {
                    message: err.to_string(),
                    errors: Vec::new(),
                })?;
            let mut out_map = Map::new();
            out_map.insert(
                "$schema".to_owned(),
                Value::String(CANONICAL_SCHEMA_URL.to_owned()),
            );
            if let Value::Object(map) = serialized {
                for (k, v) in map {
                    out_map.insert(k, v);
                }
            }
            Value::Object(out_map)
        }
        Format::Agent(AgentId::Codex) => {
            let codex_out = encode_codex(&canonical)?;
            if let Some(rules) = codex_out.rules {
                companions.push(CompanionFile {
                    path: CODEX_EXECPOLICY_RULES_PATH.to_owned(),
                    content: rules,
                });
            }
            codex_out.config
        }
        Format::Agent(agent) => encode_for_agent(agent, &canonical)?,
    };

    Ok(ConvertResult {
        output,
        from: from_format,
        rule_count,
        companions,
    })
}

/// Validates a parsed JSON value against the canonical policy schema and semantic rules.
#[must_use]
pub fn validate(json: &Value) -> ValidateResult {
    match validate_policy(json) {
        PolicyValidation::Ok(_) => ValidateResult {
            valid: true,
            errors: Vec::new(),
        },
        PolicyValidation::Err { errors, .. } => ValidateResult {
            valid: false,
            errors,
        },
    }
}

/// Evaluates a single tool call against a canonical policy JSON value.
///
/// # Errors
///
/// Returns [`ApiError::Validation`] if `json` fails canonical policy validation.
pub fn check(
    tool: &str,
    input: &str,
    json: &Value,
    context: Option<&EvaluationContext>,
) -> Result<CheckResult, ApiError> {
    let policy = build_eval_policy(json)?;
    let default_ctx = EvaluationContext::default();
    let exp = explain(&policy, tool, input, context.unwrap_or(&default_ctx));
    Ok(CheckResult {
        decision: exp.decision,
        steps: exp.steps,
        hidden: exp.hidden,
    })
}

/// Replays a Claude Code JSON Lines transcript against a canonical policy JSON value.
///
/// # Errors
///
/// Returns [`ApiError::Validation`] if `json` is invalid or [`ApiError::TranscriptParse`] if a
/// transcript line is malformed JSON.
pub fn replay(json: &Value, transcript: &str) -> Result<ReplayReport, ApiError> {
    let policy = build_eval_policy(json)?;
    let calls = parse_transcript(transcript).map_err(ApiError::TranscriptParse)?;
    Ok(replay_calls(&policy, &calls))
}

/// Replays a canonical [`AgentSession`] (any of the 7 built-in harnesses) against a canonical
/// policy JSON value.
///
/// # Errors
///
/// Returns [`ApiError::Validation`] if `json` fails canonical policy validation.
pub fn replay_agent_session(
    json: &Value,
    session: &AgentSession,
) -> Result<ReplayReport, ApiError> {
    let policy = build_eval_policy(json)?;
    let calls = parse_agent_session_transcript(session);
    Ok(replay_calls(&policy, &calls))
}

/// Replays a native harness bundle decoded via [`PortableEngine`] against a canonical policy JSON
/// value.
///
/// # Errors
///
/// Returns [`ApiError::Validation`] if `json` fails policy validation or [`ApiError::AgentSession`]
/// if decoding `payload` fails.
pub fn replay_native_session(
    json: &Value,
    engine: &PortableEngine,
    payload: &NativeSessionPayload,
) -> Result<ReplayReport, ApiError> {
    let policy = build_eval_policy(json)?;
    let calls = parse_native_session_transcript(engine, payload)
        .map_err(|err| ApiError::AgentSession(err.to_string()))?;
    Ok(replay_calls(&policy, &calls))
}

/// Proposes narrow `allow` rules from repeated approved tool calls in a Claude Code JSONL
/// transcript.
///
/// # Errors
///
/// Returns [`ApiError::Validation`] if `options.policy` is invalid or
/// [`ApiError::TranscriptParse`] if `transcript` has malformed JSON lines.
pub fn suggest(transcript: &str, options: &SuggestOptions) -> Result<Vec<Suggestion>, ApiError> {
    let calls = parse_transcript(transcript).map_err(ApiError::TranscriptParse)?;
    let empty = Value::Object(Map::new());
    let policy = build_eval_policy(options.policy.as_ref().unwrap_or(&empty))?;
    Ok(suggest_rules(&calls, &policy, options.min_count))
}

/// Proposes narrow `allow` rules from repeated approved tool calls in a canonical [`AgentSession`].
///
/// # Errors
///
/// Returns [`ApiError::Validation`] if `options.policy` fails canonical policy validation.
pub fn suggest_agent_session(
    session: &AgentSession,
    options: &SuggestOptions,
) -> Result<Vec<Suggestion>, ApiError> {
    let calls = parse_agent_session_transcript(session);
    let empty = Value::Object(Map::new());
    let policy = build_eval_policy(options.policy.as_ref().unwrap_or(&empty))?;
    Ok(suggest_rules(&calls, &policy, options.min_count))
}

/// Parses a JSON-encoded canonical [`AgentSession`] value and replays it against a policy JSON
/// value.
///
/// # Errors
///
/// Returns [`ApiError::AgentSession`] if `session_json` fails canonical validation, or
/// [`ApiError::Validation`] if `policy_json` is invalid.
pub fn replay_agent_session_json(
    policy_json: &Value,
    session_json: &Value,
) -> Result<ReplayReport, ApiError> {
    let raw = serde_json::to_string(session_json)
        .map_err(|err| ApiError::AgentSession(err.to_string()))?;
    let parsed = PortableEngine::new()
        .parse_session(&raw)
        .map_err(|err| ApiError::AgentSession(err.to_string()))?;
    replay_agent_session(policy_json, &parsed)
}

/// Parses a JSON-encoded canonical [`AgentSession`] value and suggests `allow` rules.
///
/// # Errors
///
/// Returns [`ApiError::AgentSession`] if `session_json` fails canonical validation, or
/// [`ApiError::Validation`] if `options.policy` is invalid.
pub fn suggest_agent_session_json(
    session_json: &Value,
    options: &SuggestOptions,
) -> Result<Vec<Suggestion>, ApiError> {
    let raw = serde_json::to_string(session_json)
        .map_err(|err| ApiError::AgentSession(err.to_string()))?;
    let parsed = PortableEngine::new()
        .parse_session(&raw)
        .map_err(|err| ApiError::AgentSession(err.to_string()))?;
    suggest_agent_session(&parsed, options)
}

/// Validates and flattens a canonical policy JSON value into an evaluator [`PermissionPolicy`].
///
/// # Errors
///
/// Returns [`ApiError::Validation`] when schema or semantic validation fails.
pub fn build_eval_policy(json: &Value) -> Result<PermissionPolicy, ApiError> {
    let policy = validate_or_err(json)?;
    let delegation = delegation_limits(&[policy.delegation.as_ref()]);
    Ok(PermissionPolicy {
        default_mode: policy.default_mode.unwrap_or(PermissionMode::Standard),
        rules: collect_rules(&policy),
        provenance: std::collections::BTreeMap::new(),
        layers: Vec::new(),
        delegation,
    })
}

fn validate_or_err(json: &Value) -> Result<AgentPermissionPolicy, ApiError> {
    match validate_policy(json) {
        PolicyValidation::Ok(p) => Ok(*p),
        PolicyValidation::Err { error, errors } => Err(ApiError::Validation {
            message: error,
            errors,
        }),
    }
}
