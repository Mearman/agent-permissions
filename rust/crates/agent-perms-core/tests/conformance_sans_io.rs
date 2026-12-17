#![allow(missing_docs, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};

use agent_perms_core::api::{
    Format, SuggestOptions, check as api_check, convert, detect_format, detect_format_from_path,
    replay, resolve_format, suggest, validate,
};
use agent_perms_core::compat::{
    AgentId, CODEX_EXECPOLICY_RULES_PATH, CodecError, KIRO_TOOL_NAMES, OMP_APPROVAL_MODES,
    OPENCODE_NATIVE_KEYS, claude_code_decode, claude_code_encode, codex_decode, codex_encode,
    crush_decode, crush_encode, encode_codex, kiro_decode, kiro_encode, modelled_paths, omp_decode,
    omp_encode, omp_parse, opencode_decode, opencode_encode,
};
use agent_perms_core::confine::{ConfineOptions, OutsideBehaviour, confine};
use agent_perms_core::evaluate::{
    EvaluationContext, PermissionDecision, PermissionPolicy, PolicyLayerInput, check_spawn,
    collect_rules, compile, deduplicate_rules, delegation_limits, explain, is_tool_visible,
    map_mode, merge_layer_policies, most_restrictive_mode, normalise_string_rule,
    parse_rule_pattern, rule_key, rule_to_string, step_source, try_compile, try_evaluate,
    try_explain, visible_tools,
};
use agent_perms_core::profiles::{profile_problems, resolve_profiles};
use agent_perms_core::prompt_tool::{
    PermissionPromptRequest, PermissionPromptResult, PromptResolution, default_deny_for_ask,
    evaluate_permission_prompt, judge_subjects, prompt_tool_content, tool_subjects,
};
use agent_perms_core::remote::normalise_remote;
use agent_perms_core::replay::{ToolCall, parse_transcript, replay_calls, suggest_rules};
use agent_perms_core::schema::{
    AgentPermissionPolicy, Delegation, PermissionMode, ProfileTiers, Rule, RuleTier, safe_parse,
};
use agent_perms_core::shell::split_shell_command;

#[derive(Clone, Debug)]
enum ArgVal {
    Undefined,
    Defined(Value),
}

impl ArgVal {
    fn opt_value(&self) -> Option<&Value> {
        match self {
            Self::Undefined => None,
            Self::Defined(v) => Some(v),
        }
    }
}

#[derive(Clone, Debug)]
enum FnOutcome {
    Undefined,
    Defined(Value),
}

#[derive(Clone, Debug)]
struct ThrownErr {
    name: String,
    message: String,
    payload: Value,
}

fn corpus_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../conformance")
}

fn decode_special_value(raw: &Value, anchors: &mut BTreeMap<String, Value>) -> ArgVal {
    match raw {
        Value::Object(map) => {
            if map.get("$undefined").and_then(Value::as_bool) == Some(true) && map.len() == 1 {
                return ArgVal::Undefined;
            }
            if let Some(ref_id) = map.get("$ref").and_then(Value::as_str)
                && map.len() == 1
            {
                if let Some(target) = anchors.get(ref_id) {
                    return ArgVal::Defined(target.clone());
                }
                return ArgVal::Defined(Value::Null);
            }
            if let Some(num_kind) = map.get("$number").and_then(Value::as_str)
                && map.len() == 1
            {
                return match num_kind {
                    "-0" => ArgVal::Defined(json!(-0.0)),
                    "NaN" | "Infinity" | "-Infinity" => ArgVal::Defined(Value::Null),
                    _ => ArgVal::Defined(Value::Null),
                };
            }
            if let Some(entries) = map.get("$map").and_then(Value::as_array)
                && map.len() == 1
            {
                let mut decoded_entries = Vec::new();
                for pair in entries {
                    if let Some(arr) = pair.as_array()
                        && arr.len() == 2
                    {
                        let k = match decode_special_value(&arr[0], anchors) {
                            ArgVal::Defined(v) => v,
                            ArgVal::Undefined => Value::Null,
                        };
                        let v = match decode_special_value(&arr[1], anchors) {
                            ArgVal::Defined(v) => v,
                            ArgVal::Undefined => Value::Null,
                        };
                        decoded_entries.push(Value::Array(vec![k, v]));
                    }
                }
                return ArgVal::Defined(json!({ "$map": decoded_entries }));
            }

            let anchor_id = map.get("as").and_then(Value::as_str).map(str::to_owned);
            let mut out = Map::new();
            for (k, v) in map {
                if k == "as" && anchor_id.is_some() {
                    continue;
                }
                match decode_special_value(v, anchors) {
                    ArgVal::Undefined => {
                        out.insert(k.clone(), json!({ "$undefined": true }));
                    }
                    ArgVal::Defined(dv) => {
                        out.insert(k.clone(), dv);
                    }
                }
            }
            let built = Value::Object(out);
            if let Some(id) = anchor_id {
                anchors.insert(id, built.clone());
            }
            ArgVal::Defined(built)
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match decode_special_value(item, anchors) {
                    ArgVal::Undefined => out.push(json!({ "$undefined": true })),
                    ArgVal::Defined(v) => out.push(v),
                }
            }
            ArgVal::Defined(Value::Array(out))
        }
        other => ArgVal::Defined(other.clone()),
    }
}

fn decode_eval_context(val: &Value) -> Result<EvaluationContext, String> {
    let mut ctx = EvaluationContext::default();
    let Some(obj) = val.as_object() else {
        return Ok(ctx);
    };
    if let Some(v) = obj.get("cwd").and_then(Value::as_str) {
        ctx.cwd = Some(v.to_owned());
    }
    if let Some(v) = obj.get("branch").and_then(Value::as_str) {
        ctx.branch = Some(v.to_owned());
    }
    if let Some(v) = obj.get("remote").and_then(Value::as_str) {
        ctx.remote = Some(v.to_owned());
    }
    if let Some(v) = obj.get("actor").and_then(Value::as_str) {
        ctx.actor = Some(v.to_owned());
    }
    if let Some(d) = obj.get("depth").and_then(Value::as_u64) {
        ctx.depth = Some(d);
    }
    if let Some(roles) = obj.get("roles").and_then(Value::as_array) {
        let mut out = Vec::new();
        for r in roles {
            if let Some(s) = r.as_str() {
                out.push(s.to_owned());
            }
        }
        ctx.roles = Some(out);
    }
    if let Some(env_obj) = obj.get("env").and_then(Value::as_object) {
        let mut env_map = BTreeMap::new();
        for (k, v) in env_obj {
            if v.as_object()
                .is_some_and(|m| m.get("$undefined").and_then(Value::as_bool) == Some(true))
                || v.is_null()
            {
                env_map.insert(k.clone(), None);
            } else if let Some(s) = v.as_str() {
                env_map.insert(k.clone(), Some(s.to_owned()));
            }
        }
        ctx.env = Some(env_map);
    }
    Ok(ctx)
}

fn strip_undefined_markers(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if v.as_object()
                    .is_some_and(|m| m.get("$undefined").and_then(Value::as_bool) == Some(true))
                {
                    continue;
                }
                out.insert(k.clone(), strip_undefined_markers(v));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(strip_undefined_markers).collect()),
        other => other.clone(),
    }
}

