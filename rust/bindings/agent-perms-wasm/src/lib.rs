//! Pure-Rust WebAssembly (`wasm-bindgen`) entrypoints for the isomorphic `agent-perms` npm
//! package.
//!
//! Exposes [`WasmCompiledPolicy`] (`CompiledPolicy`) and stateless functions for validation,
//! evaluation, explanation, format conversion, confinement, profile resolution, permission-prompt
//! judgement, shell splitting, and cross-harness `AgentSession` replay.

// Localized allowance strictly for macro-generated `#[wasm_bindgen]` extern glue; zero manual
// `unsafe` blocks are permitted in this crate.
#![allow(unsafe_code)]
#![deny(missing_docs)]

pub mod core_api;
pub mod ts_types;

use std::cell::RefCell;

use serde_json::Value;
use wasm_bindgen::prelude::*;

use crate::core_api::{
    CoreCompiledPolicy, WasmError, canonical_schema_url, check_json, check_spawn_json,
    codec_metadata_json, confine_json, convert_json, decode_agent_json, deduplicate_rules_json,
    delegation_limits_json, detect_format_from_path_str, detect_format_json, encode_agent_json,
    encode_codex_json, evaluate_json, evaluate_permission_prompt_json, explain_json,
    is_tool_visible_json, json_schema_value, merge_layer_policies_json, normalise_remote_str,
    parse_omp_json, parse_transcript_json, profile_problems_json, prompt_tool_content_json,
    replay_agent_session_json_value, replay_calls_json, replay_json, resolve_format_str,
    resolve_profiles_json, safe_parse_policy_json, split_shell_command_vec,
    suggest_from_agent_session_json_value, suggest_json, suggest_rules_json, tool_subjects_json,
    try_evaluate_json, try_explain_json, validate_json, visible_tools_json,
};

thread_local! {
    static ERROR_CLASSES: RefCell<Option<(js_sys::Function, js_sys::Function)>> =
        const { RefCell::new(None) };
}

/// Registers the JS `ConvertError` and `UnsupportedCapabilityError` classes injected by `wasm-npm`.
#[wasm_bindgen(js_name = registerErrorClasses)]
pub fn register_error_classes(
    convert_error: js_sys::Function,
    unsupported_capability_error: js_sys::Function,
) {
    ERROR_CLASSES.with(|cell| {
        *cell.borrow_mut() = Some((convert_error, unsupported_capability_error));
    });
}

fn plain_js_error(message: &str) -> JsValue {
    js_sys::Error::new(message).into()
}

fn value_to_js(value: &Value) -> Result<JsValue, JsValue> {
    let json = serde_json::to_string(value)
        .map_err(|err| plain_js_error(&format!("failed serializing JSON: {err}")))?;
    js_sys::JSON::parse(&json)
}

fn js_to_value(input: &JsValue, label: &str) -> Result<Value, JsValue> {
    if input.is_undefined() || input.is_function() || input.is_symbol() {
        return Err(plain_js_error(&format!(
            "{label} must be a plain JSON value"
        )));
    }
    let js_str = js_sys::JSON::stringify(input)?;
    let rust_str = String::from(js_str);
    if rust_str == "undefined" {
        return Err(plain_js_error(&format!(
            "{label} serialized to undefined; expected JSON value"
        )));
    }
    serde_json::from_str(&rust_str)
        .map_err(|err| plain_js_error(&format!("invalid {label} JSON: {err}")))
}

fn opt_js_to_value(input: Option<&JsValue>, label: &str) -> Result<Option<Value>, JsValue> {
    match input {
        None => Ok(None),
        Some(v) if v.is_undefined() || v.is_null() => Ok(None),
        Some(v) => js_to_value(v, label).map(Some),
    }
}

