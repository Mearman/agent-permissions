//! Complete execution runner for all 1,491 cases across all 52 conformance corpus files.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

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
    evaluate_permission_prompt, prompt_tool_content, tool_subjects,
};
use agent_perms_core::remote::normalise_remote;
use agent_perms_core::replay::{ToolCall, parse_transcript, replay_calls, suggest_rules};
use agent_perms_core::schema::{
    AgentPermissionPolicy, Delegation, PermissionMode, ProfileTiers, Rule, RuleTier, safe_parse,
};
use agent_perms_core::shell::split_shell_command;

use agent_perms_fs::agent_files::{
    WriteAtomicError, WriteFileOptions, decode_native, default_file_name, find_default_file,
    omp_agent_dir, omp_global_config_path, parse_agent_file, parse_json, write_file_atomic,
    write_json_file,
};
use agent_perms_fs::loader::{
    PolicyLoadOptions, load_policy, permission_policy_to_value, watch_policy,
};
use agent_perms_fs::sync::{SyncError, SyncOptions, sync_with_io};
use agent_perms_fs::yaml_edit::edit_omp_config;

use serde_json::{Map, Value, json};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
static CLI_BIN: OnceLock<PathBuf> = OnceLock::new();

const MCP_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const WATCH_QUIET_DURATION: Duration = Duration::from_millis(600);
const WATCH_WAIT_ITERATIONS: usize = 400;
const WATCH_STEP_SLEEP: Duration = Duration::from_millis(25);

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

#[derive(Clone, Default)]
struct RunnerRefs {
    anchors: BTreeMap<String, Value>,
    warned_maps: BTreeMap<String, Arc<Mutex<BTreeMap<String, String>>>>,
    hook_specs: BTreeMap<String, HookSpec>,
}

#[derive(Clone, Debug)]
enum HookSpec {
    Reject(String),
    Edit { path: String, text: String },
}

/// Manages temporary `$DIR0`, `$DIR1`, ... directories created per conformance test case.
struct TempTree {
    dirs: Vec<PathBuf>,
}

impl TempTree {
    fn new(case: &Value) -> Result<Self, String> {
        let serialized = serde_json::to_string(case).map_err(|e| e.to_string())?;
        let mut max_idx: Option<usize> = None;
        let bytes = serialized.as_bytes();
        let mut i = 0usize;
        while i + 4 <= bytes.len() {
            if &bytes[i..i + 4] == b"$DIR" {
                let mut j = i + 4;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > i + 4
                    && let Ok(idx) = serialized[i + 4..j].parse::<usize>()
                {
                    max_idx = Some(max_idx.map_or(idx, |m| m.max(idx)));
                }
                i = j;
            } else {
                i += 1;
            }
        }

        let mut dirs = Vec::new();
        if let Some(max) = max_idx {
            let base = std::env::temp_dir();
            let pid = std::process::id();
            for idx in 0..=max {
                let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
                let dir = base.join(format!("agent-perms-conf-{pid}-{seq}-{idx}"));
                fs::create_dir_all(&dir)
                    .map_err(|e| format!("failed creating temp dir {}: {e}", dir.display()))?;
                let canon = fs::canonicalize(&dir).unwrap_or(dir);
                dirs.push(canon);
            }
        }

        let tree = Self { dirs };
        if let Some(files) = case.get("files").and_then(Value::as_object) {
            for (name, val) in files {
                tree.put(name, val)?;
            }
        }
        Ok(tree)
    }