fn decode_permission_policy(raw_before_strip: &Value) -> Result<PermissionPolicy, String> {
    let mut anchors = BTreeMap::new();
    let decoded = match decode_special_value(raw_before_strip, &mut anchors) {
        ArgVal::Defined(v) => v,
        ArgVal::Undefined => return Ok(PermissionPolicy::default()),
    };
    let Some(obj) = decoded.as_object() else {
        return Err("expected PermissionPolicy object".to_owned());
    };

    let clean_rules_val = obj
        .get("rules")
        .map(strip_undefined_markers)
        .unwrap_or_else(|| Value::Array(Vec::new()));
    let rules: Vec<Rule> = serde_json::from_value(clean_rules_val)
        .map_err(|e| format!("invalid policy.rules: {e}"))?;

    let default_mode: PermissionMode = match obj.get("defaultMode") {
        Some(v) if !v.is_null() && !is_undef(v) => {
            serde_json::from_value(v.clone()).map_err(|e| format!("invalid defaultMode: {e}"))?
        }
        _ => PermissionMode::Standard,
    };

    let layers = match obj.get("layers") {
        Some(v) if !v.is_null() && !is_undef(v) => {
            serde_json::from_value(strip_undefined_markers(v))
                .map_err(|e| format!("invalid policy.layers: {e}"))?
        }
        _ => Vec::new(),
    };

    let delegation = match obj.get("delegation") {
        Some(v) if !v.is_null() && !is_undef(v) => Some(
            serde_json::from_value(strip_undefined_markers(v))
                .map_err(|e| format!("invalid policy.delegation: {e}"))?,
        ),
        _ => None,
    };

    let mut provenance = BTreeMap::new();
    if let Some(raw_prov) = obj.get("provenance").and_then(Value::as_object)
        && let Some(entries) = raw_prov.get("$map").and_then(Value::as_array)
    {
        // Match raw anchor IDs when possible (for distinct identical rules), else value match.
        let raw_rules = raw_before_strip
            .get("rules")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let raw_prov_entries = raw_before_strip
            .get("provenance")
            .and_then(|p| p.get("$map"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        for (entry_idx, pair) in entries.iter().enumerate() {
            let Some(arr) = pair.as_array() else {
                continue;
            };
            if arr.len() != 2 {
                continue;
            }
            let Some(source) = arr[1].as_str() else {
                continue;
            };
            let target_ref = raw_prov_entries
                .get(entry_idx)
                .and_then(Value::as_array)
                .and_then(|p| p.first())
                .and_then(|k| k.get("$ref"))
                .and_then(Value::as_str);

            let matched_idx = if let Some(ref_id) = target_ref {
                raw_rules
                    .iter()
                    .position(|rr| rr.get("as").and_then(Value::as_str) == Some(ref_id))
            } else {
                let target_rule: Option<Rule> =
                    serde_json::from_value(strip_undefined_markers(&arr[0])).ok();
                target_rule.and_then(|tr| rules.iter().position(|r| r == &tr))
            };

            if let Some(rule_idx) = matched_idx {
                provenance.insert(rule_idx, source.to_owned());
            }
        }
    }

    Ok(PermissionPolicy {
        default_mode,
        rules,
        provenance,
        layers,
        delegation,
    })
}

fn is_undef(v: &Value) -> bool {
    v.as_object()
        .is_some_and(|m| m.get("$undefined").and_then(Value::as_bool) == Some(true))
}

fn codec_err_to_thrown(err: CodecError) -> ThrownErr {
    match err {
        CodecError::UnsupportedCapability(u) => ThrownErr {
            name: "UnsupportedCapabilityError".to_owned(),
            message: u.message.clone(),
            payload: serde_json::to_value(&u).unwrap_or(Value::Null),
        },
        CodecError::InvalidNativeInput(msg) => ThrownErr {
            name: "Error".to_owned(),
            message: msg.clone(),
            payload: json!({ "message": msg }),
        },
        CodecError::SchemaValidation(msg) => ThrownErr {
            name: "ZodError".to_owned(),
            message: msg.clone(),
            payload: json!({ "message": msg }),
        },
    }
}

fn api_err_to_thrown(err: agent_perms_core::api::ApiError) -> ThrownErr {
    use agent_perms_core::api::ApiError;
    let name = err.name().to_owned();
    let message = err.to_string();
    let payload = match err {
        ApiError::Codec(c) => return codec_err_to_thrown(c),
        ApiError::Validation { message, errors } => {
            json!({ "message": message, "errors": errors })
        }
        _ => json!({ "message": message }),
    };
    ThrownErr {
        name,
        message,
        payload,
    }
}

fn eval_function(
    module: &str,
    function: &str,
    raw_args: &[Value],
    raw_arg_slices: &[&str],
) -> Result<FnOutcome, ThrownErr> {
    let mut anchors = BTreeMap::new();
    let args: Vec<ArgVal> = raw_args
        .iter()
        .map(|a| decode_special_value(a, &mut anchors))
        .collect();

    let clean_arg = |i: usize| -> Value {
        args.get(i)
            .and_then(ArgVal::opt_value)
            .map(strip_undefined_markers)
            .unwrap_or(Value::Null)
    };
    let opt_str_arg = |i: usize| -> Option<String> {
        args.get(i)
            .and_then(ArgVal::opt_value)
            .and_then(Value::as_str)
            .map(str::to_owned)
    };

    match (module, function) {
        ("shell", "splitShellCommand") => {
            let cmd = opt_str_arg(0).unwrap_or_default();
            match split_shell_command(&cmd) {
                Some(parts) => Ok(FnOutcome::Defined(json!(parts))),
                None => Ok(FnOutcome::Undefined),
            }
        }
        ("remote", "normaliseRemote") => {
            let remote = opt_str_arg(0).unwrap_or_default();
            Ok(FnOutcome::Defined(Value::String(normalise_remote(&remote))))
        }
        ("profiles", "profileProblems") => {
            let profiles: Option<BTreeMap<String, ProfileTiers>> =
                args.first().and_then(ArgVal::opt_value).and_then(|v| {
                    if v.is_null() {
                        None
                    } else {
                        serde_json::from_value(strip_undefined_markers(v)).ok()
                    }
                });
            let probs = profile_problems(profiles.as_ref());
            Ok(FnOutcome::Defined(
                serde_json::to_value(probs).unwrap_or(Value::Null),
            ))
        }
        ("profiles", "resolveProfiles") => {
            let profiles: Option<BTreeMap<String, ProfileTiers>> =
                args.first().and_then(ArgVal::opt_value).and_then(|v| {
                    if v.is_null() {
                        None
                    } else {
                        serde_json::from_value(strip_undefined_markers(v)).ok()
                    }
                });
            match resolve_profiles(profiles.as_ref()) {
                Ok(resolved) => Ok(FnOutcome::Defined(
                    serde_json::to_value(resolved).unwrap_or(Value::Null),
                )),
                Err(msg) => Err(ThrownErr {
                    name: "Error".to_owned(),
                    message: msg.clone(),
                    payload: json!({ "message": msg }),
                }),
            }
        }
        ("confine", "confine") => {
            let val = clean_arg(0);
            let roots: Vec<String> = val
                .get("roots")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let cwd = val
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let outside = match val.get("outside").and_then(Value::as_str) {
                Some("deny") => OutsideBehaviour::Deny,
                _ => OutsideBehaviour::Ask,
            };
            match confine(&ConfineOptions {
                roots,
                cwd,
                outside,
            }) {
                Ok(policy) => Ok(FnOutcome::Defined(
                    serde_json::to_value(policy).unwrap_or(Value::Null),
                )),
                Err(msg) => Err(ThrownErr {
                    name: "Error".to_owned(),
                    message: msg.clone(),
                    payload: json!({ "message": msg }),
                }),
            }
        }
        ("schema", "AgentPermissionPolicy.safeParse") => {
            let val = clean_arg(0);
            let res = safe_parse(&val);
            Ok(FnOutcome::Defined(
                serde_json::to_value(res).unwrap_or(Value::Null),
            ))
        }
        ("schema", "Rule.safeParse") => {
            let wrapped = json!({ "rules": [clean_arg(0)] });
            let res = safe_parse(&wrapped);
            if res.success
                && let Some(data) = res.data
                && let Some(first) = data.rules.and_then(|r| r.into_iter().next())
            {
                Ok(FnOutcome::Defined(
                    json!({ "success": true, "data": first }),
                ))
            } else {
                Ok(FnOutcome::Defined(
                    json!({ "success": false, "error": res.error }),
                ))
            }
        }
        ("evaluate", "explain") => {
            let policy = decode_permission_policy(raw_args.first().unwrap_or(&Value::Null))
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?;
            let tool = opt_str_arg(1).unwrap_or_default();
            let input = opt_str_arg(2).unwrap_or_default();
            let ctx = args
                .get(3)
                .and_then(ArgVal::opt_value)
                .map(decode_eval_context)
                .transpose()
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?
                .unwrap_or_default();
            let exp = try_explain(&policy, &tool, &input, &ctx).map_err(|m| ThrownErr {
                name: "Error".to_owned(),
                message: m.clone(),
                payload: json!({ "message": m }),
            })?;
            Ok(FnOutcome::Defined(
                serde_json::to_value(exp).unwrap_or(Value::Null),
            ))
        }
        ("evaluate", "evaluate") => {
            let policy = decode_permission_policy(raw_args.first().unwrap_or(&Value::Null))
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?;
            let tool = opt_str_arg(1).unwrap_or_default();
            let input = opt_str_arg(2).unwrap_or_default();
            let ctx = args
                .get(3)
                .and_then(ArgVal::opt_value)
                .map(decode_eval_context)
                .transpose()
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?
                .unwrap_or_default();
            let dec = try_evaluate(&policy, &tool, &input, &ctx).map_err(|m| ThrownErr {
                name: "Error".to_owned(),
                message: m.clone(),
                payload: json!({ "message": m }),
            })?;
            Ok(FnOutcome::Defined(Value::String(dec.as_str().to_owned())))
        }
        ("evaluate", "checkSpawn") => {
            let policy = decode_permission_policy(raw_args.first().unwrap_or(&Value::Null))
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?;
            let depth = clean_arg(1).as_u64().unwrap_or(0);
            let dec = check_spawn(&policy, depth);
            Ok(FnOutcome::Defined(Value::String(dec.as_str().to_owned())))
        }
        ("evaluate", "isToolVisible") => {
            let policy = decode_permission_policy(raw_args.first().unwrap_or(&Value::Null))
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?;
            let tool = opt_str_arg(1).unwrap_or_default();
            let ctx = args
                .get(2)
                .and_then(ArgVal::opt_value)
                .map(decode_eval_context)
                .transpose()
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?
                .unwrap_or_default();
            Ok(FnOutcome::Defined(Value::Bool(is_tool_visible(
                &policy, &tool, &ctx,
            ))))
        }
        ("evaluate", "visibleTools") => {
            let policy = decode_permission_policy(raw_args.first().unwrap_or(&Value::Null))
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?;
            let tools: Vec<String> = serde_json::from_value(clean_arg(1)).unwrap_or_default();
            let ctx = args
                .get(2)
                .and_then(ArgVal::opt_value)
                .map(decode_eval_context)
                .transpose()
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?
                .unwrap_or_default();
            Ok(FnOutcome::Defined(json!(visible_tools(
                &policy, &tools, &ctx
            ))))
        }
        ("evaluate", "collectRules") => {
            let policy: AgentPermissionPolicy = raw_arg_slices
                .first()
                .and_then(|s| serde_json::from_str::<AgentPermissionPolicy>(s).ok())
                .unwrap_or_else(|| serde_json::from_value(clean_arg(0)).unwrap_or_default());
            let collected = collect_rules(&policy);
            Ok(FnOutcome::Defined(
                serde_json::to_value(collected).unwrap_or(Value::Null),
            ))
        }
        ("evaluate", "deduplicateRules") => {
            let rules: Vec<Rule> = serde_json::from_value(clean_arg(0)).unwrap_or_default();
            Ok(FnOutcome::Defined(
                serde_json::to_value(deduplicate_rules(&rules)).unwrap_or(Value::Null),
            ))
        }
        ("evaluate", "ruleKey") => {
            let rule: Rule = serde_json::from_value(clean_arg(0)).map_err(|e| ThrownErr {
                name: "Error".to_owned(),
                message: e.to_string(),
                payload: json!({ "message": e.to_string() }),
            })?;
            Ok(FnOutcome::Defined(Value::String(rule_key(&rule))))
        }
        ("evaluate", "normaliseStringRule") => {
            let rule = opt_str_arg(0).unwrap_or_default();
            let tier: RuleTier = serde_json::from_value(clean_arg(1)).map_err(|e| ThrownErr {
                name: "Error".to_owned(),
                message: e.to_string(),
                payload: json!({ "message": e.to_string() }),
            })?;
            Ok(FnOutcome::Defined(
                serde_json::to_value(normalise_string_rule(&rule, tier)).unwrap_or(Value::Null),
            ))
        }
        ("evaluate", "parseRulePattern") => {
            let pat = opt_str_arg(0).unwrap_or_default();
            Ok(FnOutcome::Defined(
                serde_json::to_value(parse_rule_pattern(&pat)).unwrap_or(Value::Null),
            ))
        }
        ("evaluate", "ruleToString") => {
            let rule: Rule = serde_json::from_value(clean_arg(0)).map_err(|e| ThrownErr {
                name: "Error".to_owned(),
                message: e.to_string(),
                payload: json!({ "message": e.to_string() }),
            })?;
            Ok(FnOutcome::Defined(Value::String(rule_to_string(&rule))))
        }
        ("evaluate", "stepSource") => {
            let step = serde_json::from_value(clean_arg(0)).map_err(|e| ThrownErr {
                name: "Error".to_owned(),
                message: e.to_string(),
                payload: json!({ "message": e.to_string() }),
            })?;
            Ok(FnOutcome::Defined(Value::String(step_source(&step))))
        }
        ("evaluate", "mapMode") => {
            let mode: PermissionMode =
                serde_json::from_value(clean_arg(0)).unwrap_or(PermissionMode::Standard);
            Ok(FnOutcome::Defined(Value::String(
                map_mode(mode).as_str().to_owned(),
            )))
        }
        ("evaluate", "mostRestrictiveMode") => {
            let a = opt_str_arg(0)
                .and_then(|s| serde_json::from_value::<PermissionMode>(Value::String(s)).ok());
            let b = opt_str_arg(1)
                .and_then(|s| serde_json::from_value::<PermissionMode>(Value::String(s)).ok());
            match most_restrictive_mode(a, b) {
                Some(m) => Ok(FnOutcome::Defined(Value::String(m.as_str().to_owned()))),
                None => Ok(FnOutcome::Undefined),
            }
        }
        ("evaluate", "delegationLimits") => {
            let mut blocks: Vec<Option<Delegation>> = Vec::new();
            for a in &args {
                match a.opt_value() {
                    None => blocks.push(None),
                    Some(v) if v.is_null() => blocks.push(None),
                    Some(v) => blocks.push(serde_json::from_value(strip_undefined_markers(v)).ok()),
                }
            }
            let refs: Vec<Option<&Delegation>> = blocks.iter().map(|b| b.as_ref()).collect();
            match delegation_limits(&refs) {
                Some(lim) => Ok(FnOutcome::Defined(
                    serde_json::to_value(lim).unwrap_or(Value::Null),
                )),
                None => Ok(FnOutcome::Undefined),
            }
        }
        ("loader", "mergeLayerPolicies") => {
            let layers: Vec<PolicyLayerInput> =
                serde_json::from_value(clean_arg(0)).map_err(|e| ThrownErr {
                    name: "Error".to_owned(),
                    message: e.to_string(),
                    payload: json!({ "message": e.to_string() }),
                })?;
            let merged = merge_layer_policies(&layers);
            Ok(FnOutcome::Defined(json!({
                "defaultMode": map_mode(merged.default_mode).as_str(),
                "rules": merged.rules,
                "layers": merged.layers,
                "delegation": merged.delegation,
            })))
        }
        ("compat/codecs", fn_name) => {
            let val = clean_arg(0);
            let policy_parsed = || -> Result<AgentPermissionPolicy, ThrownErr> {
                serde_json::from_value(val.clone()).map_err(|e| ThrownErr {
                    name: "Error".to_owned(),
                    message: e.to_string(),
                    payload: json!({ "message": e.to_string() }),
                })
            };
            let res =
                match fn_name {
                    "CODECS.claude-code.decode" => claude_code_decode(&val)
                        .map(|p| serde_json::to_value(p).unwrap_or(Value::Null)),
                    "CODECS.claude-code.encode" => claude_code_encode(&policy_parsed()?),
                    "CODECS.opencode.decode" => opencode_decode(&val)
                        .map(|p| serde_json::to_value(p).unwrap_or(Value::Null)),
                    "CODECS.opencode.encode" => opencode_encode(&policy_parsed()?),
                    "CODECS.crush.decode" => {
                        crush_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                    }
                    "CODECS.crush.encode" => crush_encode(&policy_parsed()?),
                    "CODECS.kiro.decode" => {
                        kiro_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                    }
                    "CODECS.kiro.encode" => kiro_encode(&policy_parsed()?),
                    "CODECS.codex.decode" => {
                        codex_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                    }
                    "CODECS.codex.encode" => codex_encode(&policy_parsed()?),
                    "encodeCodex" => encode_codex(&policy_parsed()?)
                        .map(|c| serde_json::to_value(c).unwrap_or(Value::Null)),
                    "CODECS.omp.parse" => omp_parse(&val),
                    "CODECS.omp.decode" => {
                        omp_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                    }
                    "CODECS.omp.encode" => omp_encode(&policy_parsed()?),
                    "CODEX_EXECPOLICY_RULES_PATH" => {
                        Ok(Value::String(CODEX_EXECPOLICY_RULES_PATH.to_owned()))
                    }
                    "OMP_APPROVAL_MODES" => Ok(json!(OMP_APPROVAL_MODES)),
                    "OPENCODE_NATIVE_KEYS" => Ok(json!(OPENCODE_NATIVE_KEYS)),
                    "KIRO_TOOL_NAMES" => Ok(json!(KIRO_TOOL_NAMES)),
                    "MODELLED_PATHS" => {
                        let mut map = Map::new();
                        for id in [AgentId::ClaudeCode, AgentId::Opencode, AgentId::Kiro] {
                            if let Some(paths) = modelled_paths(id) {
                                map.insert(id.as_str().to_owned(), json!(paths));
                            }
                        }
                        Ok(Value::Object(map))
                    }
                    other => {
                        return Err(ThrownErr {
                            name: "UnsupportedTestFn".to_owned(),
                            message: format!("unknown compat/codecs fn: {other}"),
                            payload: Value::Null,
                        });
                    }
                };
            res.map(FnOutcome::Defined).map_err(codec_err_to_thrown)
        }
        ("api", "detectFormatFromPath") => {
            let p = opt_str_arg(0).unwrap_or_default();
            match detect_format_from_path(&p) {
                Some(f) => Ok(FnOutcome::Defined(Value::String(f.as_str().to_owned()))),
                None => Ok(FnOutcome::Undefined),
            }
        }
        ("api", "resolveFormat") => {
            let spec = opt_str_arg(0).unwrap_or_default();
            match resolve_format(&spec) {
                Some(f) => Ok(FnOutcome::Defined(Value::String(f.as_str().to_owned()))),
                None => Ok(FnOutcome::Undefined),
            }
        }
        ("api", "detectFormat") => {
            let val = clean_arg(0);
            match detect_format(&val) {
                Some(f) => Ok(FnOutcome::Defined(Value::String(f.as_str().to_owned()))),
                None => Ok(FnOutcome::Undefined),
            }
        }
        ("api", "convert") => {
            let from = match opt_str_arg(0) {
                None => None,
                Some(s) => Some(s.parse::<Format>().map_err(|_| ThrownErr {
                    name: "TypeError".to_owned(),
                    message: format!("unknown from format: {s}"),
                    payload: json!({ "message": format!("unknown from format: {s}") }),
                })?),
            };
            let to_str = opt_str_arg(1).unwrap_or_default();
            let to = to_str.parse::<Format>().map_err(|_| ThrownErr {
                name: "TypeError".to_owned(),
                message: format!("unknown to format: {to_str}"),
                payload: json!({ "message": format!("unknown to format: {to_str}") }),
            })?;
            let json_arg = clean_arg(2);
            convert(from, to, &json_arg)
                .map(|r| FnOutcome::Defined(serde_json::to_value(r).unwrap_or(Value::Null)))
                .map_err(api_err_to_thrown)
        }
        ("api", "validate") => {
            let res = validate(&clean_arg(0));
            Ok(FnOutcome::Defined(
                serde_json::to_value(res).unwrap_or(Value::Null),
            ))
        }
        ("api", "check") => {
            let tool = opt_str_arg(0).unwrap_or_default();
            let input = opt_str_arg(1).unwrap_or_default();
            let json_arg = clean_arg(2);
            let ctx = args
                .get(3)
                .and_then(ArgVal::opt_value)
                .map(decode_eval_context)
                .transpose()
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?;
            api_check(&tool, &input, &json_arg, ctx.as_ref())
                .map(|r| FnOutcome::Defined(serde_json::to_value(r).unwrap_or(Value::Null)))
                .map_err(api_err_to_thrown)
        }
        ("api", "replay") => {
            let json_arg = clean_arg(0);
            let transcript = opt_str_arg(1).unwrap_or_default();
            replay(&json_arg, &transcript)
                .map(|r| FnOutcome::Defined(serde_json::to_value(r).unwrap_or(Value::Null)))
                .map_err(api_err_to_thrown)
        }
        ("api", "suggest") => {
            let transcript = opt_str_arg(0).unwrap_or_default();
            let opts: SuggestOptions = serde_json::from_value(clean_arg(1)).unwrap_or_default();
            suggest(&transcript, &opts)
                .map(|r| FnOutcome::Defined(serde_json::to_value(r).unwrap_or(Value::Null)))
                .map_err(api_err_to_thrown)
        }
        ("replay", "parseTranscript") => {
            let text = opt_str_arg(0).unwrap_or_default();
            parse_transcript(&text)
                .map(|calls| FnOutcome::Defined(serde_json::to_value(calls).unwrap_or(Value::Null)))
                .map_err(|msg| ThrownErr {
                    name: "SyntaxError".to_owned(),
                    message: msg.clone(),
                    payload: json!({ "message": msg }),
                })
        }
        ("replay", "replayCalls") => {
            let policy = decode_permission_policy(raw_args.first().unwrap_or(&Value::Null))
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?;
            let calls: Vec<ToolCall> = serde_json::from_value(clean_arg(1)).unwrap_or_default();
            let report = replay_calls(&policy, &calls);
            Ok(FnOutcome::Defined(
                serde_json::to_value(report).unwrap_or(Value::Null),
            ))
        }
        ("replay", "suggestRules") => {
            let calls: Vec<ToolCall> = serde_json::from_value(clean_arg(0)).unwrap_or_default();
            let policy = decode_permission_policy(raw_args.get(1).unwrap_or(&Value::Null))
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?;
            let min_count = usize::try_from(clean_arg(2).as_u64().unwrap_or(1)).unwrap_or(1);
            let suggestions = suggest_rules(&calls, &policy, min_count);
            Ok(FnOutcome::Defined(
                serde_json::to_value(suggestions).unwrap_or(Value::Null),
            ))
        }
        ("prompt-tool", "toolSubjects") => {
            let tool = opt_str_arg(0).unwrap_or_default();
            let input_map = clean_arg(1).as_object().cloned().unwrap_or_default();
            let root = opt_str_arg(2).unwrap_or_else(|| "/".to_owned());
            match tool_subjects(&tool, &input_map, &root) {
                Some(list) => Ok(FnOutcome::Defined(json!(list))),
                None => Ok(FnOutcome::Undefined),
            }
        }
        ("prompt-tool", "promptToolContent") => {
            let req: PermissionPromptResult =
                serde_json::from_value(clean_arg(0)).map_err(|e| ThrownErr {
                    name: "Error".to_owned(),
                    message: e.to_string(),
                    payload: json!({ "message": e.to_string() }),
                })?;
            Ok(FnOutcome::Defined(
                serde_json::to_value(prompt_tool_content(&req)).unwrap_or(Value::Null),
            ))
        }
        (m, f) => Err(ThrownErr {
            name: "UnsupportedTestFn".to_owned(),
            message: format!("unhandled test fn {m}.{f}"),
            payload: Value::Null,
        }),
    }
}

fn at_path(root: &Value, path: &[Value]) -> Option<Value> {
    let mut cur: Value = root.clone();
    for seg in path {
        if let Some(key) = seg.as_str() {
            if key == "length" {
                cur = match &cur {
                    Value::Array(a) => json!(a.len()),
                    Value::String(s) => json!(s.chars().count()),
                    Value::Object(m) => json!(m.len()),
                    _ => return None,
                };
            } else {
                cur = cur.as_object()?.get(key)?.clone();
            }
        } else {
            let idx = seg.as_u64()?;
            cur = cur.as_array()?.get(idx as usize)?.clone();
        }
    }
    Some(cur)
}

fn matches_subset(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(a_map), Value::Object(e_map)) => e_map
            .iter()
            .all(|(k, ev)| a_map.get(k).is_some_and(|av| matches_subset(av, ev))),
        (Value::Array(a_arr), Value::Array(e_arr)) => e_arr
            .iter()
            .all(|ev| a_arr.iter().any(|av| matches_subset(av, ev))),
        _ => actual == expected,
    }
}