fn wasm_err_to_js(err: WasmError) -> JsValue {
    match err {
        WasmError::Convert { ref message } => {
            if let Some(ctor) =
                ERROR_CLASSES.with(|cell| cell.borrow().as_ref().map(|c| c.0.clone()))
            {
                let args = js_sys::Array::new();
                args.push(&JsValue::from_str(message));
                if let Ok(instance) = js_sys::Reflect::construct(&ctor, &args) {
                    return instance;
                }
            }
            let js_err = js_sys::Error::new(message);
            let _ = js_sys::Reflect::set(
                js_err.as_ref(),
                &JsValue::from_str("name"),
                &JsValue::from_str("ConvertError"),
            );
            js_err.into()
        }
        WasmError::UnsupportedCapability(ref u) => {
            let unsupported_js = serde_json::to_string(&u.unsupported)
                .ok()
                .and_then(|s| js_sys::JSON::parse(&s).ok())
                .unwrap_or_else(|| js_sys::Array::new().into());
            let settings_js = serde_json::to_string(&u.settings)
                .ok()
                .and_then(|s| js_sys::JSON::parse(&s).ok())
                .unwrap_or_else(|| js_sys::Array::new().into());

            if let Some(ctor) =
                ERROR_CLASSES.with(|cell| cell.borrow().as_ref().map(|c| c.1.clone()))
            {
                let args = js_sys::Array::new();
                args.push(&JsValue::from_str(&u.agent));
                args.push(&unsupported_js);
                args.push(&settings_js);
                args.push(&JsValue::from_str(&u.message));
                if let Ok(instance) = js_sys::Reflect::construct(&ctor, &args) {
                    return instance;
                }
            }

            let js_err = js_sys::Error::new(&u.message);
            let obj = js_err.as_ref();
            let _ = js_sys::Reflect::set(
                obj,
                &JsValue::from_str("name"),
                &JsValue::from_str("UnsupportedCapabilityError"),
            );
            let _ = js_sys::Reflect::set(
                obj,
                &JsValue::from_str("agent"),
                &JsValue::from_str(&u.agent),
            );
            let _ = js_sys::Reflect::set(obj, &JsValue::from_str("unsupported"), &unsupported_js);
            let _ = js_sys::Reflect::set(obj, &JsValue::from_str("settings"), &settings_js);
            js_err.into()
        }
        WasmError::InvalidInput { ref message } => plain_js_error(message),
    }
}

/// Pre-compiled policy handle for repeated synchronous evaluations.
#[wasm_bindgen(js_name = CompiledPolicy)]
pub struct WasmCompiledPolicy {
    inner: CoreCompiledPolicy,
}

#[wasm_bindgen(js_class = CompiledPolicy)]
impl WasmCompiledPolicy {
    /// Evaluates a single tool invocation and returns `"allow"`, `"ask"`, or `"deny"`.
    ///
    /// # Errors
    ///
    /// Throws a JS `Error` when `context` is malformed.
    #[wasm_bindgen]
    pub fn evaluate(
        &self,
        tool_name: &str,
        input: &str,
        context: Option<JsValue>,
    ) -> Result<JsValue, JsValue> {
        let ctx = opt_js_to_value(context.as_ref(), "context")?;
        let out = self
            .inner
            .evaluate(tool_name, input, ctx.as_ref())
            .map_err(wasm_err_to_js)?;
        value_to_js(&out)
    }

    /// Fallible variant of `evaluate` that errors on invalid trilean predicates.
    ///
    /// # Errors
    ///
    /// Throws a JS `Error` on malformed context or predicate evaluation error.
    #[wasm_bindgen(js_name = tryEvaluate)]
    pub fn try_evaluate(
        &self,
        tool_name: &str,
        input: &str,
        context: Option<JsValue>,
    ) -> Result<JsValue, JsValue> {
        let ctx = opt_js_to_value(context.as_ref(), "context")?;
        let out = self
            .inner
            .try_evaluate(tool_name, input, ctx.as_ref())
            .map_err(wasm_err_to_js)?;
        value_to_js(&out)
    }

    /// Evaluates a tool invocation and returns both `decision` and diagnostic `steps`.
    ///
    /// # Errors
    ///
    /// Throws a JS `Error` when `context` is malformed.
    #[wasm_bindgen]
    pub fn explain(
        &self,
        tool_name: &str,
        input: &str,
        context: Option<JsValue>,
    ) -> Result<JsValue, JsValue> {
        let ctx = opt_js_to_value(context.as_ref(), "context")?;
        let out = self
            .inner
            .explain(tool_name, input, ctx.as_ref())
            .map_err(wasm_err_to_js)?;
        value_to_js(&out)
    }

    /// Fallible variant of `explain` that errors on invalid trilean predicates.
    ///
    /// # Errors
    ///
    /// Throws a JS `Error` on malformed context or predicate evaluation error.
    #[wasm_bindgen(js_name = tryExplain)]
    pub fn try_explain(
        &self,
        tool_name: &str,
        input: &str,
        context: Option<JsValue>,
    ) -> Result<JsValue, JsValue> {
        let ctx = opt_js_to_value(context.as_ref(), "context")?;
        let out = self
            .inner
            .try_explain(tool_name, input, ctx.as_ref())
            .map_err(wasm_err_to_js)?;
        value_to_js(&out)
    }
}