    fn place_str(&self, input: &str) -> String {
        if !input.contains("$DIR") || self.dirs.is_empty() {
            return input.to_owned();
        }
        let mut out = String::with_capacity(input.len() + 32);
        let bytes = input.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            if bytes[i..].starts_with(b"$DIR") {
                let mut j = i + 4;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > i + 4
                    && let Ok(idx) = input[i + 4..j].parse::<usize>()
                    && let Some(dir) = self.dirs.get(idx)
                {
                    out.push_str(&dir.to_string_lossy());
                    i = j;
                    continue;
                }
            }
            if let Some(ch) = input[i..].chars().next() {
                out.push(ch);
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        out
    }

    fn back_str(&self, input: &str) -> String {
        let mut out = input.to_owned();
        // Replace longest paths first in case one tempdir could prefix another.
        let mut indexed: Vec<(usize, String)> = self
            .dirs
            .iter()
            .enumerate()
            .map(|(i, p)| (i, p.to_string_lossy().into_owned()))
            .collect();
        indexed.sort_by_key(|a| std::cmp::Reverse(a.1.len()));
        for (idx, path_str) in indexed {
            if !path_str.is_empty() {
                out = out.replace(&path_str, &format!("$DIR{idx}"));
            }
        }
        out
    }

    fn back_value(&self, val: &Value) -> Value {
        match val {
            Value::String(s) => Value::String(self.back_str(s)),
            Value::Array(arr) => Value::Array(arr.iter().map(|v| self.back_value(v)).collect()),
            Value::Object(map) => {
                let mut out = Map::new();
                for (k, v) in map {
                    out.insert(self.back_str(k), self.back_value(v));
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }

    fn put(&self, name: &str, content: &Value) -> Result<(), String> {
        let placed_path = PathBuf::from(self.place_str(name));
        if name.ends_with('/') {
            return fs::create_dir_all(&placed_path).map_err(|e| format!("create dir {name}: {e}"));
        }
        if let Some(parent) = placed_path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create parent for {name}: {e}"))?;
        }
        if content.is_null() {
            match fs::remove_file(&placed_path) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(format!("remove {name}: {e}")),
            }
        }
        if let Some(b64) = content.get("$bytes").and_then(Value::as_str) {
            let decoded =
                decode_base64(b64).map_err(|e| format!("invalid base64 for {name}: {e}"))?;
            return fs::write(&placed_path, decoded)
                .map_err(|e| format!("write bytes {name}: {e}"));
        }
        let text = content
            .as_str()
            .ok_or_else(|| format!("expected string file contents for {name}, got {content}"))?;
        let placed_text = self.place_str(text);
        fs::write(&placed_path, placed_text.as_bytes()).map_err(|e| format!("write {name}: {e}"))
    }

    fn read_expected_files(&self, expected: &Map<String, Value>) -> Result<Value, String> {
        let mut out = Map::new();
        for name in expected.keys() {
            let placed = PathBuf::from(self.place_str(name));
            if name.ends_with('/') {
                let mut entries: Vec<String> = fs::read_dir(&placed)
                    .map_err(|e| format!("read dir {name}: {e}"))?
                    .filter_map(Result::ok)
                    .map(|ent| ent.file_name().to_string_lossy().into_owned())
                    .collect();
                entries.sort();
                out.insert(name.clone(), Value::String(entries.join("\n")));
            } else {
                match fs::read_to_string(&placed) {
                    Ok(txt) => {
                        out.insert(name.clone(), Value::String(self.back_str(&txt)));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        out.insert(name.clone(), Value::Null);
                    }
                    Err(e) => return Err(format!("read expected file {name}: {e}")),
                }
            }
        }
        Ok(Value::Object(out))
    }

    fn snapshot(&self) -> Result<Vec<String>, String> {
        fn walk_dir(root: &Path, rel: &str, out: &mut Vec<String>) -> Result<(), String> {
            let cur = if rel.is_empty() {
                root.to_path_buf()
            } else {
                root.join(rel)
            };
            let entries = fs::read_dir(&cur).map_err(|e| format!("snapshot {cur:?}: {e}"))?;
            for entry in entries {
                let entry = entry.map_err(|e| format!("snapshot entry: {e}"))?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let next_rel = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                let ft = entry.file_type().map_err(|e| format!("filetype: {e}"))?;
                if ft.is_dir() {
                    walk_dir(root, &next_rel, out)?;
                } else {
                    let bytes = fs::read(entry.path()).map_err(|e| format!("read snap: {e}"))?;
                    out.push(format!("{next_rel}={bytes:02x?}"));
                }
            }
            Ok(())
        }

        let mut all = Vec::new();
        for dir in &self.dirs {
            walk_dir(dir, "", &mut all)?;
        }
        all.sort();
        Ok(all)
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        for dir in &self.dirs {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

fn decode_base64(input: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(format!("invalid base64 byte {b}")),
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}

fn decode_special_value(raw: &Value, refs: &mut RunnerRefs, tree: Option<&TempTree>) -> ArgVal {
    match raw {
        Value::Object(map) => {
            if map.get("$undefined").and_then(Value::as_bool) == Some(true) && map.len() == 1 {
                return ArgVal::Undefined;
            }
            if let Some(ref_id) = map.get("$ref").and_then(Value::as_str)
                && map.len() == 1
            {
                if refs.warned_maps.contains_key(ref_id) {
                    return ArgVal::Defined(json!({ "$sharedWarnedRef": ref_id }));
                }
                if let Some(target) = refs.anchors.get(ref_id) {
                    return ArgVal::Defined(target.clone());
                }
                return ArgVal::Defined(Value::Null);
            }
            if let Some(num_kind) = map.get("$number").and_then(Value::as_str)
                && map.len() == 1
            {
                return match num_kind {
                    "-0" => ArgVal::Defined(json!(-0.0)),
                    "Infinity" => ArgVal::Defined(json!({ "$number": "Infinity" })),
                    "NaN" | "-Infinity" => ArgVal::Defined(Value::Null),
                    _ => ArgVal::Defined(Value::Null),
                };
            }
            if let Some(b64) = map.get("$bytes").and_then(Value::as_str)
                && map.len() == 1
            {
                return ArgVal::Defined(json!({ "$bytes": b64 }));
            }
            if let Some(code) = map.get("$reject").and_then(Value::as_str)
                && (map.len() == 1 || (map.len() == 2 && map.contains_key("as")))
            {
                let key = map.get("as").and_then(Value::as_str).map_or_else(
                    || format!("__reject_{}", refs.hook_specs.len()),
                    str::to_owned,
                );
                refs.hook_specs
                    .insert(key.clone(), HookSpec::Reject(code.to_owned()));
                return ArgVal::Defined(json!({ "$hookRef": key }));
            }
            if let Some(edit_obj) = map.get("$edit").and_then(Value::as_object)
                && (map.len() == 1 || (map.len() == 2 && map.contains_key("as")))
            {
                let p = edit_obj.get("path").and_then(Value::as_str).unwrap_or("");
                let t = edit_obj.get("text").and_then(Value::as_str).unwrap_or("");
                let placed_p = tree.map_or_else(|| p.to_owned(), |tr| tr.place_str(p));
                let placed_t = tree.map_or_else(|| t.to_owned(), |tr| tr.place_str(t));
                let key = map.get("as").and_then(Value::as_str).map_or_else(
                    || format!("__edit_{}", refs.hook_specs.len()),
                    str::to_owned,
                );
                refs.hook_specs.insert(
                    key.clone(),
                    HookSpec::Edit {
                        path: placed_p,
                        text: placed_t,
                    },
                );
                return ArgVal::Defined(json!({ "$hookRef": key }));
            }
            if let Some(entries) = map.get("$map").and_then(Value::as_array)
                && (map.len() == 1 || (map.len() == 2 && map.contains_key("as")))
            {
                if let Some(as_id) = map.get("as").and_then(Value::as_str) {
                    let mut initial = BTreeMap::new();
                    for pair in entries {
                        if let Some(arr) = pair.as_array()
                            && arr.len() == 2
                            && let (Some(k), Some(v)) = (arr[0].as_str(), arr[1].as_str())
                        {
                            initial.insert(
                                tree.map_or_else(|| k.to_owned(), |tr| tr.place_str(k)),
                                v.to_owned(),
                            );
                        }
                    }
                    refs.warned_maps
                        .insert(as_id.to_owned(), Arc::new(Mutex::new(initial)));
                    return ArgVal::Defined(json!({ "$sharedWarnedRef": as_id }));
                }
                let mut decoded_entries = Vec::new();
                for pair in entries {
                    if let Some(arr) = pair.as_array()
                        && arr.len() == 2
                    {
                        let k = match decode_special_value(&arr[0], refs, tree) {
                            ArgVal::Defined(v) => v,
                            ArgVal::Undefined => Value::Null,
                        };
                        let v = match decode_special_value(&arr[1], refs, tree) {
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
                let mapped_k = tree.map_or_else(|| k.clone(), |tr| tr.place_str(k));
                match decode_special_value(v, refs, tree) {
                    ArgVal::Undefined => {
                        out.insert(mapped_k, json!({ "$undefined": true }));
                    }
                    ArgVal::Defined(dv) => {
                        out.insert(mapped_k, dv);
                    }
                }
            }
            let built = Value::Object(out);
            if let Some(id) = anchor_id {
                refs.anchors.insert(id, built.clone());
            }
            ArgVal::Defined(built)
        }
        Value::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                match decode_special_value(item, refs, tree) {
                    ArgVal::Undefined => out.push(json!({ "$undefined": true })),
                    ArgVal::Defined(v) => out.push(v),
                }
            }
            ArgVal::Defined(Value::Array(out))
        }
        Value::String(s) => ArgVal::Defined(Value::String(
            tree.map_or_else(|| s.clone(), |tr| tr.place_str(s)),
        )),
        other => ArgVal::Defined(other.clone()),
    }
}

fn is_undef(v: &Value) -> bool {
    v.as_object()
        .is_some_and(|m| m.get("$undefined").and_then(Value::as_bool) == Some(true))
}

fn strip_undefined_markers(val: &Value) -> Value {
    match val {
        Value::Object(map) => {
            let mut out = Map::new();
            for (k, v) in map {
                if is_undef(v) {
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
        ctx.roles = Some(
            roles
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        );
    }
    if let Some(env_obj) = obj.get("env").and_then(Value::as_object) {
        let mut env_map = BTreeMap::new();
        for (k, v) in env_obj {
            if is_undef(v) || v.is_null() {
                env_map.insert(k.clone(), None);
            } else if let Some(s) = v.as_str() {
                env_map.insert(k.clone(), Some(s.to_owned()));
            }
        }
        ctx.env = Some(env_map);
    }
    Ok(ctx)
}

fn decode_permission_policy(raw_before_strip: &Value) -> Result<PermissionPolicy, String> {
    let mut refs = RunnerRefs::default();
    let decoded = match decode_special_value(raw_before_strip, &mut refs, None) {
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
        ApiError::Validation { message, errors } => json!({ "message": message, "errors": errors }),
        _ => json!({ "message": message }),
    };
    ThrownErr {
        name,
        message,
        payload,
    }
}

fn sync_err_to_thrown(err: SyncError) -> ThrownErr {
    match err {
        SyncError::Refused(r) => ThrownErr {
            name: r.name().to_owned(),
            message: r.to_string(),
            payload: serde_json::to_value(&r).unwrap_or(Value::Null),
        },
        SyncError::Write(w) => ThrownErr {
            name: w.name().to_owned(),
            message: w.to_string(),
            payload: serde_json::to_value(&w).unwrap_or(Value::Null),
        },
        SyncError::Other(msg) => ThrownErr {
            name: "Error".to_owned(),
            message: msg.clone(),
            payload: json!({ "message": msg }),
        },
    }
}

fn write_atomic_err_to_thrown(err: WriteAtomicError) -> ThrownErr {
    match err {
        WriteAtomicError::Refused(r) => ThrownErr {
            name: r.name().to_owned(),
            message: r.to_string(),
            payload: serde_json::to_value(&r).unwrap_or(Value::Null),
        },
        WriteAtomicError::Io(msg) => ThrownErr {
            name: "Error".to_owned(),
            message: msg.clone(),
            payload: json!({ "message": msg }),
        },
    }
}

fn posix_code_to_io_error(code: &str) -> std::io::Error {
    let raw = match code {
        "EPERM" => Some(1),
        "ENOENT" => Some(2),
        "EIO" => Some(5),
        "EACCES" => Some(13),
        "EBUSY" => Some(16),
        "EXDEV" => Some(18),
        "ENOTDIR" => Some(20),
        "EISDIR" => Some(21),
        "ENOSPC" => Some(28),
        "EROFS" => Some(30),
        _ => None,
    };
    let msg = format!("{code}: injected");
    if let Some(errno) = raw {
        // Carry both POSIX errno behavior and exact injected message text: check `io::Error`.
        let _ = errno;
    }
    std::io::Error::other(msg)
}

fn eval_function(
    module: &str,
    function: &str,
    raw_args: &[Value],
    raw_arg_slices: &[&str],
    tree: &TempTree,
    refs: &mut RunnerRefs,
    stderr_out: &mut String,
) -> Result<FnOutcome, ThrownErr> {
    let args: Vec<ArgVal> = raw_args
        .iter()
        .map(|a| decode_special_value(a, refs, Some(tree)))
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
            match split_shell_command(&opt_str_arg(0).unwrap_or_default()) {
                Some(parts) => Ok(FnOutcome::Defined(json!(parts))),
                None => Ok(FnOutcome::Undefined),
            }
        }
        ("remote", "normaliseRemote") => Ok(FnOutcome::Defined(Value::String(normalise_remote(
            &opt_str_arg(0).unwrap_or_default(),
        )))),
        ("profiles", "profileProblems") => {
            let profiles: Option<BTreeMap<String, ProfileTiers>> =
                args.first().and_then(ArgVal::opt_value).and_then(|v| {
                    (!v.is_null())
                        .then(|| serde_json::from_value(strip_undefined_markers(v)).ok())
                        .flatten()
                });
            Ok(FnOutcome::Defined(
                serde_json::to_value(profile_problems(profiles.as_ref())).unwrap_or(Value::Null),
            ))
        }
        ("profiles", "resolveProfiles") => {
            let profiles: Option<BTreeMap<String, ProfileTiers>> =
                args.first().and_then(ArgVal::opt_value).and_then(|v| {
                    (!v.is_null())
                        .then(|| serde_json::from_value(strip_undefined_markers(v)).ok())
                        .flatten()
                });
            resolve_profiles(profiles.as_ref())
                .map(|r| FnOutcome::Defined(serde_json::to_value(r).unwrap_or(Value::Null)))
                .map_err(|msg| ThrownErr {
                    name: "Error".to_owned(),
                    message: msg.clone(),
                    payload: json!({ "message": msg }),
                })
        }
        ("confine", "confine") => {
            let val = clean_arg(0);
            let roots = val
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
            confine(&ConfineOptions {
                roots,
                cwd,
                outside,
            })
            .map(|p| FnOutcome::Defined(serde_json::to_value(p).unwrap_or(Value::Null)))
            .map_err(|msg| ThrownErr {
                name: "Error".to_owned(),
                message: msg.clone(),
                payload: json!({ "message": msg }),
            })
        }
        ("schema", "AgentPermissionPolicy.safeParse") => Ok(FnOutcome::Defined(
            serde_json::to_value(safe_parse(&clean_arg(0))).unwrap_or(Value::Null),
        )),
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
            Ok(FnOutcome::Defined(Value::String(
                check_spawn(&policy, clean_arg(1).as_u64().unwrap_or(0))
                    .as_str()
                    .to_owned(),
            )))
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
            Ok(FnOutcome::Defined(
                serde_json::to_value(collect_rules(&policy)).unwrap_or(Value::Null),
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
            let tier: RuleTier = serde_json::from_value(clean_arg(1)).map_err(|e| ThrownErr {
                name: "Error".to_owned(),
                message: e.to_string(),
                payload: json!({ "message": e.to_string() }),
            })?;
            Ok(FnOutcome::Defined(
                serde_json::to_value(normalise_string_rule(
                    &opt_str_arg(0).unwrap_or_default(),
                    tier,
                ))
                .unwrap_or(Value::Null),
            ))
        }
        ("evaluate", "parseRulePattern") => Ok(FnOutcome::Defined(
            serde_json::to_value(parse_rule_pattern(&opt_str_arg(0).unwrap_or_default()))
                .unwrap_or(Value::Null),
        )),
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
            let refs_slice: Vec<Option<&Delegation>> = blocks.iter().map(Option::as_ref).collect();
            match delegation_limits(&refs_slice) {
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
            Ok(FnOutcome::Defined(permission_policy_to_value(
                &merge_layer_policies(&layers),
            )))
        }
        ("loader", "loadPolicy") => {
            let opts = clean_arg(0);
            let cwd = PathBuf::from(opts.get("cwd").and_then(Value::as_str).unwrap_or("."));
            match load_policy(&PolicyLoadOptions { cwd }) {
                Ok(policy) => Ok(FnOutcome::Defined(permission_policy_to_value(&policy))),
                Err(err) => Err(ThrownErr {
                    name: err.name().to_owned(),
                    message: err.to_string(),
                    payload: json!({ "failures": err.failures, "message": err.to_string() }),
                }),
            }
        }
        ("agent-files", "ok") => Ok(FnOutcome::Defined(
            json!({ "ok": true, "value": clean_arg(0) }),
        )),
        ("agent-files", "fail") => Ok(FnOutcome::Defined(
            json!({ "ok": false, "error": opt_str_arg(0).unwrap_or_default() }),
        )),
        ("agent-files", "defaultFileName") => {
            let spec = opt_str_arg(0).unwrap_or_default();
            let fmt = spec.parse::<Format>().map_err(|e| ThrownErr {
                name: "Error".to_owned(),
                message: e.clone(),
                payload: json!({ "message": e }),
            })?;
            Ok(FnOutcome::Defined(Value::String(
                default_file_name(fmt).to_owned(),
            )))
        }
        ("agent-files", "findDefaultFile") => {
            let spec = opt_str_arg(0).unwrap_or_default();
            let fmt = spec.parse::<Format>().map_err(|e| ThrownErr {
                name: "Error".to_owned(),
                message: e.clone(),
                payload: json!({ "message": e }),
            })?;
            let start = PathBuf::from(opt_str_arg(1).unwrap_or_else(|| ".".to_owned()));
            Ok(FnOutcome::Defined(Value::String(
                find_default_file(fmt, &start)
                    .to_string_lossy()
                    .into_owned(),
            )))
        }
        ("agent-files", "ompAgentDir") => {
            let env_obj = clean_arg(0);
            let mut env_map = BTreeMap::new();
            if let Some(m) = env_obj.as_object() {
                for (k, v) in m {
                    if let Some(s) = v.as_str() {
                        env_map.insert(k.clone(), s.to_owned());
                    }
                }
            }
            let home = PathBuf::from(opt_str_arg(1).unwrap_or_else(|| "/".to_owned()));
            Ok(FnOutcome::Defined(Value::String(
                omp_agent_dir(&env_map, &home)
                    .to_string_lossy()
                    .into_owned(),
            )))
        }
        ("agent-files", "ompGlobalConfigPath") => {
            let agent_dir = PathBuf::from(opt_str_arg(0).unwrap_or_default());
            Ok(FnOutcome::Defined(Value::String(
                omp_global_config_path(&agent_dir)
                    .to_string_lossy()
                    .into_owned(),
            )))
        }
        ("agent-files", "parseJson") => {
            let raw = opt_str_arg(0).unwrap_or_default();
            let source = opt_str_arg(1);
            Ok(FnOutcome::Defined(
                serde_json::to_value(parse_json(&raw, source.as_deref())).unwrap_or(Value::Null),
            ))
        }
        ("agent-files", "parseAgentFile") => {
            let fmt = opt_str_arg(0).and_then(|s| s.parse::<Format>().ok());
            let raw = opt_str_arg(1).unwrap_or_default();
            let source = opt_str_arg(2).unwrap_or_default();
            Ok(FnOutcome::Defined(
                serde_json::to_value(parse_agent_file(fmt, &raw, &source)).unwrap_or(Value::Null),
            ))
        }
        ("agent-files", "validatePolicy") => {
            let val = clean_arg(0);
            let out = match agent_perms_core::schema::validate_policy(&val) {
                agent_perms_core::schema::PolicyValidation::Ok(policy) => {
                    json!({ "ok": true, "value": policy })
                }
                agent_perms_core::schema::PolicyValidation::Err { error, errors } => {
                    json!({ "ok": false, "error": error, "errors": errors })
                }
            };
            Ok(FnOutcome::Defined(out))
        }
        ("agent-files", "decodeNative") => {
            let agent_str = opt_str_arg(0).unwrap_or_default();
            let agent = agent_str.parse::<AgentId>().map_err(|e| ThrownErr {
                name: "Error".to_owned(),
                message: e.clone(),
                payload: json!({ "message": e }),
            })?;
            let raw = clean_arg(1);
            Ok(FnOutcome::Defined(
                serde_json::to_value(decode_native(agent, &raw)).unwrap_or(Value::Null),
            ))
        }
        ("agent-files", "editOmpConfig") => {
            let current = match args.first().and_then(ArgVal::opt_value) {
                Some(Value::String(s)) => Some(s.clone()),
                _ => None,
            };
            let encoded = clean_arg(1);
            edit_omp_config(current.as_deref(), &encoded)
                .map(|s| FnOutcome::Defined(Value::String(s)))
                .map_err(|msg| ThrownErr {
                    name: "Error".to_owned(),
                    message: msg.clone(),
                    payload: json!({ "message": msg }),
                })
        }
        ("agent-files", "writeJsonFile") => {
            let path = PathBuf::from(opt_str_arg(0).unwrap_or_default());
            let content = opt_str_arg(1).unwrap_or_default();
            write_json_file(&path, &content)
                .map(|()| FnOutcome::Undefined)
                .map_err(|e| ThrownErr {
                    name: "Error".to_owned(),
                    message: e.to_string(),
                    payload: json!({ "message": e.to_string() }),
                })
        }
        ("agent-files", "writeFileAtomic") => {
            let path = PathBuf::from(opt_str_arg(0).unwrap_or_default());
            let content = opt_str_arg(1).unwrap_or_default();
            let expected_str_holder: Option<String> = match args.get(2).and_then(ArgVal::opt_value)
            {
                None => None,
                Some(v) if is_undef(v) => None,
                Some(Value::Null) => Some(String::new()),
                Some(Value::String(s)) => Some(s.clone()),
                _ => None,
            };
            let expected_param: Option<Option<&str>> = match args.get(2).and_then(ArgVal::opt_value)
            {
                None => None,
                Some(v) if is_undef(v) => None,
                Some(Value::Null) => Some(None),
                Some(Value::String(_)) => Some(expected_str_holder.as_deref()),
                _ => None,
            };

            let opt_val = clean_arg(3);
            let mode = opt_val
                .get("mode")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());
            let uid = opt_val
                .get("uid")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok());

            let rename_spec = opt_val
                .get("renameFile")
                .and_then(|v| v.get("$hookRef"))
                .and_then(Value::as_str)
                .and_then(|k| refs.hook_specs.get(k).cloned());
            let chown_spec = opt_val
                .get("chownFile")
                .and_then(|v| v.get("$hookRef"))
                .and_then(Value::as_str)
                .and_then(|k| refs.hook_specs.get(k).cloned());
            let after_spec = opt_val
                .get("afterTemporaryWritten")
                .and_then(|v| v.get("$hookRef"))
                .and_then(Value::as_str)
                .and_then(|k| refs.hook_specs.get(k).cloned());

            let mut rename_cb = |_from: &Path, _to: &Path| -> std::io::Result<()> {
                if let Some(HookSpec::Reject(ref code)) = rename_spec {
                    return Err(posix_code_to_io_error(code));
                }
                Ok(())
            };
            let mut chown_cb = |_p: &Path, _u: u32, _g: u32| -> std::io::Result<()> {
                if let Some(HookSpec::Reject(ref code)) = chown_spec {
                    return Err(posix_code_to_io_error(code));
                }
                Ok(())
            };
            let mut after_cb = || -> std::io::Result<()> {
                match after_spec {
                    Some(HookSpec::Reject(ref code)) => Err(posix_code_to_io_error(code)),
                    Some(HookSpec::Edit { ref path, ref text }) => fs::write(path, text),
                    None => Ok(()),
                }
            };

            let mut wopts = WriteFileOptions {
                mode,
                uid,
                rename_file: opt_val
                    .get("renameFile")
                    .is_some()
                    .then_some(&mut rename_cb),
                chown_file: opt_val.get("chownFile").is_some().then_some(&mut chown_cb),
                after_temporary_written: opt_val
                    .get("afterTemporaryWritten")
                    .is_some()
                    .then_some(&mut after_cb),
            };
            write_file_atomic(&path, &content, expected_param, &mut wopts)
                .map(|()| FnOutcome::Undefined)
                .map_err(write_atomic_err_to_thrown)
        }
        ("sync", "sync") => {
            let opt = clean_arg(0);
            let cwd = PathBuf::from(opt.get("cwd").and_then(Value::as_str).unwrap_or("."));
            let up = match opt.get("up") {
                None | Some(Value::Null) => None,
                Some(v) if v.get("$number").and_then(Value::as_str) == Some("Infinity") => None,
                Some(v) => v.as_u64().map(|n| usize::try_from(n).unwrap_or(usize::MAX)),
            };
            let parse_agents = |key: &str| -> Result<Vec<AgentId>, ThrownErr> {
                let mut out = Vec::new();
                if let Some(arr) = opt.get(key).and_then(Value::as_array) {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            let agent = s.parse::<AgentId>().map_err(|e| ThrownErr {
                                name: "Error".to_owned(),
                                message: e.clone(),
                                payload: json!({ "message": e }),
                            })?;
                            out.push(agent);
                        }
                    }
                }
                Ok(out)
            };
            let with = parse_agents("with")?;
            let without = parse_agents("without")?;
            let warned = opt
                .get("warned")
                .and_then(|v| v.get("$sharedWarnedRef"))
                .and_then(Value::as_str)
                .and_then(|id| refs.warned_maps.get(id).cloned());

            let sync_opts = SyncOptions {
                cwd,
                up,
                with,
                without,
                yes: opt.get("yes").and_then(Value::as_bool).unwrap_or(false),
                dry_run: opt.get("dryRun").and_then(Value::as_bool).unwrap_or(false),
                create: opt.get("create").and_then(Value::as_bool).unwrap_or(false),
                verbose: opt.get("verbose").and_then(Value::as_bool).unwrap_or(false),
                backup: opt.get("backup").and_then(Value::as_bool).unwrap_or(false),
                omp_agent_dir: PathBuf::from(
                    opt.get("ompAgentDir").and_then(Value::as_str).unwrap_or(""),
                ),
                omp_global: opt
                    .get("ompGlobal")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                warned,
            };
            let mut captured_stderr = Vec::new();
            let res =
                sync_with_io(&sync_opts, &mut captured_stderr, &mut String::new).map_err(|e| {
                    *stderr_out = String::from_utf8_lossy(&captured_stderr).into_owned();
                    sync_err_to_thrown(e)
                })?;
            *stderr_out = String::from_utf8_lossy(&captured_stderr).into_owned();
            Ok(FnOutcome::Defined(
                serde_json::to_value(res).unwrap_or(Value::Null),
            ))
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
            let res = match fn_name {
                "CODECS.claude-code.decode" | "claudeCodeCodec.decode" => {
                    claude_code_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                }
                "CODECS.claude-code.encode" | "claudeCodeCodec.encode" => {
                    claude_code_encode(&policy_parsed()?)
                }
                "CODECS.opencode.decode" | "opencodeCodec.decode" => {
                    opencode_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                }
                "CODECS.opencode.encode" | "opencodeCodec.encode" => {
                    opencode_encode(&policy_parsed()?)
                }
                "CODECS.crush.decode" | "crushCodec.decode" => {
                    crush_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                }
                "CODECS.crush.encode" | "crushCodec.encode" => crush_encode(&policy_parsed()?),
                "CODECS.kiro.decode" | "kiroCodec.decode" => {
                    kiro_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                }
                "CODECS.kiro.encode" | "kiroCodec.encode" => kiro_encode(&policy_parsed()?),
                "CODECS.codex.decode" | "codexCodec.decode" => {
                    codex_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                }
                "CODECS.codex.encode" | "codexCodec.encode" => codex_encode(&policy_parsed()?),
                "encodeCodex" => encode_codex(&policy_parsed()?)
                    .map(|c| serde_json::to_value(c).unwrap_or(Value::Null)),
                "CODECS.omp.parse" | "ompCodec.parse" => omp_parse(&val),
                "CODECS.omp.decode" | "ompCodec.decode" => {
                    omp_decode(&val).map(|p| serde_json::to_value(p).unwrap_or(Value::Null))
                }
                "CODECS.omp.encode" | "ompCodec.encode" => omp_encode(&policy_parsed()?),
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
                "CODECS" => Ok(json!({
                    "claude-code": {},
                    "opencode": {},
                    "crush": {},
                    "kiro": {},
                    "codex": {},
                    "omp": {}
                })),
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
            match detect_format_from_path(&opt_str_arg(0).unwrap_or_default()) {
                Some(f) => Ok(FnOutcome::Defined(Value::String(f.as_str().to_owned()))),
                None => Ok(FnOutcome::Undefined),
            }
        }
        ("api", "resolveFormat") => match resolve_format(&opt_str_arg(0).unwrap_or_default()) {
            Some(f) => Ok(FnOutcome::Defined(Value::String(f.as_str().to_owned()))),
            None => Ok(FnOutcome::Undefined),
        },
        ("api", "detectFormat") => match detect_format(&clean_arg(0)) {
            Some(f) => Ok(FnOutcome::Defined(Value::String(f.as_str().to_owned()))),
            None => Ok(FnOutcome::Undefined),
        },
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
            convert(from, to, &clean_arg(2))
                .map(|r| FnOutcome::Defined(serde_json::to_value(r).unwrap_or(Value::Null)))
                .map_err(api_err_to_thrown)
        }
        ("api", "validate") => Ok(FnOutcome::Defined(
            serde_json::to_value(validate(&clean_arg(0))).unwrap_or(Value::Null),
        )),
        ("api", "check") => {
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
            api_check(
                &opt_str_arg(0).unwrap_or_default(),
                &opt_str_arg(1).unwrap_or_default(),
                &clean_arg(2),
                ctx.as_ref(),
            )
            .map(|r| FnOutcome::Defined(serde_json::to_value(r).unwrap_or(Value::Null)))
            .map_err(api_err_to_thrown)
        }
        ("api", "replay") => replay(&clean_arg(0), &opt_str_arg(1).unwrap_or_default())
            .map(|r| FnOutcome::Defined(serde_json::to_value(r).unwrap_or(Value::Null)))
            .map_err(api_err_to_thrown),
        ("api", "suggest") => {
            let opts: SuggestOptions = serde_json::from_value(clean_arg(1)).unwrap_or_default();
            suggest(&opt_str_arg(0).unwrap_or_default(), &opts)
                .map(|r| FnOutcome::Defined(serde_json::to_value(r).unwrap_or(Value::Null)))
                .map_err(api_err_to_thrown)
        }
        ("replay", "parseTranscript") => parse_transcript(&opt_str_arg(0).unwrap_or_default())
            .map(|c| FnOutcome::Defined(serde_json::to_value(c).unwrap_or(Value::Null)))
            .map_err(|msg| ThrownErr {
                name: "SyntaxError".to_owned(),
                message: msg.clone(),
                payload: json!({ "message": msg }),
            }),
        ("replay", "replayCalls") => {
            let policy = decode_permission_policy(raw_args.first().unwrap_or(&Value::Null))
                .map_err(|m| ThrownErr {
                    name: "Error".to_owned(),
                    message: m.clone(),
                    payload: json!({ "message": m }),
                })?;
            let calls: Vec<ToolCall> = serde_json::from_value(clean_arg(1)).unwrap_or_default();
            Ok(FnOutcome::Defined(
                serde_json::to_value(replay_calls(&policy, &calls)).unwrap_or(Value::Null),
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
            Ok(FnOutcome::Defined(
                serde_json::to_value(suggest_rules(&calls, &policy, min_count))
                    .unwrap_or(Value::Null),
            ))
        }
        ("prompt-tool", "toolSubjects") => {
            let input_map = clean_arg(1).as_object().cloned().unwrap_or_default();
            match tool_subjects(
                &opt_str_arg(0).unwrap_or_default(),
                &input_map,
                &opt_str_arg(2).unwrap_or_else(|| "/".to_owned()),
            ) {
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
    let mut cur = root.clone();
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
        (Value::Array(a_arr), Value::Array(e_arr)) => {
            a_arr.len() == e_arr.len()
                && e_arr
                    .iter()
                    .enumerate()
                    .all(|(i, ev)| a_arr.get(i).is_some_and(|av| matches_subset(av, ev)))
                || e_arr
                    .iter()
                    .all(|ev| a_arr.iter().any(|av| matches_subset(av, ev)))
        }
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

fn in_order(text: &str, fragments: &[String]) -> Result<(), String> {
    let mut from = 0usize;
    for frag in fragments {
        let Some(pos) = text[from..].find(frag) else {
            return Err(format!("{text:?} lacks {frag:?} after offset {from}"));
        };
        from += pos + frag.len();
    }
    Ok(())
}

fn matches_pattern(actual: &Value, expected: &Value) -> bool {
    if expected.as_str() == Some("$any") {
        return true;
    }
    if let Some(obj) = expected.as_object() {
        if let Some(subs) = obj.get("$contains").and_then(Value::as_array) {
            let frags: Vec<String> = subs
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            return actual.as_str().is_some_and(|s| in_order(s, &frags).is_ok());
        }
        if let Some(sub) = obj.get("$subset").and_then(Value::as_object) {
            return actual.as_object().is_some_and(|am| {
                sub.iter()
                    .all(|(k, ev)| matches_pattern(am.get(k).unwrap_or(&Value::Null), ev))
            });
        }
        let Some(am) = actual.as_object() else {
            return false;
        };
        return am.len() == obj.len()
            && obj
                .iter()
                .all(|(k, ev)| am.get(k).is_some_and(|av| matches_pattern(av, ev)));
    }
    if let (Some(aa), Some(ea)) = (actual.as_array(), expected.as_array()) {
        return aa.len() == ea.len()
            && aa.iter().zip(ea.iter()).all(|(a, e)| matches_pattern(a, e));
    }
    actual == expected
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

        if chk_obj.get("present").and_then(Value::as_bool) == Some(true)
            && target.as_ref().is_none_or(Value::is_null)
        {
            return Err(format!("{case_id} check[{idx}]: expected {path:?} present"));
        }
        if chk_obj.get("absent").and_then(Value::as_bool) == Some(true) && target.is_some() {
            return Err(format!(
                "{case_id} check[{idx}]: expected {path:?} absent, got {target:?}"
            ));
        }
        if let Some(eq) = chk_obj.get("equals") {
            let unordered = chk_obj.get("unordered").and_then(Value::as_bool) == Some(true);
            let actual = target.as_ref().unwrap_or(&Value::Null);
            if !values_equal(actual, eq, unordered) {
                return Err(format!(
                    "{case_id} check[{idx}]: at {path:?}\n  want: {eq}\n  got:  {actual}"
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
            match (actual, cont) {
                (Value::String(s), Value::Array(arr)) => {
                    let frags: Vec<String> = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect();
                    in_order(s, &frags).map_err(|e| format!("{case_id} check[{idx}]: {e}"))?;
                }
                (Value::String(s), Value::String(needle)) => {
                    if !s.contains(needle) {
                        return Err(format!("{case_id} check[{idx}]: {s:?} missing {needle:?}"));
                    }
                }
                (Value::Array(arr), item) => {
                    if !arr.contains(item) {
                        return Err(format!("{case_id} check[{idx}]: array missing {item}"));
                    }
                }
                _ => {
                    return Err(format!(
                        "{case_id} check[{idx}]: incompatible contains target {actual}"
                    ));
                }
            }
        }
        if let Some(excl) = chk_obj.get("excludes") {
            let actual = target.as_ref().unwrap_or(&Value::Null);
            let bad = match (actual, excl) {
                (Value::String(s), Value::Array(arr)) => arr
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|needle| s.contains(needle)),
                (Value::String(s), Value::String(needle)) => s.contains(needle),
                (Value::Array(arr), item) => arr.contains(item),
                _ => false,
            };
            if bad {
                return Err(format!(
                    "{case_id} check[{idx}]: expected {actual} to exclude {excl}"
                ));
            }
        }
    }
    Ok(())
}

fn cli_binary() -> Result<PathBuf, String> {
    if let Some(p) = CLI_BIN.get() {
        return Ok(p.clone());
    }
    let cur = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let bin = cur
        .parent()
        .and_then(|p| p.parent())
        .map(|p| p.join("agent-perms"))
        .ok_or_else(|| "cannot resolve target dir from current_exe".to_owned())?;
    if !bin.exists() {
        let ws_manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
        let status = Command::new("cargo")
            .args([
                "build",
                "--manifest-path",
                &ws_manifest.to_string_lossy(),
                "--bin",
                "agent-perms",
            ])
            .status()
            .map_err(|e| format!("failed spawning cargo build --bin agent-perms: {e}"))?;
        if !status.success() {
            return Err("cargo build --bin agent-perms failed".to_owned());
        }
    }
    let _ = CLI_BIN.set(bin.clone());
    Ok(bin)
}

fn run_decide_assertions(
    id: &str,
    policy: &PermissionPolicy,
    call: &Value,
    tree: &TempTree,
) -> Result<(), String> {
    let tool = call.get("tool").and_then(Value::as_str).unwrap_or("");
    let input = call.get("input").and_then(Value::as_str).unwrap_or("");
    let ctx = call
        .get("context")
        .map(decode_eval_context)
        .transpose()?
        .unwrap_or_default();
    let expected_str = call.get("expect").and_then(Value::as_str).unwrap_or("");
    let expected: PermissionDecision =
        serde_json::from_value(Value::String(expected_str.to_owned()))
            .map_err(|e| format!("{id}: invalid expected decision: {e}"))?;

    let got = try_evaluate(policy, tool, input, &ctx)
        .map_err(|e| format!("{id}: evaluate failed: {e}"))?;
    if got != expected {
        return Err(format!(
            "{id}: evaluate({tool:?}, {input:?}) = {got:?}, expected {expected:?}"
        ));
    }
    if compile(policy)
        .try_evaluate(tool, input, &ctx)
        .map_err(|e| format!("{id}: compile eval: {e}"))?
        != expected
    {
        return Err(format!("{id}: compiled evaluate mismatch"));
    }
    if try_compile(policy)
        .and_then(|c| c.try_evaluate(tool, input, &ctx))
        .map_err(|e| format!("{id}: try_compile eval: {e}"))?
        != expected
    {
        return Err(format!("{id}: try_compile evaluate mismatch"));
    }

    if let Some(want_layer) = call.get("layer").and_then(Value::as_str) {
        let exp = explain(policy, tool, input, &ctx);
        let first_layer = exp
            .steps
            .first()
            .and_then(|s| s.layer.as_deref())
            .map(|s| tree.back_str(s));
        if first_layer.as_deref() != Some(want_layer) {
            return Err(format!("{id}: layer {first_layer:?} != {want_layer:?}"));
        }
    }

    if let Some(exp_steps) = call.get("steps").and_then(Value::as_array) {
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
        for exp in [
            try_explain(policy, tool, input, &ctx)?,
            compile(policy).try_explain(tool, input, &ctx)?,
        ] {
            let got_pairs: Vec<(String, String)> = exp
                .steps
                .iter()
                .map(|s| (s.command.clone(), s.decision.as_str().to_owned()))
                .collect();
            if got_pairs != want_pairs {
                return Err(format!(
                    "{id}: steps mismatch\n  want: {want_pairs:?}\n  got:  {got_pairs:?}"
                ));
            }
        }
    }
    Ok(())
}

fn run_mcp_case(id: &str, case: &Value, tree: &TempTree) -> Result<(), String> {
    let bin = cli_binary()?;
    let args: Vec<String> = case
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| tree.place_str(s))
                .collect()
        })
        .unwrap_or_default();

    let mut cmd = Command::new(&bin);
    cmd.arg("mcp")
        .args(&args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = tree.dirs.first() {
        cmd.current_dir(dir);
    }
    if let Some(env_obj) = case.get("env").and_then(Value::as_object) {
        for (k, v) in env_obj {
            if v.is_null() || is_undef(v) {
                cmd.env_remove(k);
            } else if let Some(s) = v.as_str() {
                cmd.env(k, tree.place_str(s));
            }
        }
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("{id}: spawn mcp failed: {e}"))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| format!("{id}: missing child stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| format!("{id}: missing child stdout"))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| format!("{id}: missing child stderr"))?;

    #[derive(Default)]
    struct PipeState {
        stdout_lines: Vec<String>,
        stderr_text: String,
        stdout_eof: bool,
        stderr_eof: bool,
    }
    let state = Arc::new((Mutex::new(PipeState::default()), Condvar::new()));

    let st_out = Arc::clone(&state);
    let out_thread = std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf = String::new();
        loop {
            buf.clear();
            match reader.read_line(&mut buf) {
                Ok(0) | Err(_) => {
                    if let Ok(mut g) = st_out.0.lock() {
                        g.stdout_eof = true;
                        st_out.1.notify_all();
                    }
                    break;
                }
                Ok(_) => {
                    let line = buf.trim_end_matches(&['\r', '\n'][..]).to_owned();
                    if let Ok(mut g) = st_out.0.lock() {
                        g.stdout_lines.push(line);
                        st_out.1.notify_all();
                    }
                }
            }
        }
    });

    let st_err = Arc::clone(&state);
    let err_thread = std::thread::spawn(move || {
        let mut reader = stderr;
        let mut chunk = [0u8; 4096];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) | Err(_) => {
                    if let Ok(mut g) = st_err.0.lock() {
                        g.stderr_eof = true;
                        st_err.1.notify_all();
                    }
                    break;
                }
                Ok(n) => {
                    let s = String::from_utf8_lossy(&chunk[..n]);
                    if let Ok(mut g) = st_err.0.lock() {
                        g.stderr_text.push_str(&s);
                        st_err.1.notify_all();
                    }
                }
            }
        }
    });

    let mut seen_lines = 0usize;
    let exchange_res: Result<(), String> = (|| {
        let steps = case
            .get("exchange")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{id}: missing exchange[]"))?;

        for step in steps {
            if let Some(msg) = step.get("send") {
                let line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
                writeln!(stdin, "{line}").map_err(|e| format!("{id}: write stdin: {e}"))?;
                stdin
                    .flush()
                    .map_err(|e| format!("{id}: flush stdin: {e}"))?;
            } else if let Some(exp) = step.get("expect") {
                let deadline = Instant::now() + MCP_WAIT_TIMEOUT;
                let mut guard = state
                    .0
                    .lock()
                    .map_err(|_| "poisoned pipe mutex".to_owned())?;
                while guard.stdout_lines.len() <= seen_lines && !guard.stdout_eof {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        return Err(format!(
                            "{id}: timed out waiting for stdout line {seen_lines} (stderr={:?})",
                            guard.stderr_text
                        ));
                    }
                    let (ng, _) = state
                        .1
                        .wait_timeout(guard, rem)
                        .map_err(|_| "wait err".to_owned())?;
                    guard = ng;
                }
                if guard.stdout_lines.len() <= seen_lines {
                    return Err(format!(
                        "{id}: ended before stdout line {seen_lines} (stderr={:?})",
                        guard.stderr_text
                    ));
                }
                let actual_str = guard.stdout_lines[seen_lines].clone();
                seen_lines += 1;
                drop(guard);

                let actual_json: Value = serde_json::from_str(&actual_str).map_err(|e| {
                    format!("{id}: invalid JSON on mcp stdout ({actual_str:?}): {e}")
                })?;
                let actual_back = tree.back_value(&actual_json);
                if !matches_pattern(&actual_back, exp) {
                    return Err(format!(
                        "{id}: mcp line {} mismatch\n  want: {exp}\n  got:  {actual_back}",
                        seen_lines - 1
                    ));
                }
            } else if let Some(wait_sub) = step.get("waitStderr").and_then(Value::as_str) {
                let placed_sub = tree.place_str(wait_sub);
                let deadline = Instant::now() + MCP_WAIT_TIMEOUT;
                let mut guard = state.0.lock().map_err(|_| "poisoned".to_owned())?;
                while !guard.stderr_text.contains(&placed_sub) && !guard.stderr_eof {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        return Err(format!(
                            "{id}: timed out waiting for stderr {placed_sub:?}; got {:?}",
                            guard.stderr_text
                        ));
                    }
                    let (ng, _) = state
                        .1
                        .wait_timeout(guard, rem)
                        .map_err(|_| "wait err".to_owned())?;
                    guard = ng;
                }
                if !guard.stderr_text.contains(&placed_sub) {
                    return Err(format!(
                        "{id}: ended before stderr {placed_sub:?}; got {:?}",
                        guard.stderr_text
                    ));
                }
            } else if let Some(wf) = step.get("writeFile").and_then(Value::as_object) {
                let p = wf.get("path").and_then(Value::as_str).unwrap_or("");
                let t = wf.get("text").unwrap_or(&Value::Null);
                tree.put(p, t)?;
            }
        }
        Ok(())
    })();

    drop(stdin);
    let _ = child.kill();
    let _ = child.wait();
    let _ = out_thread.join();
    let _ = err_thread.join();

    exchange_res?;

    if let Some(subs) = case.get("stderrIncludes").and_then(Value::as_array) {
        let guard = state.0.lock().map_err(|_| "poisoned".to_owned())?;
        let back_err = tree.back_str(&guard.stderr_text);
        let frags: Vec<String> = subs
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        in_order(&back_err, &frags).map_err(|e| format!("{id} stderrIncludes: {e}"))?;
    }
    Ok(())
}

fn run_watch_case(id: &str, case: &Value, tree: &TempTree) -> Result<(), String> {
    #[derive(Clone)]
    enum Report {
        Policy(PermissionPolicy),
        Error(String),
    }

    let reports: Arc<Mutex<Vec<Report>>> = Arc::new(Mutex::new(Vec::new()));
    let rep_c = Arc::clone(&reports);
    let rep_e = Arc::clone(&reports);
    let cwd_raw = case.get("cwd").and_then(Value::as_str).unwrap_or(".");
    let watcher = watch_policy(
        &PolicyLoadOptions {
            cwd: PathBuf::from(tree.place_str(cwd_raw)),
        },
        move |pol| {
            if let Ok(mut g) = rep_c.lock() {
                g.push(Report::Policy(pol));
            }
        },
        move |err| {
            if let Ok(mut g) = rep_e.lock() {
                g.push(Report::Error(err.to_string()));
            }
        },
    );

    let mut closed = false;
    let res: Result<(), String> = (|| {
        let steps = case
            .get("steps")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{id}: missing watch steps"))?;

        for (step_idx, step) in steps.iter().enumerate() {
            if let Ok(mut g) = reports.lock() {
                g.clear();
            }
            if step.get("close").and_then(Value::as_bool) == Some(true) {
                watcher.close();
                closed = true;
            }
            if let Some(files) = step.get("files").and_then(Value::as_object) {
                for (name, val) in files {
                    tree.put(name, val)?;
                }
            }
            let want = step
                .get("reports")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();

            if want.is_empty() {
                std::thread::sleep(WATCH_QUIET_DURATION);
            } else {
                for _ in 0..WATCH_WAIT_ITERATIONS {
                    let count = reports.lock().map_or(0, |g| g.len());
                    if count >= want.len() || closed {
                        break;
                    }
                    std::thread::sleep(WATCH_STEP_SLEEP);
                }
            }

            let got_reports = reports.lock().map_err(|_| "poisoned".to_owned())?.clone();
            if got_reports.len() != want.len() {
                return Err(format!(
                    "{id} step[{step_idx}]: got {} report(s), expected {}",
                    got_reports.len(),
                    want.len()
                ));
            }

            for (ri, w) in want.iter().enumerate() {
                if let Some(err_obj) = w.get("error").and_then(Value::as_object) {
                    let Report::Error(ref msg) = got_reports[ri] else {
                        return Err(format!(
                            "{id} step[{step_idx}][{ri}]: expected error report"
                        ));
                    };
                    if let Some(subs) = err_obj.get("message").and_then(Value::as_array) {
                        let frags: Vec<String> = subs
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        in_order(msg, &frags)
                            .map_err(|e| format!("{id} step[{step_idx}][{ri}]: {e}"))?;
                    }
                } else {
                    let Report::Policy(ref pol) = got_reports[ri] else {
                        return Err(format!(
                            "{id} step[{step_idx}][{ri}]: expected policy report, got error"
                        ));
                    };
                    if let Some(decs) = w.get("decisions").and_then(Value::as_array) {
                        for d in decs {
                            let Some(row) = d.as_array() else { continue };
                            let tool = row.first().and_then(Value::as_str).unwrap_or("");
                            let input = row.get(1).and_then(Value::as_str).unwrap_or("");
                            let exp_dec = row.get(2).and_then(Value::as_str).unwrap_or("");
                            let got_dec = agent_perms_core::evaluate::evaluate(
                                pol,
                                tool,
                                input,
                                &EvaluationContext::default(),
                            )
                            .as_str();
                            if got_dec != exp_dec {
                                return Err(format!(
                                    "{id} step[{step_idx}]: {tool} {input} -> {got_dec} != {exp_dec}"
                                ));
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    })();

    watcher.close();
    res
}

fn verify_case(case: &Value, raw_case: &str) -> Result<(), String> {
    let id = case
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("<unknown>");
    let tree = TempTree::new(case)?;
    let before_snap = if case.get("expectNothingWritten").and_then(Value::as_bool) == Some(true) {
        Some(tree.snapshot()?)
    } else {
        None
    };

    let mut refs = RunnerRefs::default();
    let kind = case.get("kind").and_then(Value::as_str).unwrap_or("");
    match kind {
        "evaluate" => {
            let policy = decode_permission_policy(case.get("policy").unwrap_or(&Value::Null))?;
            run_decide_assertions(id, &policy, case, &tree)?;
        }
        "layered" => {
            let policy = if let Some(load) = case.get("load") {
                let cwd = load
                    .get("cwd")
                    .and_then(Value::as_str)
                    .map(|c| tree.place_str(c))
                    .unwrap_or_else(|| ".".to_owned());
                load_policy(&PolicyLoadOptions {
                    cwd: PathBuf::from(cwd),
                })
                .map_err(|e| format!("{id}: loadPolicy failed: {e}"))?
            } else {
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
                    let pol: AgentPermissionPolicy =
                        serde_json::from_value(strip_undefined_markers(&pol_raw))
                            .map_err(|e| format!("{id}: layer policy: {e}"))?;
                    layer_inputs.push(PolicyLayerInput {
                        source: src,
                        policy: pol,
                        ceiling,
                    });
                }
                merge_layer_policies(&layer_inputs)
            };

            if let Some(exp_policy) = case.get("expectPolicy") {
                let pol_val = tree.back_value(&permission_policy_to_value(&policy));
                if !matches_subset(&pol_val, exp_policy) {
                    return Err(format!(
                        "{id}: expectPolicy mismatch\n  want subset: {exp_policy}\n  actual:      {pol_val}"
                    ));
                }
            }
            if let Some(calls) = case.get("calls").and_then(Value::as_array) {
                for (ci, call) in calls.iter().enumerate() {
                    run_decide_assertions(&format!("{id} call[{ci}]"), &policy, call, &tree)?;
                }
            }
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

            let res_val =
                serde_json::to_value(&result).map_err(|e| format!("{id}: prompt ser: {e}"))?;
            let exp_obj = case
                .get("expect")
                .and_then(Value::as_object)
                .ok_or_else(|| format!("{id}: prompt expect not object"))?;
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
                        "{id}: prompt allow mismatch\n  want: {rest_val}\n  got:  {res_val}"
                    ));
                }
            } else if !matches_subset(&res_val, &rest_val) {
                return Err(format!(
                    "{id}: prompt subset mismatch\n  want: {rest_val}\n  got:  {res_val}"
                ));
            }
            if let Some(subs) = exp_obj.get("messageIncludes").and_then(Value::as_array) {
                let msg = res_val.get("message").and_then(Value::as_str).unwrap_or("");
                let frags: Vec<String> = subs
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                in_order(msg, &frags).map_err(|e| format!("{id} messageIncludes: {e}"))?;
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
                return Err(format!("{id}: asked {asked:?} != {want_asked:?}"));
            }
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
                let mut words = BTreeSet::new();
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
                            return Err(format!("{id}: line {line:?} missing {m:?} in {words:?}"));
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
                return Err(format!("{id}: share {share} < {min_share}"));
            }
        }
        "cli" => {
            let bin = cli_binary()?;
            let mut cmd = Command::new(&bin);
            let args: Vec<String> = case
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(|s| tree.place_str(s))
                        .collect()
                })
                .unwrap_or_default();
            cmd.args(&args)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            if let Some(cwd_raw) = case.get("cwd").and_then(Value::as_str) {
                cmd.current_dir(tree.place_str(cwd_raw));
            }
            if let Some(env_obj) = case.get("env").and_then(Value::as_object) {
                for (k, v) in env_obj {
                    if v.is_null() || is_undef(v) {
                        cmd.env_remove(k);
                    } else if let Some(s) = v.as_str() {
                        cmd.env(k, tree.place_str(s));
                    }
                }
            }
            let mut child = cmd.spawn().map_err(|e| format!("{id}: spawn cli: {e}"))?;
            if let Some(mut child_stdin) = child.stdin.take()
                && let Some(input_str) = case.get("stdin").and_then(Value::as_str)
            {
                let _ = child_stdin.write_all(tree.place_str(input_str).as_bytes());
            }
            let out = child
                .wait_with_output()
                .map_err(|e| format!("{id}: wait cli: {e}"))?;
            let status_code = out.status.code().unwrap_or(-1);
            let stdout_str = tree.back_str(&String::from_utf8_lossy(&out.stdout));
            let stderr_str = tree.back_str(&String::from_utf8_lossy(&out.stderr));

            let exp = case
                .get("expect")
                .and_then(Value::as_object)
                .ok_or_else(|| format!("{id}: cli missing expect"))?;
            let want_exit = exp.get("exit").and_then(Value::as_i64).unwrap_or(0);
            if i64::from(status_code) != want_exit {
                return Err(format!(
                    "{id}: cli exit {status_code} != {want_exit}\n  stderr: {stderr_str}\n  stdout: {stdout_str}"
                ));
            }
            if let Some(want_stdout) = exp.get("stdout").and_then(Value::as_str)
                && stdout_str != want_stdout
            {
                return Err(format!(
                    "{id}: cli stdout mismatch\n  want: {want_stdout:?}\n  got:  {stdout_str:?}"
                ));
            }
            if let Some(want_json) = exp.get("stdoutJson") {
                let got_json: Value = serde_json::from_str(&stdout_str)
                    .map_err(|e| format!("{id}: cli stdout not JSON ({stdout_str:?}): {e}"))?;
                if &got_json != want_json {
                    return Err(format!(
                        "{id}: cli stdoutJson mismatch\n  want: {want_json}\n  got:  {got_json}"
                    ));
                }
            }
            if let Some(subs) = exp.get("stderrIncludes").and_then(Value::as_array) {
                let frags: Vec<String> = subs
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                in_order(&stderr_str, &frags).map_err(|e| format!("{id} stderrIncludes: {e}"))?;
            }
            if let Some(excls) = exp.get("stderrExcludes").and_then(Value::as_array) {
                for excl in excls.iter().filter_map(Value::as_str) {
                    if stderr_str.contains(excl) {
                        return Err(format!(
                            "{id}: cli stderr unexpectedly contained {excl:?} in {stderr_str:?}"
                        ));
                    }
                }
            }
        }
        "mcp" => run_mcp_case(id, case, &tree)?,
        "watch" => run_watch_case(id, case, &tree)?,
        "function" | "steps" => {
            let steps_opt = case.get("steps").and_then(Value::as_array);
            let has_steps_array = steps_opt.is_some();
            let steps: Vec<&Value> = steps_opt
                .map(|arr| arr.iter().collect())
                .unwrap_or_else(|| vec![case]);

            for (step_idx, s) in steps.into_iter().enumerate() {
                if s.get("files").is_some() && step_idx > 0 {
                    // Only apply per-step `files` on subsequent steps (top-level already applied).
                    if let Some(files) = s.get("files").and_then(Value::as_object) {
                        for (name, val) in files {
                            tree.put(name, val)?;
                        }
                    }
                } else if has_steps_array
                    && let Some(files) = s.get("files").and_then(Value::as_object)
                {
                    for (name, val) in files {
                        tree.put(name, val)?;
                    }
                }

                let module = s.get("module").and_then(Value::as_str).unwrap_or("");
                let function = s.get("function").and_then(Value::as_str).unwrap_or("");
                let raw_args = s
                    .get("args")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                let raw_arg_slices =
                    extract_step_raw_args(Some(raw_case), step_idx, has_steps_array);

                let mut captured_stderr = String::new();
                let outcome = eval_function(
                    module,
                    function,
                    &raw_args,
                    &raw_arg_slices,
                    &tree,
                    &mut refs,
                    &mut captured_stderr,
                );
                let back_stderr = tree.back_str(&captured_stderr);

                match outcome {
                    Err(thrown) => {
                        let Some(throws) = s.get("throws").and_then(Value::as_object) else {
                            return Err(format!(
                                "{id} step[{step_idx}]: unexpected throw ({}: {})",
                                thrown.name, thrown.message
                            ));
                        };
                        if let Some(want_name) = throws.get("name").and_then(Value::as_str)
                            && thrown.name != want_name
                        {
                            return Err(format!(
                                "{id} step[{step_idx}]: error name '{}' != '{want_name}'",
                                thrown.name
                            ));
                        }
                        let back_msg = tree.back_str(&thrown.message);
                        if let Some(subs) = throws.get("message").and_then(Value::as_array) {
                            let frags: Vec<String> = subs
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect();
                            in_order(&back_msg, &frags)
                                .map_err(|e| format!("{id} step[{step_idx}] throw msg: {e}"))?;
                        }
                        if let Some(checks) = throws.get("checks").and_then(Value::as_array) {
                            let back_payload = tree.back_value(&thrown.payload);
                            run_checks(&back_payload, checks, id)?;
                        }
                    }
                    Ok(val_out) => {
                        if s.get("throws").is_some() {
                            return Err(format!(
                                "{id} step[{step_idx}]: expected throw, got success: {val_out:?}"
                            ));
                        }
                        if s.get("expectUndefined").and_then(Value::as_bool) == Some(true) {
                            if let FnOutcome::Defined(v) = val_out {
                                return Err(format!("{id}: expected undefined, got {v}"));
                            }
                        } else if let Some(exp) = s.get("expect") {
                            if is_undef(exp) {
                                if let FnOutcome::Defined(v) = val_out {
                                    return Err(format!("{id}: expected undefined, got {v}"));
                                }
                            } else {
                                let unordered =
                                    s.get("unordered").and_then(Value::as_bool) == Some(true);
                                let mut dec_refs = refs.clone();
                                let decoded_exp =
                                    match decode_special_value(exp, &mut dec_refs, None) {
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
                                let back_got = tree.back_value(got_val);
                                if !values_equal(&back_got, &decoded_exp, unordered) {
                                    return Err(format!(
                                        "{id}: mismatch\n  want: {decoded_exp}\n  got:  {back_got}"
                                    ));
                                }
                            }
                        }
                        if let Some(checks) = s.get("checks").and_then(Value::as_array) {
                            let got_val = match val_out {
                                FnOutcome::Defined(ref v) => tree.back_value(v),
                                FnOutcome::Undefined => Value::Null,
                            };
                            run_checks(&got_val, checks, id)?;
                        }
                    }
                }

                if let Some(stderr_obj) = s.get("stderr").and_then(Value::as_object) {
                    if let Some(subs) = stderr_obj.get("includes").and_then(Value::as_array) {
                        let frags: Vec<String> = subs
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_owned)
                            .collect();
                        in_order(&back_stderr, &frags)
                            .map_err(|e| format!("{id} step[{step_idx}] stderr.includes: {e}"))?;
                    }
                    if let Some(abs) = stderr_obj.get("absent").and_then(Value::as_array) {
                        for needle in abs.iter().filter_map(Value::as_str) {
                            if back_stderr.contains(needle) {
                                return Err(format!(
                                    "{id} step[{step_idx}] stderr.absent contained {needle:?} in {back_stderr:?}"
                                ));
                            }
                        }
                    }
                }
                if has_steps_array
                    && let Some(exp_files) = s.get("expectFiles").and_then(Value::as_object)
                {
                    let actual_files = tree.read_expected_files(exp_files)?;
                    let want_files = Value::Object(exp_files.clone());
                    if actual_files != want_files {
                        return Err(format!(
                            "{id} step[{step_idx}] expectFiles mismatch\n  want: {want_files}\n  got:  {actual_files}"
                        ));
                    }
                }
            }
        }
        other => return Err(format!("{id}: unsupported kind {other:?}")),
    }

    if let Some(exp_files) = case.get("expectFiles").and_then(Value::as_object) {
        let actual_files = tree.read_expected_files(exp_files)?;
        let want_files = Value::Object(exp_files.clone());
        if actual_files != want_files {
            return Err(format!(
                "{id}: expectFiles mismatch\n  want: {want_files}\n  got:  {actual_files}"
            ));
        }
    }
    if let Some(before) = before_snap {
        let after = tree.snapshot()?;
        if after != before {
            return Err(format!(
                "{id}: expectNothingWritten violated\n  before: {before:?}\n  after:  {after:?}"
            ));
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

pub(crate) struct RunStats {
    pub executed: usize,
    pub skipped: usize,
    pub failures: Vec<String>,
}

pub(crate) fn run_all_cases(root: &Path, file_names: &[String]) -> RunStats {
    let mut executed = 0usize;
    let mut skipped = 0usize;
    let mut failures = Vec::new();

    for name in file_names {
        let file_path = root.join(name);
        let text = match fs::read_to_string(&file_path) {
            Ok(t) => t,
            Err(e) => {
                failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        let doc: Value = match serde_json::from_str(&text) {
            Ok(v) => v,
            Err(e) => {
                failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        let Some(cases) = doc.get("cases").and_then(Value::as_array) else {
            failures.push(format!("{name}: missing cases[]"));
            continue;
        };
        let raw_cases = extract_object_field(&text, "cases")
            .and_then(split_json_array)
            .unwrap_or_default();
        if raw_cases.len() != cases.len() {
            failures.push(format!(
                "{name}: raw slice count {} != {}",
                raw_cases.len(),
                cases.len()
            ));
            continue;
        }

        for (case, &raw_case) in cases.iter().zip(&raw_cases) {
            if let Some(skips) = case.get("skip").and_then(Value::as_array)
                && skips.iter().any(|s| s.as_str() == Some("rust"))
            {
                skipped += 1;
                continue;
            }
            executed += 1;
            if let Err(err) = verify_case(case, raw_case) {
                failures.push(format!("{name}: {err}"));
            }
        }
    }

    RunStats {
        executed,
        skipped,
        failures,
    }
}