fn values_equal(actual: &Value, expected: &Value, unordered: bool) -> bool {
    if !unordered {
        return actual == expected;
    }
    match (actual, expected) {
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            let mut matched = vec![false; b.len()];
            a.iter().all(|ai| {
                for (j, bj) in b.iter().enumerate() {
                    if !matched[j] && values_equal(ai, bj, false) {
                        matched[j] = true;
                        return true;
                    }
                }
                false
            })
        }
        _ => actual == expected,
    }
}

fn run_checks(root: &Value, checks: &[Value], case_id: &str) -> Result<(), String> {
    for (idx, chk) in checks.iter().enumerate() {
        let Some(chk_obj) = chk.as_object() else {
            return Err(format!("{case_id} check[{idx}]: not an object"));
        };
        let path = chk_obj
            .get("at")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let target = at_path(root, &path);

        if chk_obj.get("present").and_then(Value::as_bool) == Some(true) && target.is_none() {
            return Err(format!(
                "{case_id} check[{idx}]: expected path {path:?} to be present"
            ));
        }
        if chk_obj.get("absent").and_then(Value::as_bool) == Some(true) && target.is_some() {
            return Err(format!(
                "{case_id} check[{idx}]: expected path {path:?} to be absent, got {target:?}"
            ));
        }
        if let Some(eq) = chk_obj.get("equals") {
            let unordered = chk_obj.get("unordered").and_then(Value::as_bool) == Some(true);
            let actual = target.as_ref().unwrap_or(&Value::Null);
            if !values_equal(actual, eq, unordered) {
                return Err(format!(
                    "{case_id} check[{idx}]: at {path:?}\n  expected: {eq}\n  actual:   {actual}"
                ));
            }
        }
        if let Some(neq) = chk_obj.get("notEquals") {
            let actual = target.as_ref().unwrap_or(&Value::Null);
            if actual == neq {
                return Err(format!(
                    "{case_id} check[{idx}]: at {path:?} unexpectedly equalled {neq}"
                ));
            }
        }
        if let Some(sub) = chk_obj.get("subset") {
            let actual = target.as_ref().unwrap_or(&Value::Null);
            if !matches_subset(actual, sub) {
                return Err(format!(
                    "{case_id} check[{idx}]: at {path:?} subset mismatch\n  want subset: {sub}\n  actual:      {actual}"
                ));
            }
        }
        if let Some(cont) = chk_obj.get("contains") {
            let actual = target
                .as_ref()
                .ok_or_else(|| format!("{case_id} check[{idx}]: missing target for contains"))?;
            let ok = match (actual, cont) {
                (Value::String(s), Value::String(needle)) => s.contains(needle),
                (Value::Array(arr), item) => arr.contains(item),
                _ => false,
            };
            if !ok {
                return Err(format!(
                    "{case_id} check[{idx}]: at {path:?} expected {actual} to contain {cont}"
                ));
            }
        }
        if let Some(excl) = chk_obj.get("excludes") {
            let actual = target.as_ref().unwrap_or(&Value::Null);
            let bad = match (actual, excl) {
                (Value::String(s), Value::String(needle)) => s.contains(needle),
                (Value::Array(arr), item) => arr.contains(item),
                _ => false,
            };
            if bad {
                return Err(format!(
                    "{case_id} check[{idx}]: at {path:?} expected {actual} to exclude {excl}"
                ));
            }
        }
    }
    Ok(())
}