/// Validates a canonical `.agents/permissions.json` value.
///
/// # Errors
///
/// Throws a JS `Error` only when `json` cannot be serialized to JSON.
#[wasm_bindgen]
pub fn validate(json: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(json, "json")?;
    let out = validate_json(&val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Validates a canonical policy returning a Zod-compatible `{ success, data, error }` shape.
///
/// # Errors
///
/// Throws a JS `Error` if `json` cannot be serialized to JSON.
#[wasm_bindgen(js_name = safeParse)]
pub fn safe_parse(json: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(json, "json")?;
    let out = safe_parse_policy_json(&val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Pre-compiles a prepared `PermissionPolicy` into a [`WasmCompiledPolicy`].
///
/// # Errors
///
/// Throws a JS `Error` if `policy` does not match `PermissionPolicy`.
#[wasm_bindgen]
pub fn compile(policy: &JsValue) -> Result<WasmCompiledPolicy, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let inner = CoreCompiledPolicy::compile(&pol).map_err(wasm_err_to_js)?;
    Ok(WasmCompiledPolicy { inner })
}

/// Evaluates a single tool call against a prepared `PermissionPolicy`.
///
/// # Errors
///
/// Throws a JS `Error` when `policy` or `context` is malformed.
#[wasm_bindgen]
pub fn evaluate(
    policy: &JsValue,
    tool_name: &str,
    input: &str,
    context: Option<JsValue>,
) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let ctx = opt_js_to_value(context.as_ref(), "context")?;
    let out = evaluate_json(&pol, tool_name, input, ctx.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Fallible variant of `evaluate` that errors on invalid trilean predicates.
///
/// # Errors
///
/// Throws a JS `Error` on invalid input or predicate evaluation errors.
#[wasm_bindgen(js_name = tryEvaluate)]
pub fn try_evaluate(
    policy: &JsValue,
    tool_name: &str,
    input: &str,
    context: Option<JsValue>,
) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let ctx = opt_js_to_value(context.as_ref(), "context")?;
    let out = try_evaluate_json(&pol, tool_name, input, ctx.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Evaluates a tool call and returns its decision and diagnostic steps.
///
/// # Errors
///
/// Throws a JS `Error` when `policy` or `context` is malformed.
#[wasm_bindgen]
pub fn explain(
    policy: &JsValue,
    tool_name: &str,
    input: &str,
    context: Option<JsValue>,
) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let ctx = opt_js_to_value(context.as_ref(), "context")?;
    let out = explain_json(&pol, tool_name, input, ctx.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Fallible variant of `explain` that errors on invalid trilean predicates.
///
/// # Errors
///
/// Throws a JS `Error` on invalid input or predicate evaluation errors.
#[wasm_bindgen(js_name = tryExplain)]
pub fn try_explain(
    policy: &JsValue,
    tool_name: &str,
    input: &str,
    context: Option<JsValue>,
) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let ctx = opt_js_to_value(context.as_ref(), "context")?;
    let out = try_explain_json(&pol, tool_name, input, ctx.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Evaluates a tool call against a canonical `.agents/permissions.json` document.
///
/// # Errors
///
/// Throws `ConvertError` if `policy` fails validation, or `Error` if `context` is malformed.
#[wasm_bindgen]
pub fn check(
    tool: &str,
    input: &str,
    policy: &JsValue,
    context: Option<JsValue>,
) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let ctx = opt_js_to_value(context.as_ref(), "context")?;
    let out = check_json(tool, input, &pol, ctx.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Converts a canonical or native policy configuration between formats.
///
/// # Errors
///
/// Throws `ConvertError` on validation failures, `UnsupportedCapabilityError` when `to` cannot
/// represent restrictive rules/settings, or `Error` on unknown format arguments.
#[wasm_bindgen]
pub fn convert(from: Option<String>, to: &str, input: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(input, "input")?;
    let out = convert_json(from.as_deref(), to, &val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Auto-detects format identifier from a parsed JSON configuration value.
///
/// # Errors
///
/// Throws a JS `Error` only if `value` cannot be serialized as JSON.
#[wasm_bindgen(js_name = detectFormat)]
pub fn detect_format(value: &JsValue) -> Result<Option<String>, JsValue> {
    let val = js_to_value(value, "value")?;
    Ok(detect_format_json(&val))
}

/// Auto-detects format identifier from a config file path.
#[wasm_bindgen(js_name = detectFormatFromPath)]
#[must_use]
pub fn detect_format_from_path(file_path: &str) -> Option<String> {
    detect_format_from_path_str(file_path)
}

/// Resolves an explicit format alias or file path into a canonical format identifier.
#[wasm_bindgen(js_name = resolveFormat)]
#[must_use]
pub fn resolve_format(spec: &str) -> Option<String> {
    resolve_format_str(spec)
}

/// Decodes a native agent configuration payload into canonical `AgentPermissionPolicy`.
///
/// # Errors
///
/// Throws a JS `Error` if `agent` is unknown or `native` is invalid.
#[wasm_bindgen(js_name = decodeAgent)]
pub fn decode_agent(agent: &str, native: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(native, "native")?;
    let out = decode_agent_json(agent, &val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Encodes a canonical `AgentPermissionPolicy` into a native agent format.
///
/// # Errors
///
/// Throws `UnsupportedCapabilityError` if the target agent cannot enforce the policy, or
/// `ConvertError` if `policy` is malformed.
#[wasm_bindgen(js_name = encodeAgent)]
pub fn encode_agent(agent: &str, policy: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(policy, "policy")?;
    let out = encode_agent_json(agent, &val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Encodes a canonical policy into Codex `config` + optional `execpolicy` rules string.
///
/// # Errors
///
/// Propagates `UnsupportedCapabilityError` or `ConvertError`.
#[wasm_bindgen(js_name = encodeCodex)]
pub fn encode_codex(policy: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(policy, "policy")?;
    let out = encode_codex_json(&val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Parses and validates an Oh My Pi `config.yml` JSON object.
///
/// # Errors
///
/// Throws a JS `Error` if the OMP configuration object is invalid.
#[wasm_bindgen(js_name = parseOmp)]
pub fn parse_omp(native: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(native, "native")?;
    let out = parse_omp_json(&val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Generates a file-confinement canonical policy restricting `Read`, `Edit`, and `Write`.
///
/// # Errors
///
/// Throws a JS `Error` on malformed options or empty `roots`.
#[wasm_bindgen]
pub fn confine(options: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(options, "options")?;
    let out = confine_json(&val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Parses a Claude Code JSON Lines transcript into normalized `ToolCall` objects.
///
/// # Errors
///
/// Throws a JS `Error` on malformed JSON lines.
#[wasm_bindgen(js_name = parseTranscript)]
pub fn parse_transcript(text: &str) -> Result<JsValue, JsValue> {
    let out = parse_transcript_json(text).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Replays a Claude Code JSON Lines transcript against a canonical policy object.
///
/// # Errors
///
/// Throws `ConvertError` on invalid policy or `Error` on malformed transcript JSON.
#[wasm_bindgen]
pub fn replay(policy: &JsValue, transcript: &str) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let out = replay_json(&pol, transcript).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Replays pre-parsed `ToolCall` records against a prepared `PermissionPolicy`.
///
/// # Errors
///
/// Throws a JS `Error` when inputs fail deserialization.
#[wasm_bindgen(js_name = replayCalls)]
pub fn replay_calls(policy: &JsValue, calls: &JsValue) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let c = js_to_value(calls, "calls")?;
    let out = replay_calls_json(&pol, &c).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Suggests narrow `allow` rules from a Claude Code JSON Lines transcript.
///
/// # Errors
///
/// Propagates policy validation or transcript parse errors.
#[wasm_bindgen]
pub fn suggest(transcript: &str, options: Option<JsValue>) -> Result<JsValue, JsValue> {
    let opts = opt_js_to_value(options.as_ref(), "options")?;
    let out = suggest_json(transcript, opts.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Suggests narrow `allow` rules from pre-parsed `ToolCall` records.
///
/// # Errors
///
/// Throws a JS `Error` when `calls` or `policy` fails deserialization.
#[wasm_bindgen(js_name = suggestRules)]
pub fn suggest_rules(
    calls: &JsValue,
    policy: &JsValue,
    min_count: Option<u32>,
) -> Result<JsValue, JsValue> {
    let c = js_to_value(calls, "calls")?;
    let pol = js_to_value(policy, "policy")?;
    let out =
        suggest_rules_json(&c, &pol, min_count.map(|n| n as usize)).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Replays a canonical `AgentSession` across any supported harness against a canonical policy.
///
/// # Errors
///
/// Throws `ConvertError` on invalid policy or `Error` if `session` is malformed.
#[wasm_bindgen(js_name = replayAgentSession)]
pub fn replay_agent_session(policy: &JsValue, session: &JsValue) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let sess = js_to_value(session, "session")?;
    let out = replay_agent_session_json_value(&pol, &sess).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Suggests narrow `allow` rules from a canonical `AgentSession` across any supported harness.
///
/// # Errors
///
/// Throws `ConvertError` on invalid option policy or `Error` if `session` is malformed.
#[wasm_bindgen(js_name = suggestAgentSession)]
pub fn suggest_agent_session(
    session: &JsValue,
    options: Option<JsValue>,
) -> Result<JsValue, JsValue> {
    let sess = js_to_value(session, "session")?;
    let opts = opt_js_to_value(options.as_ref(), "options")?;
    let out =
        suggest_from_agent_session_json_value(&sess, opts.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Splits a shell command line into simple leaf commands; returns `undefined` if compound syntax
/// prevents splitting.
///
/// # Errors
///
/// Throws a JS `Error` only on internal JSON serialization error.
#[wasm_bindgen(js_name = splitShellCommand)]
pub fn split_shell_command(command: &str) -> Result<JsValue, JsValue> {
    match split_shell_command_vec(command) {
        Some(parts) => value_to_js(&Value::Array(
            parts.into_iter().map(Value::String).collect(),
        )),
        None => Ok(JsValue::UNDEFINED),
    }
}

/// Normalises a Git remote URL or `host/owner/repo` string.
#[wasm_bindgen(js_name = normaliseRemote)]
#[must_use]
pub fn normalise_remote(remote: &str) -> String {
    normalise_remote_str(remote)
}

/// Resolves profile `extends` inheritance into flattened `PermissionTiers` by profile name.
///
/// # Errors
///
/// Throws a JS `Error` on missing parent references, cycles, or invalid JSON.
#[wasm_bindgen(js_name = resolveProfiles)]
pub fn resolve_profiles(profiles: Option<JsValue>) -> Result<JsValue, JsValue> {
    let p = opt_js_to_value(profiles.as_ref(), "profiles")?;
    let out = resolve_profiles_json(p.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Inspects profile inheritance for missing parents or cycles.
///
/// # Errors
///
/// Throws a JS `Error` if `profiles` fails deserialization.
#[wasm_bindgen(js_name = profileProblems)]
pub fn profile_problems(profiles: Option<JsValue>) -> Result<JsValue, JsValue> {
    let p = opt_js_to_value(profiles.as_ref(), "profiles")?;
    let out = profile_problems_json(p.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Extracts pattern-matching subject strings for a permission prompt tool invocation.
///
/// # Errors
///
/// Throws a JS `Error` if `input` is not a plain JSON object.
#[wasm_bindgen(js_name = toolSubjects)]
pub fn tool_subjects(tool_name: &str, input: &JsValue, root: &str) -> Result<JsValue, JsValue> {
    let inp = js_to_value(input, "input")?;
    match tool_subjects_json(tool_name, &inp, root).map_err(wasm_err_to_js)? {
        Some(subjects) => value_to_js(&Value::Array(
            subjects.into_iter().map(Value::String).collect(),
        )),
        None => Ok(JsValue::UNDEFINED),
    }
}

/// Evaluates an incoming permission-prompt request against a prepared `PermissionPolicy`.
///
/// # Errors
///
/// Throws a JS `Error` when inputs fail deserialization.
#[wasm_bindgen(js_name = evaluatePermissionPrompt)]
pub fn evaluate_permission_prompt(
    policy: &JsValue,
    request: &JsValue,
    root: &str,
    context: Option<JsValue>,
) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let req = js_to_value(request, "request")?;
    let ctx = opt_js_to_value(context.as_ref(), "context")?;
    let out =
        evaluate_permission_prompt_json(&pol, &req, root, ctx.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Wraps a `PermissionPromptResult` as an MCP tool response payload.
///
/// # Errors
///
/// Throws a JS `Error` when `result` fails deserialization.
#[wasm_bindgen(js_name = promptToolContent)]
pub fn prompt_tool_content(result: &JsValue) -> Result<JsValue, JsValue> {
    let res = js_to_value(result, "result")?;
    let out = prompt_tool_content_json(&res).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Checks whether `toolName` is visible under `policy` and `context`.
///
/// # Errors
///
/// Throws a JS `Error` when `policy` or `context` fails deserialization.
#[wasm_bindgen(js_name = isToolVisible)]
pub fn is_tool_visible(
    policy: &JsValue,
    tool_name: &str,
    context: Option<JsValue>,
) -> Result<bool, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let ctx = opt_js_to_value(context.as_ref(), "context")?;
    is_tool_visible_json(&pol, tool_name, ctx.as_ref()).map_err(wasm_err_to_js)
}

/// Filters `toolNames` to tools visible under `policy` and `context`.
///
/// # Errors
///
/// Throws a JS `Error` when inputs fail deserialization.
#[wasm_bindgen(js_name = visibleTools)]
pub fn visible_tools(
    policy: &JsValue,
    tool_names: &JsValue,
    context: Option<JsValue>,
) -> Result<JsValue, JsValue> {
    let pol = js_to_value(policy, "policy")?;
    let names = js_to_value(tool_names, "toolNames")?;
    let ctx = opt_js_to_value(context.as_ref(), "context")?;
    let out = visible_tools_json(&pol, &names, ctx.as_ref()).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Checks whether a subagent spawn at `depth` is permitted by `policy.delegation`.
///
/// # Errors
///
/// Throws a JS `Error` when `policy` fails deserialization or `depth` is not a non-negative integer.
#[wasm_bindgen(js_name = checkSpawn)]
pub fn check_spawn(policy: &JsValue, depth: f64) -> Result<JsValue, JsValue> {
    if !depth.is_finite() || depth < 0.0 || depth.fract() != 0.0 || depth > 9_007_199_254_740_991.0
    {
        return Err(plain_js_error("depth must be a non-negative safe integer"));
    }
    let pol = js_to_value(policy, "policy")?;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let out = check_spawn_json(&pol, depth as u64).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Merges optional `Delegation` blocks into effective `DelegationLimits`.
///
/// # Errors
///
/// Throws a JS `Error` when input fails deserialization.
#[wasm_bindgen(js_name = delegationLimits)]
pub fn delegation_limits(blocks: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(blocks, "blocks")?;
    let out = delegation_limits_json(&val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Deduplicates canonical `Rule` entries preserving insertion order and strictest tiers.
///
/// # Errors
///
/// Throws a JS `Error` when `rules` fails deserialization.
#[wasm_bindgen(js_name = deduplicateRules)]
pub fn deduplicate_rules(rules: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(rules, "rules")?;
    let out = deduplicate_rules_json(&val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Merges outermost-first policy layers into one prepared `PermissionPolicy`.
///
/// # Errors
///
/// Throws a JS `Error` when `layers` fails deserialization.
#[wasm_bindgen(js_name = mergeLayerPolicies)]
pub fn merge_layer_policies(layers: &JsValue) -> Result<JsValue, JsValue> {
    let val = js_to_value(layers, "layers")?;
    let out = merge_layer_policies_json(&val).map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Returns the canonical raw GitHub URL for `agent-permissions.schema.json`.
#[wasm_bindgen(js_name = canonicalSchemaUrl)]
#[must_use]
pub fn canonical_schema_url_js() -> String {
    canonical_schema_url().to_owned()
}

/// Returns the validated Draft-07 JSON Schema document as a JS object.
///
/// # Errors
///
/// Throws a JS `Error` if schema validation fails.
#[wasm_bindgen(js_name = jsonSchema)]
pub fn json_schema_js() -> Result<JsValue, JsValue> {
    let out = json_schema_value().map_err(wasm_err_to_js)?;
    value_to_js(&out)
}

/// Returns codec constants (`codexExecpolicyRulesPath`, `ompApprovalModes`,
/// `opencodeNativeKeys`, `kiroToolNames`, `modelledPaths`).
///
/// # Errors
///
/// Throws a JS `Error` only on internal JSON serialization error.
#[wasm_bindgen(js_name = codecMetadata)]
pub fn codec_metadata() -> Result<JsValue, JsValue> {
    let out = codec_metadata_json().map_err(wasm_err_to_js)?;
    value_to_js(&out)
}