fn skip_ws(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && bytes[*i].is_ascii_whitespace() {
        *i += 1;
    }
}

fn skip_json_string(bytes: &[u8], i: &mut usize) -> bool {
    if bytes.get(*i) != Some(&b'"') {
        return false;
    }
    *i += 1;
    while *i < bytes.len() {
        match bytes[*i] {
            b'\\' => *i = (*i + 2).min(bytes.len()),
            b'"' => {
                *i += 1;
                return true;
            }
            _ => *i += 1,
        }
    }
    false
}

fn skip_json_value(bytes: &[u8], i: &mut usize) -> bool {
    skip_ws(bytes, i);
    if *i >= bytes.len() {
        return false;
    }
    match bytes[*i] {
        b'"' => skip_json_string(bytes, i),
        b'{' | b'[' => {
            let mut depth = 0usize;
            while *i < bytes.len() {
                match bytes[*i] {
                    b'"' => {
                        if !skip_json_string(bytes, i) {
                            return false;
                        }
                    }
                    b'{' | b'[' => {
                        depth += 1;
                        *i += 1;
                    }
                    b'}' | b']' => {
                        depth = depth.saturating_sub(1);
                        *i += 1;
                        if depth == 0 {
                            return true;
                        }
                    }
                    _ => *i += 1,
                }
            }
            false
        }
        _ => {
            while *i < bytes.len()
                && !matches!(bytes[*i], b',' | b'}' | b']')
                && !bytes[*i].is_ascii_whitespace()
            {
                *i += 1;
            }
            true
        }
    }
}

fn extract_object_field<'a>(src: &'a str, target_key: &str) -> Option<&'a str> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    skip_ws(bytes, &mut i);
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    i += 1;
    loop {
        skip_ws(bytes, &mut i);
        if bytes.get(i) == Some(&b'}') || i >= bytes.len() {
            return None;
        }
        if bytes.get(i) == Some(&b',') {
            i += 1;
            skip_ws(bytes, &mut i);
            if bytes.get(i) == Some(&b'}') || i >= bytes.len() {
                return None;
            }
        }
        let key_start = i;
        if !skip_json_string(bytes, &mut i) {
            return None;
        }
        let parsed_key: String = serde_json::from_str(&src[key_start..i]).ok()?;
        skip_ws(bytes, &mut i);
        if bytes.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        skip_ws(bytes, &mut i);
        let val_start = i;
        if !skip_json_value(bytes, &mut i) {
            return None;
        }
        if parsed_key == target_key {
            return Some(&src[val_start..i]);
        }
    }
}

fn split_json_array(src: &str) -> Option<Vec<&str>> {
    let bytes = src.as_bytes();
    let mut i = 0usize;
    skip_ws(bytes, &mut i);
    if bytes.get(i) != Some(&b'[') {
        return None;
    }
    i += 1;
    let mut items = Vec::new();
    loop {
        skip_ws(bytes, &mut i);
        if bytes.get(i) == Some(&b']') {
            return Some(items);
        }
        let val_start = i;
        if !skip_json_value(bytes, &mut i) {
            return None;
        }
        items.push(&src[val_start..i]);
        skip_ws(bytes, &mut i);
        match bytes.get(i) {
            Some(&b',') => i += 1,
            Some(&b']') => return Some(items),
            _ => return None,
        }
    }
}

fn extract_step_raw_args(
    raw_case: Option<&str>,
    step_idx: usize,
    has_steps_array: bool,
) -> Vec<&str> {
    let Some(case_slice) = raw_case else {
        return Vec::new();
    };
    let step_slice = if has_steps_array {
        let Some(steps_arr) = extract_object_field(case_slice, "steps").and_then(split_json_array)
        else {
            return Vec::new();
        };
        let Some(&step) = steps_arr.get(step_idx) else {
            return Vec::new();
        };
        step
    } else {
        case_slice
    };
    extract_object_field(step_slice, "args")
        .and_then(split_json_array)
        .unwrap_or_default()
}

fn verify_case(
    case: &Value,
    raw_case: Option<&str>,
    skipped_rust: &mut usize,
    skipped_io: &mut usize,
) -> Result<(), String> {
    let id = case
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("<unknown>");
    if let Some(skips) = case.get("skip").and_then(Value::as_array)
        && skips.iter().any(|s| s.as_str() == Some("rust"))
    {
        *skipped_rust += 1;
        return Ok(());
    }

    let kind = case.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "evaluate" => {
            let policy = decode_permission_policy(case.get("policy").unwrap_or(&Value::Null))?;
            let tool = case.get("tool").and_then(Value::as_str).unwrap_or("");
            let input = case.get("input").and_then(Value::as_str).unwrap_or("");
            let ctx = case
                .get("context")
                .map(decode_eval_context)
                .transpose()?
                .unwrap_or_default();
            let expected_str = case.get("expect").and_then(Value::as_str).unwrap_or("");
            let expected: PermissionDecision =
                serde_json::from_value(Value::String(expected_str.to_owned()))
                    .map_err(|e| format!("{id}: invalid expected decision: {e}"))?;

            let got = try_evaluate(&policy, tool, input, &ctx)
                .map_err(|e| format!("{id}: evaluate failed: {e}"))?;
            if got != expected {
                return Err(format!(
                    "{id}: evaluate({tool:?}, {input:?}) = {got:?}, expected {expected:?}"
                ));
            }
            let compiled_got = compile(&policy)
                .try_evaluate(tool, input, &ctx)
                .map_err(|e| format!("{id}: compiled evaluate failed: {e}"))?;
            if compiled_got != expected {
                return Err(format!("{id}: compiled evaluate mismatch"));
            }
            let try_compiled_got = try_compile(&policy)
                .and_then(|c| c.try_evaluate(tool, input, &ctx))
                .map_err(|e| format!("{id}: try_compile evaluate failed: {e}"))?;
            if try_compiled_got != expected {
                return Err(format!("{id}: try_compile evaluate mismatch"));
            }

            if let Some(exp_steps) = case.get("steps").and_then(Value::as_array) {
                let exp = try_explain(&policy, tool, input, &ctx)
                    .map_err(|e| format!("{id}: explain failed: {e}"))?;
                let got_pairs: Vec<(String, String)> = exp
                    .steps
                    .iter()
                    .map(|s| (s.command.clone(), s.decision.as_str().to_owned()))
                    .collect();
                let want_pairs: Vec<(String, String)> = exp_steps
                    .iter()
                    .filter_map(|row| {
                        let a = row.as_array()?;
                        Some((
                            a.first()?.as_str()?.to_owned(),
                            a.get(1)?.as_str()?.to_owned(),
                        ))
                    })
                    .collect();
                if got_pairs != want_pairs {
                    return Err(format!(
                        "{id}: steps mismatch\n  want: {want_pairs:?}\n  got:  {got_pairs:?}"
                    ));
                }
            }
            Ok(())
        }
        "layered" => {
            if case.get("load").is_some() || case.get("layers").is_none() {
                *skipped_io += 1;
                return Ok(());
            }
            let layers_raw = case
                .get("layers")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut layer_inputs = Vec::new();
            for l in &layers_raw {
                let src = l
                    .get("source")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let ceiling = l.get("ceiling").and_then(Value::as_bool);
                let pol_raw = l.get("policy").cloned().unwrap_or_else(|| json!({}));
                let policy: AgentPermissionPolicy =
                    serde_json::from_value(strip_undefined_markers(&pol_raw))
                        .map_err(|e| format!("{id}: layer policy parse failed: {e}"))?;
                layer_inputs.push(PolicyLayerInput {
                    source: src,
                    policy,
                    ceiling,
                });
            }
            let merged = merge_layer_policies(&layer_inputs);
            if let Some(exp_policy) = case.get("expectPolicy") {
                let merged_val = json!({
                    "defaultMode": map_mode(merged.default_mode).as_str(),
                    "rules": merged.rules,
                    "layers": merged.layers,
                    "delegation": merged.delegation,
                });
                if !matches_subset(&merged_val, exp_policy) {
                    return Err(format!(
                        "{id}: expectPolicy mismatch\n  want subset: {exp_policy}\n  actual:      {merged_val}"
                    ));
                }
            }
            if let Some(calls) = case.get("calls").and_then(Value::as_array) {
                for (ci, call) in calls.iter().enumerate() {
                    let tool = call.get("tool").and_then(Value::as_str).unwrap_or("");
                    let input = call.get("input").and_then(Value::as_str).unwrap_or("");
                    let ctx = call
                        .get("context")
                        .map(decode_eval_context)
                        .transpose()?
                        .unwrap_or_default();
                    let exp = explain(&merged, tool, input, &ctx);
                    if let Some(want) = call.get("expect").and_then(Value::as_str)
                        && exp.decision.as_str() != want
                    {
                        return Err(format!(
                            "{id} call[{ci}]: decision {} != {want}",
                            exp.decision.as_str()
                        ));
                    }
                    if let Some(want_layer) = call.get("layer").and_then(Value::as_str) {
                        let actual_layer = exp.steps.iter().find_map(|s| s.layer.as_deref());
                        if actual_layer != Some(want_layer) {
                            return Err(format!(
                                "{id} call[{ci}]: layer {actual_layer:?} != {want_layer:?}"
                            ));
                        }
                    }
                }
            }
            Ok(())
        }
        "prompt" => {
            let policy = decode_permission_policy(case.get("policy").unwrap_or(&Value::Null))?;
            let root = case.get("root").and_then(Value::as_str).unwrap_or("/");
            let ctx = case
                .get("context")
                .map(decode_eval_context)
                .transpose()?
                .unwrap_or_default();
            let req_val = strip_undefined_markers(case.get("request").unwrap_or(&Value::Null));
            let request: PermissionPromptRequest = serde_json::from_value(req_val)
                .map_err(|e| format!("{id}: invalid prompt request: {e}"))?;

            let mut asked: Vec<String> = Vec::new();
            let result = match evaluate_permission_prompt(&policy, &request, root, &ctx) {
                PromptResolution::Immediate(res) => res,
                PromptResolution::Ask {
                    subject,
                    explanation,
                } => {
                    if let Some(approval_val) = case.get("approval") {
                        asked.push(format!(
                            "{} {} {}",
                            request.tool_name,
                            subject,
                            explanation.decision.as_str()
                        ));
                        serde_json::from_value(strip_undefined_markers(approval_val))
                            .map_err(|e| format!("{id}: invalid approval payload: {e}"))?
                    } else {
                        default_deny_for_ask(&request.tool_name, &explanation)
                    }
                }
            };

            let res_val = serde_json::to_value(&result)
                .map_err(|e| format!("{id}: serialize prompt result: {e}"))?;
            let exp_obj = case
                .get("expect")
                .and_then(Value::as_object)
                .ok_or_else(|| format!("{id}: prompt expect not an object"))?;
            let mut rest = Map::new();
            for (k, v) in exp_obj {
                if k != "messageIncludes" {
                    rest.insert(k.clone(), v.clone());
                }
            }
            let rest_val = Value::Object(rest);
            if res_val.get("behavior").and_then(Value::as_str) == Some("allow") {
                if res_val != rest_val {
                    return Err(format!(
                        "{id}: allow prompt mismatch\n  want: {rest_val}\n  got:  {res_val}"
                    ));
                }
            } else if !matches_subset(&res_val, &rest_val) {
                return Err(format!(
                    "{id}: prompt subset mismatch\n  want subset: {rest_val}\n  got:         {res_val}"
                ));
            }

            if let Some(subs) = exp_obj.get("messageIncludes").and_then(Value::as_array) {
                let msg = res_val.get("message").and_then(Value::as_str).unwrap_or("");
                let mut pos = 0usize;
                for sub in subs {
                    let Some(s) = sub.as_str() else { continue };
                    let Some(found) = msg[pos..].find(s) else {
                        return Err(format!("{id}: prompt message missing {s:?} in {msg:?}"));
                    };
                    pos += found + s.len();
                }
            }

            let want_asked: Vec<String> = case
                .get("asked")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            if asked != want_asked {
                return Err(format!(
                    "{id}: asked mismatch\n  want: {want_asked:?}\n  got:  {asked:?}"
                ));
            }
            Ok(())
        }
        "shell-differential" => {
            fn is_env_assignment(word: &str) -> bool {
                let Some((name, _)) = word.split_once('=') else {
                    return false;
                };
                let mut chars = name.chars();
                let Some(first) = chars.next() else {
                    return false;
                };
                (first.is_ascii_alphabetic() || first == '_')
                    && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
            }

            let lines = case
                .get("lines")
                .and_then(Value::as_array)
                .ok_or_else(|| format!("{id}: missing lines[]"))?;
            let mut splittable = 0usize;
            for entry in lines {
                let line = entry.get("line").and_then(Value::as_str).unwrap_or("");
                let Some(commands) = split_shell_command(line) else {
                    continue;
                };
                splittable += 1;
                let mut words = std::collections::BTreeSet::new();
                for cmd in commands {
                    if let Some(w) = cmd
                        .split_whitespace()
                        .find(|w| !w.is_empty() && !is_env_assignment(w))
                    {
                        words.insert(w.to_owned());
                    }
                }
                if let Some(ran) = entry.get("ran").and_then(Value::as_array) {
                    for marker in ran {
                        if let Some(m) = marker.as_str()
                            && !words.contains(m)
                        {
                            return Err(format!(
                                "{id}: line {line:?} missing marker {m:?}; got {words:?}"
                            ));
                        }
                    }
                }
            }
            let min_share = case
                .get("minimumSplittableShare")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let share = (splittable as f64) / (lines.len().max(1) as f64);
            if share < min_share {
                return Err(format!(
                    "{id}: splittable share {share} < minimumSplittableShare {min_share}"
                ));
            }
            Ok(())
        }
        "function" | "steps" => {
            let steps_opt = case.get("steps").and_then(Value::as_array);
            let has_steps_array = steps_opt.is_some();
            let steps: Vec<&Value> = steps_opt
                .map(|arr| arr.iter().collect())
                .unwrap_or_else(|| vec![case]);
            for (step_idx, s) in steps.into_iter().enumerate() {
                if s.get("files").is_some() {
                    *skipped_io += 1;
                    return Ok(());
                }
                let module = s.get("module").and_then(Value::as_str).unwrap_or("");
                let function = s.get("function").and_then(Value::as_str).unwrap_or("");
                if module == "prompt-tool" && function == "createPermissionPrompt" {
                    *skipped_io += 1;
                    return Ok(());
                }
                let raw_args = s
                    .get("args")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let raw_arg_slices = extract_step_raw_args(raw_case, step_idx, has_steps_array);

                let outcome = eval_function(module, function, &raw_args, &raw_arg_slices);
                match outcome {
                    Err(thrown) => {
                        if thrown.name == "UnsupportedTestFn" {
                            *skipped_io += 1;
                            return Ok(());
                        }
                        let Some(throws) = s.get("throws").and_then(Value::as_object) else {
                            return Err(format!(
                                "{id}: unexpected throw ({}: {})",
                                thrown.name, thrown.message
                            ));
                        };
                        if let Some(want_name) = throws.get("name").and_then(Value::as_str)
                            && thrown.name != want_name
                        {
                            return Err(format!(
                                "{id}: error name '{}' != '{want_name}'",
                                thrown.name
                            ));
                        }
                        if let Some(subs) = throws.get("message").and_then(Value::as_array) {
                            let mut pos = 0usize;
                            for sub in subs {
                                let Some(s_str) = sub.as_str() else { continue };
                                let Some(found) = thrown.message[pos..].find(s_str) else {
                                    return Err(format!(
                                        "{id}: error message missing {s_str:?} in {:?}",
                                        thrown.message
                                    ));
                                };
                                pos += found + s_str.len();
                            }
                        }
                        if let Some(checks) = throws.get("checks").and_then(Value::as_array) {
                            run_checks(&thrown.payload, checks, id)?;
                        }
                    }
                    Ok(val_out) => {
                        if s.get("throws").is_some() {
                            return Err(format!("{id}: expected throw, got success: {val_out:?}"));
                        }
                        if s.get("expectUndefined").and_then(Value::as_bool) == Some(true) {
                            match val_out {
                                FnOutcome::Undefined => {}
                                FnOutcome::Defined(v) => {
                                    return Err(format!("{id}: expected undefined, got {v}"));
                                }
                            }
                        } else if let Some(exp) = s.get("expect") {
                            if is_undef(exp) {
                                match val_out {
                                    FnOutcome::Undefined => {}
                                    FnOutcome::Defined(v) => {
                                        return Err(format!("{id}: expected undefined, got {v}"));
                                    }
                                }
                            } else {
                                let unordered =
                                    s.get("unordered").and_then(Value::as_bool) == Some(true);
                                let mut anchors = BTreeMap::new();
                                let decoded_exp = match decode_special_value(exp, &mut anchors) {
                                    ArgVal::Defined(v) => strip_undefined_markers(&v),
                                    ArgVal::Undefined => {
                                        return Err(format!("{id}: unexpected undef expect"));
                                    }
                                };
                                let FnOutcome::Defined(ref got_val) = val_out else {
                                    return Err(format!(
                                        "{id}: expected {decoded_exp}, got undefined"
                                    ));
                                };
                                if !values_equal(got_val, &decoded_exp, unordered) {
                                    return Err(format!(
                                        "{id}: mismatch\n  want: {decoded_exp}\n  got:  {got_val}"
                                    ));
                                }
                            }
                        }
                        if let Some(checks) = s.get("checks").and_then(Value::as_array) {
                            let got_val = match val_out {
                                FnOutcome::Defined(ref v) => v.clone(),
                                FnOutcome::Undefined => Value::Null,
                            };
                            run_checks(&got_val, checks, id)?;
                        }
                    }
                }
            }
            Ok(())
        }
        "cli" | "mcp" | "watch" => {
            *skipped_io += 1;
            Ok(())
        }
        other => Err(format!("{id}: unexpected kind {other:?}")),
    }
}

#[test]
fn prompt_tool_sans_io_direct_coverage() {
    let policy = PermissionPolicy {
        default_mode: PermissionMode::Standard,
        rules: vec![
            Rule {
                tool: "Write".to_owned(),
                pattern: Some("./secrets/**".to_owned()),
                tier: RuleTier::Deny,
                approvers: None,
                hidden: None,
                when: None,
            },
            Rule {
                tool: "Read".to_owned(),
                pattern: Some("./src/**".to_owned()),
                tier: RuleTier::Allow,
                approvers: None,
                hidden: None,
                when: None,
            },
        ],
        ..PermissionPolicy::default()
    };

    let req = PermissionPromptRequest {
        tool_name: "Write".to_owned(),
        input: [("file_path".to_owned(), json!("/repo/secrets/key.txt"))]
            .into_iter()
            .collect(),
        tool_use_id: Some("tu_1".to_owned()),
    };
    let res = evaluate_permission_prompt(&policy, &req, "/repo", &EvaluationContext::default());
    match res {
        PromptResolution::Immediate(PermissionPromptResult::Deny { message }) => {
            assert!(message.contains("Write(./secrets/**)"), "msg={message}");
        }
        other => panic!("expected Immediate Deny, got {other:?}"),
    }

    let ask_req = PermissionPromptRequest {
        tool_name: "Bash".to_owned(),
        input: [("command".to_owned(), json!("ls"))].into_iter().collect(),
        tool_use_id: None,
    };
    match evaluate_permission_prompt(&policy, &ask_req, "/repo", &EvaluationContext::default()) {
        PromptResolution::Ask { explanation, .. } => {
            let denied = default_deny_for_ask("Bash", &explanation);
            assert!(matches!(denied, PermissionPromptResult::Deny { .. }));
        }
        other => panic!("expected Ask, got {other:?}"),
    }
    let _ = judge_subjects;
}

#[test]
fn run_sans_io_conformance_corpus() {
    let root = corpus_root();
    let dirs = [
        "shell", "remote", "profiles", "confine", "evaluate", "validate", "codec", "api", "replay",
        "prompt", "loader",
    ];

    let mut total_cases = 0usize;
    let mut skipped_rust = 0usize;
    let mut skipped_io = 0usize;
    let mut failures: Vec<String> = Vec::new();

    for dir in dirs {
        let dir_path = root.join(dir);
        let mut files: Vec<PathBuf> = fs::read_dir(&dir_path)
            .unwrap_or_else(|e| panic!("failed reading {dir_path:?}: {e}"))
            .filter_map(|e| e.ok().map(|ent| ent.path()))
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("json"))
            .collect();
        files.sort();

        for file in files {
            if dir == "loader"
                && file.file_name().and_then(|n| n.to_str()) != Some("loader-ceiling.json")
            {
                continue;
            }
            let text = fs::read_to_string(&file)
                .unwrap_or_else(|e| panic!("failed reading {file:?}: {e}"));
            let doc: Value = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("failed parsing {file:?}: {e}"));
            let cases = doc
                .get("cases")
                .and_then(Value::as_array)
                .unwrap_or_else(|| panic!("missing cases[] in {file:?}"));
            let raw_cases = extract_object_field(&text, "cases")
                .and_then(split_json_array)
                .unwrap_or_else(|| panic!("failed slicing raw cases[] in {file:?}"));
            assert_eq!(
                raw_cases.len(),
                cases.len(),
                "raw case slice count mismatch in {file:?}"
            );

            for (case, &raw_case) in cases.iter().zip(&raw_cases) {
                total_cases += 1;
                if let Err(msg) =
                    verify_case(case, Some(raw_case), &mut skipped_rust, &mut skipped_io)
                {
                    failures.push(format!("{}: {msg}", file.display()));
                }
            }
        }
    }

    let skipped_cases = skipped_rust + skipped_io;
    assert!(
        total_cases > 0,
        "conformance corpus discovery found 0 cases"
    );
    if !failures.is_empty() {
        panic!(
            "{} conformance failure(s) out of {} cases (rust_skipped={}, io_skipped={}):\n{}",
            failures.len(),
            total_cases,
            skipped_rust,
            skipped_io,
            failures.join("\n\n")
        );
    }
    assert!(
        total_cases - skipped_cases > 500,
        "too few executed cases: ran {}, rust_skipped={}, io_skipped={}",
        total_cases - skipped_cases,
        skipped_rust,
        skipped_io
    );
}
