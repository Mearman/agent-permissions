//! Bidirectional compatibility codecs between canonical `.agents/permissions.json`
//! policies and native configurations for Claude Code, Codex, Kiro, OpenCode, Crush, and OMP.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::compat::unsupported::{UnsupportedCapabilityError, UnsupportedRule, UnsupportedSetting};
use crate::evaluate::{
    EvalMode, ParsedPattern, collect_rules, map_mode, normalise_string_rule, parse_rule_pattern,
    rule_to_string,
};
use crate::profiles::resolve_profiles;
use crate::schema::{
    AgentPermissionPolicy, DomainAction, Network, OrderedMap, PermissionMode, PermissionTiers,
    ProfileTiers, Rule, RuleTier, Sandbox, SandboxMode,
};

// ---------------------------------------------------------------------------
// Agent identifiers & errors
// ---------------------------------------------------------------------------

/// Supported native agent permission formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentId {
    /// Anthropic Claude Code (`permissions` block).
    ClaudeCode,
    /// OpenAI Codex (`codex.toml` object + execpolicy rules).
    Codex,
    /// Amazon Kiro agent permissions JSON.
    Kiro,
    /// OpenCode agent `permission` block.
    Opencode,
    /// Crush `permissions` JSON (`allowed_tools`).
    Crush,
    /// Oh My Pi (OMP) YAML object (`bash.patterns`, `tools.approvalMode`).
    Omp,
}

impl AgentId {
    /// All supported native agent identifiers.
    pub const ALL: &'static [Self] = &[
        Self::ClaudeCode,
        Self::Codex,
        Self::Kiro,
        Self::Opencode,
        Self::Crush,
        Self::Omp,
    ];

    /// Canonical kebab-case identifier string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Kiro => "kiro",
            Self::Opencode => "opencode",
            Self::Crush => "crush",
            Self::Omp => "omp",
        }
    }
}

impl fmt::Display for AgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AgentId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "claude-code" => Ok(Self::ClaudeCode),
            "codex" => Ok(Self::Codex),
            "kiro" => Ok(Self::Kiro),
            "opencode" => Ok(Self::Opencode),
            "crush" => Ok(Self::Crush),
            "omp" => Ok(Self::Omp),
            _ => Err(format!("unknown agent id: {s}")),
        }
    }
}

/// Errors returned by codec decode/encode/parse operations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CodecError {
    /// Target agent format cannot faithfully enforce a restrictive rule or setting.
    UnsupportedCapability(UnsupportedCapabilityError),
    /// Native input failed structural or semantic validation.
    InvalidNativeInput(String),
    /// Encoded native output failed schema validation (`ZodError` in TypeScript).
    SchemaValidation(String),
}

impl CodecError {
    /// Returns the programmatic error class name (`UnsupportedCapabilityError`, `ZodError`, or `Error`).
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::UnsupportedCapability(_) => "UnsupportedCapabilityError",
            Self::InvalidNativeInput(_) => "Error",
            Self::SchemaValidation(_) => "ZodError",
        }
    }

    /// Returns the structured [`UnsupportedCapabilityError`] when applicable.
    #[must_use]
    pub const fn as_unsupported(&self) -> Option<&UnsupportedCapabilityError> {
        match self {
            Self::UnsupportedCapability(err) => Some(err),
            Self::InvalidNativeInput(_) | Self::SchemaValidation(_) => None,
        }
    }
}

impl fmt::Display for CodecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnsupportedCapability(err) => err.fmt(f),
            Self::InvalidNativeInput(msg) | Self::SchemaValidation(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CodecError {}

impl From<UnsupportedCapabilityError> for CodecError {
    fn from(value: UnsupportedCapabilityError) -> Self {
        Self::UnsupportedCapability(value)
    }
}

// ---------------------------------------------------------------------------
// Public constants & path introspection
// ---------------------------------------------------------------------------

/// Relative path of the Codex execpolicy rules file written beside `codex.toml`.
pub const CODEX_EXECPOLICY_RULES_PATH: &str = "rules/agent-perms.rules";

/// OMP approval modes from least to most permissive.
pub const OMP_APPROVAL_MODES: &[&str] = &["always-ask", "write", "yolo"];

/// Every top-level key accepted in OpenCode's native permission object.
pub const OPENCODE_NATIVE_KEYS: &[&str] = &[
    "read",
    "edit",
    "glob",
    "grep",
    "list",
    "bash",
    "task",
    "external_directory",
    "todowrite",
    "question",
    "webfetch",
    "websearch",
    "lsp",
    "doom_loop",
    "skill",
];

/// Every tool name Kiro's `allowedTools` maps to a canonical tool.
pub const KIRO_TOOL_NAMES: &[&str] = &[
    "read",
    "write",
    "shell",
    "aws",
    "glob",
    "grep",
    "web_search",
    "web_fetch",
    "code",
    "delegate",
    "subagent",
];

const CLAUDE_CODE_MODELLED_PATHS: &[&[&str]] = &[
    &["allow"],
    &["deny"],
    &["ask"],
    &["defaultMode"],
    &["additionalDirectories"],
];

const OPENCODE_MODELLED_PATHS: &[&[&str]] = &[
    &["read"],
    &["edit"],
    &["glob"],
    &["grep"],
    &["bash"],
    &["task"],
    &["external_directory"],
    &["webfetch"],
];

const KIRO_MODELLED_PATHS: &[&[&str]] = &[
    &["allowedTools"],
    &["toolsSettings", "shell", "allowedCommands"],
    &["toolsSettings", "shell", "deniedCommands"],
    &["toolsSettings", "shell", "denyByDefault"],
    &["toolsSettings", "read", "allowedPaths"],
    &["toolsSettings", "read", "deniedPaths"],
    &["toolsSettings", "write", "allowedPaths"],
    &["toolsSettings", "write", "deniedPaths"],
    &["toolsSettings", "aws", "allowedServices"],
    &["toolsSettings", "aws", "deniedServices"],
    &["toolsSettings", "web_fetch", "trusted"],
    &["toolsSettings", "web_fetch", "blocked"],
];

/// Returns leaf paths of each native payload that `agent`'s codec models (or `None` when the
/// agent has no path-level modelled subset).
#[must_use]
pub const fn modelled_paths(agent: AgentId) -> Option<&'static [&'static [&'static str]]> {
    match agent {
        AgentId::ClaudeCode => Some(CLAUDE_CODE_MODELLED_PATHS),
        AgentId::Opencode => Some(OPENCODE_MODELLED_PATHS),
        AgentId::Kiro => Some(KIRO_MODELLED_PATHS),
        AgentId::Codex | AgentId::Crush | AgentId::Omp => None,
    }
}

/// Decodes a native config [`Value`] for `agent` into a canonical [`AgentPermissionPolicy`].
///
/// # Errors
///
/// Returns [`CodecError`] when native validation fails or a native construct has no canonical form.
pub fn decode_for_agent(
    agent: AgentId,
    native: &Value,
) -> Result<AgentPermissionPolicy, CodecError> {
    match agent {
        AgentId::ClaudeCode => claude_code_decode(native),
        AgentId::Codex => codex_decode(native),
        AgentId::Kiro => kiro_decode(native),
        AgentId::Opencode => opencode_decode(native),
        AgentId::Crush => crush_decode(native),
        AgentId::Omp => omp_decode(native),
    }
}

/// Encodes a canonical [`AgentPermissionPolicy`] into `agent`'s native [`Value`] representation.
///
/// # Errors
///
/// Returns [`CodecError::UnsupportedCapability`] when `agent` cannot enforce restrictive rules or
/// settings without weakening them.
pub fn encode_for_agent(
    agent: AgentId,
    canonical: &AgentPermissionPolicy,
) -> Result<Value, CodecError> {
    match agent {
        AgentId::ClaudeCode => claude_code_encode(canonical),
        AgentId::Codex => codex_encode(canonical),
        AgentId::Kiro => kiro_encode(canonical),
        AgentId::Opencode => opencode_encode(canonical),
        AgentId::Crush => crush_encode(canonical),
        AgentId::Omp => omp_encode(canonical),
    }
}

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

fn agent_rules(policy: &AgentPermissionPolicy, agent: &str) -> Result<Vec<Rule>, CodecError> {
    let mut unsupported = Vec::new();
    let kept: Vec<Rule> = collect_rules(policy)
        .into_iter()
        .filter(|rule| {
            if rule.approvers.is_some() {
                unsupported.push(UnsupportedRule {
                    rule: rule.clone(),
                    reason: format!("{agent} cannot restrict who may approve a request"),
                });
                return false;
            }
            let actor = rule.when.as_ref().and_then(|w| w.actor.as_ref());
            let role = rule.when.as_ref().and_then(|w| w.role.as_ref());
            if actor.is_none() && role.is_none() {
                return rule.when.is_none() || rule.tier != RuleTier::Allow;
            }
            if rule.tier != RuleTier::Allow {
                unsupported.push(UnsupportedRule {
                    rule: rule.clone(),
                    reason: format!("{agent} cannot limit a rule to an actor or a role"),
                });
            }
            false
        })
        .collect();

    if !unsupported.is_empty() {
        return Err(UnsupportedCapabilityError::new(agent, unsupported, Vec::new()).into());
    }
    Ok(kept)
}

fn require_object<'a>(value: &'a Value, ctx: &str) -> Result<&'a Map<String, Value>, CodecError> {
    value
        .as_object()
        .ok_or_else(|| CodecError::InvalidNativeInput(format!("{ctx}: expected object")))
}

fn check_allowed_keys(
    obj: &Map<String, Value>,
    allowed: &[&str],
    ctx: &str,
) -> Result<(), CodecError> {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(CodecError::InvalidNativeInput(format!(
                "{ctx}: unrecognized key '{key}'"
            )));
        }
    }
    Ok(())
}

fn opt_string_array(
    obj: &Map<String, Value>,
    key: &str,
    ctx: &str,
) -> Result<Option<Vec<String>>, CodecError> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    let arr = val
        .as_array()
        .ok_or_else(|| CodecError::InvalidNativeInput(format!("{ctx}.{key}: expected array")))?;
    let mut out = Vec::with_capacity(arr.len());
    for (idx, item) in arr.iter().enumerate() {
        let s = item.as_str().ok_or_else(|| {
            CodecError::InvalidNativeInput(format!("{ctx}.{key}[{idx}]: expected string"))
        })?;
        out.push(s.to_owned());
    }
    Ok(Some(out))
}

fn opt_bool(obj: &Map<String, Value>, key: &str, ctx: &str) -> Result<Option<bool>, CodecError> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    val.as_bool()
        .map(Some)
        .ok_or_else(|| CodecError::InvalidNativeInput(format!("{ctx}.{key}: expected boolean")))
}

fn opt_string(
    obj: &Map<String, Value>,
    key: &str,
    ctx: &str,
) -> Result<Option<String>, CodecError> {
    let Some(val) = obj.get(key) else {
        return Ok(None);
    };
    val.as_str()
        .map(|s| Some(s.to_owned()))
        .ok_or_else(|| CodecError::InvalidNativeInput(format!("{ctx}.{key}: expected string")))
}

fn parse_enum_str<T>(
    s: &str,
    ctx: &str,
    valid: &[&str],
    parse: impl FnOnce(&str) -> Option<T>,
) -> Result<T, CodecError> {
    parse(s).ok_or_else(|| {
        CodecError::InvalidNativeInput(format!(
            "{ctx}: invalid value '{s}' (expected one of: {})",
            valid.join(", ")
        ))
    })
}

// ---------------------------------------------------------------------------
// Claude Code codec
// ---------------------------------------------------------------------------

fn parse_claude_mode(s: &str) -> Option<PermissionMode> {
    match s {
        "acceptEdits" => Some(PermissionMode::AcceptEdits),
        "auto" => Some(PermissionMode::Auto),
        "bypassPermissions" => Some(PermissionMode::BypassPermissions),
        "default" => Some(PermissionMode::Default),
        "dontAsk" => Some(PermissionMode::DontAsk),
        "plan" => Some(PermissionMode::Plan),
        _ => None,
    }
}

fn claude_mode_for_canonical(mode: PermissionMode) -> &'static str {
    match mode {
        PermissionMode::AcceptEdits => "acceptEdits",
        PermissionMode::Auto => "auto",
        PermissionMode::BypassPermissions => "bypassPermissions",
        PermissionMode::Default => "default",
        PermissionMode::DontAsk | PermissionMode::Readonly => "dontAsk",
        PermissionMode::Plan => "plan",
        PermissionMode::Restricted | PermissionMode::Standard => "default",
        // Wait: canonical `autonomous` is omitted so Claude Code uses its own default unless
        // bypassPermissions was requested. Callers check `should_emit_claude_mode`.
        PermissionMode::Autonomous => "default",
    }
}

const fn should_emit_claude_mode(mode: PermissionMode) -> bool {
    !matches!(mode, PermissionMode::Autonomous)
}

/// Decodes a Claude Code `permissions` object into a canonical [`AgentPermissionPolicy`].
///
/// # Errors
///
/// Returns [`CodecError::InvalidNativeInput`] on unknown keys or invalid field types.
pub fn claude_code_decode(native: &Value) -> Result<AgentPermissionPolicy, CodecError> {
    let obj = require_object(native, "claude-code")?;
    check_allowed_keys(
        obj,
        &[
            "allow",
            "deny",
            "ask",
            "defaultMode",
            "additionalDirectories",
        ],
        "claude-code",
    )?;

    let deny = opt_string_array(obj, "deny", "claude-code")?;
    let ask = opt_string_array(obj, "ask", "claude-code")?;
    let allow = opt_string_array(obj, "allow", "claude-code")?;
    let additional_dirs = opt_string_array(obj, "additionalDirectories", "claude-code")?;
    let default_mode = match opt_string(obj, "defaultMode", "claude-code")? {
        Some(s) => Some(parse_enum_str(
            &s,
            "claude-code.defaultMode",
            &[
                "acceptEdits",
                "auto",
                "bypassPermissions",
                "default",
                "dontAsk",
                "plan",
            ],
            parse_claude_mode,
        )?),
        None => None,
    };

    let mut rules = Vec::new();
    if let Some(list) = deny {
        rules.extend(
            list.iter()
                .map(|r| normalise_string_rule(r, RuleTier::Deny)),
        );
    }
    if let Some(list) = ask {
        rules.extend(list.iter().map(|r| normalise_string_rule(r, RuleTier::Ask)));
    }
    if let Some(list) = allow {
        rules.extend(
            list.iter()
                .map(|r| normalise_string_rule(r, RuleTier::Allow)),
        );
    }

    let mut policy = AgentPermissionPolicy::default();
    if !rules.is_empty() {
        policy.rules = Some(rules);
    }
    if let Some(dirs) = additional_dirs
        && !dirs.is_empty()
    {
        policy.permissions = Some(PermissionTiers {
            additional_directories: Some(dirs),
            ..PermissionTiers::default()
        });
    }
    if let Some(mode) = default_mode {
        policy.default_mode = Some(mode);
    }
    Ok(policy)
}

/// Encodes a canonical [`AgentPermissionPolicy`] into a Claude Code `permissions` object.
///
/// # Errors
///
/// Returns [`CodecError::UnsupportedCapability`] when rules carry approvers or role/actor guards.
pub fn claude_code_encode(canonical: &AgentPermissionPolicy) -> Result<Value, CodecError> {
    let all_rules = agent_rules(canonical, "claude-code")?;
    let mut result = Map::new();

    if !all_rules.is_empty() {
        let deny: Vec<Value> = all_rules
            .iter()
            .filter(|r| r.tier == RuleTier::Deny)
            .map(|r| Value::String(rule_to_string(r)))
            .collect();
        let ask: Vec<Value> = all_rules
            .iter()
            .filter(|r| r.tier == RuleTier::Ask)
            .map(|r| Value::String(rule_to_string(r)))
            .collect();
        let allow: Vec<Value> = all_rules
            .iter()
            .filter(|r| r.tier == RuleTier::Allow)
            .map(|r| Value::String(rule_to_string(r)))
            .collect();
        result.insert("allow".to_owned(), Value::Array(allow));
        result.insert("deny".to_owned(), Value::Array(deny));
        result.insert("ask".to_owned(), Value::Array(ask));
    }

    if let Some(dirs) = canonical
        .permissions
        .as_ref()
        .and_then(|p| p.additional_directories.as_ref())
        && !dirs.is_empty()
    {
        result.insert(
            "additionalDirectories".to_owned(),
            Value::Array(dirs.iter().cloned().map(Value::String).collect()),
        );
    }

    let cc_default_mode = canonical
        .default_mode
        .or_else(|| canonical.permissions.as_ref().and_then(|p| p.default_mode));
    if let Some(mode) = cc_default_mode
        && should_emit_claude_mode(mode)
    {
        result.insert(
            "defaultMode".to_owned(),
            Value::String(claude_mode_for_canonical(mode).to_owned()),
        );
    }

    Ok(Value::Object(result))
}

// ---------------------------------------------------------------------------
// OpenCode codec
// ---------------------------------------------------------------------------

const OC_STRING_ONLY_TOOLS: &[&str] = &[
    "todowrite",
    "question",
    "webfetch",
    "websearch",
    "doom_loop",
];
const OC_UNMAPPED_TOOLS: &[&str] = &["doom_loop", "lsp", "skill", "question", "todowrite"];

fn parse_oc_tier(s: &str, ctx: &str) -> Result<RuleTier, CodecError> {
    parse_enum_str(s, ctx, &["allow", "deny", "ask"], |v| match v {
        "allow" => Some(RuleTier::Allow),
        "deny" => Some(RuleTier::Deny),
        "ask" => Some(RuleTier::Ask),
        _ => None,
    })
}

fn oc_to_canonical_tool(tool: &str) -> &str {
    match tool {
        "bash" => "Bash",
        "read" => "Read",
        "edit" => "Edit",
        "glob" => "Glob",
        "grep" => "Grep",
        "list" => "Glob",
        "webfetch" => "WebFetch",
        "websearch" => "WebFetch",
        "task" => "Agent",
        "codesearch" => "Grep",
        other => other,
    }
}

fn canonical_to_oc_tool(tool: &str) -> Option<&'static str> {
    match tool {
        "Bash" => Some("bash"),
        "Read" => Some("read"),
        "Write" | "Edit" => Some("edit"),
        "Glob" => Some("glob"),
        "Grep" => Some("grep"),
        "WebFetch" => Some("webfetch"),
        "Agent" => Some("task"),
        _ => None,
    }
}

const fn oc_strictness(tier: RuleTier) -> u8 {
    match tier {
        RuleTier::Allow => 0,
        RuleTier::Ask => 1,
        RuleTier::Deny => 2,
    }
}

const fn tier_str(tier: RuleTier) -> &'static str {
    match tier {
        RuleTier::Allow => "allow",
        RuleTier::Deny => "deny",
        RuleTier::Ask => "ask",
    }
}

/// Decodes an OpenCode `permission` value (`"allow"|"deny"|"ask"` or tool map).
///
/// # Errors
///
/// Returns [`CodecError::InvalidNativeInput`] on unrecognized tool keys or invalid actions.
pub fn opencode_decode(native: &Value) -> Result<AgentPermissionPolicy, CodecError> {
    if let Some(shorthand) = native.as_str() {
        let tier = parse_oc_tier(shorthand, "opencode")?;
        let mode = match tier {
            RuleTier::Allow => PermissionMode::Autonomous,
            RuleTier::Deny => PermissionMode::Restricted,
            RuleTier::Ask => PermissionMode::Standard,
        };
        return Ok(AgentPermissionPolicy {
            default_mode: Some(mode),
            ..AgentPermissionPolicy::default()
        });
    }

    let obj = require_object(native, "opencode")?;
    check_allowed_keys(obj, OPENCODE_NATIVE_KEYS, "opencode")?;

    let mut rules = Vec::new();
    let mut additional_directories = Vec::new();

    for &oc_tool in OPENCODE_NATIVE_KEYS {
        let Some(rule_val) = obj.get(oc_tool) else {
            continue;
        };
        let string_only = OC_STRING_ONLY_TOOLS.contains(&oc_tool);
        let is_unmapped = OC_UNMAPPED_TOOLS.contains(&oc_tool);

        if let Some(action_str) = rule_val.as_str() {
            let tier = parse_oc_tier(action_str, &format!("opencode.{oc_tool}"))?;
            if is_unmapped || oc_tool == "external_directory" {
                continue;
            }
            rules.push(Rule {
                tool: oc_to_canonical_tool(oc_tool).to_owned(),
                pattern: None,
                tier,
                approvers: None,
                hidden: None,
                when: None,
            });
            continue;
        }

        if string_only {
            return Err(CodecError::InvalidNativeInput(format!(
                "opencode.{oc_tool}: expected action string (allow|deny|ask)"
            )));
        }

        let Some(pat_map) = rule_val.as_object() else {
            return Err(CodecError::InvalidNativeInput(format!(
                "opencode.{oc_tool}: expected action string or pattern map"
            )));
        };

        for (pattern, act_val) in pat_map {
            let Some(act_str) = act_val.as_str() else {
                return Err(CodecError::InvalidNativeInput(format!(
                    "opencode.{oc_tool}.{pattern}: expected action string"
                )));
            };
            let tier = parse_oc_tier(act_str, &format!("opencode.{oc_tool}.{pattern}"))?;
            if is_unmapped {
                continue;
            }
            if oc_tool == "external_directory" {
                if tier == RuleTier::Allow {
                    additional_directories.push(pattern.clone());
                }
                continue;
            }
            rules.push(Rule {
                tool: oc_to_canonical_tool(oc_tool).to_owned(),
                pattern: Some(pattern.clone()),
                tier,
                approvers: None,
                hidden: None,
                when: None,
            });
        }
    }

    let mut policy = AgentPermissionPolicy::default();
    if !rules.is_empty() {
        policy.rules = Some(rules);
    }
    if !additional_directories.is_empty() {
        policy.permissions = Some(PermissionTiers {
            additional_directories: Some(additional_directories.clone()),
            ..PermissionTiers::default()
        });
        policy.sandbox = Some(Sandbox {
            writable_roots: Some(additional_directories),
            ..Sandbox::default()
        });
    }
    Ok(policy)
}

/// Encodes a canonical [`AgentPermissionPolicy`] into an OpenCode `permission` object.
///
/// # Errors
///
/// Returns [`CodecError::UnsupportedCapability`] when restrictive rules map to tools OpenCode does
/// not support or when rules carry approvers or role/actor guards, or [`CodecError::SchemaValidation`]
/// when a string-only OpenCode tool (`webfetch`, `websearch`, etc.) receives pattern-scoped rules.
pub fn opencode_encode(canonical: &AgentPermissionPolicy) -> Result<Value, CodecError> {
    let all_rules = agent_rules(canonical, "opencode")?;
    if all_rules.is_empty() {
        let mut fallback = Map::new();
        fallback.insert("bash".to_owned(), Value::String("ask".to_owned()));
        return Ok(Value::Object(fallback));
    }

    let mut by_tool: OrderedMap<OrderedMap<RuleTier>> = OrderedMap::new();
    let mut unsupported = Vec::new();

    for rule in all_rules {
        let Some(oc_tool) = canonical_to_oc_tool(&rule.tool) else {
            if rule.tier != RuleTier::Allow {
                unsupported.push(UnsupportedRule {
                    reason: format!("OpenCode has no permission setting for {}", rule.tool),
                    rule,
                });
            }
            continue;
        };

        let pattern = match &rule.pattern {
            Some(p) => match p.strip_suffix(":*") {
                Some(prefix) => format!("{prefix} *"),
                None => p.clone(),
            },
            None => "*".to_owned(),
        };

        let winner = by_tool
            .get(oc_tool)
            .and_then(|patterns| patterns.get(&pattern).copied())
            .filter(|&existing| oc_strictness(rule.tier) <= oc_strictness(existing))
            .unwrap_or(rule.tier);
        if let Some(patterns) = by_tool.get_mut(oc_tool) {
            patterns.insert(pattern, winner);
        } else {
            let mut patterns = OrderedMap::new();
            patterns.insert(pattern, winner);
            by_tool.insert(oc_tool.to_owned(), patterns);
        }
    }

    if !unsupported.is_empty() {
        return Err(UnsupportedCapabilityError::new("opencode", unsupported, Vec::new()).into());
    }

    let mut out = Map::new();
    for (tool, patterns) in &by_tool {
        if patterns.len() == 1
            && let Some(&tier) = patterns.get("*")
        {
            out.insert(tool.to_owned(), Value::String(tier_str(tier).to_owned()));
        } else if OC_STRING_ONLY_TOOLS.contains(&tool) {
            return Err(CodecError::SchemaValidation(format!(
                "opencode.{tool}: expected string permission tier, got pattern object"
            )));
        } else {
            let mut pat_obj = Map::new();
            for (pat, &tier) in patterns {
                pat_obj.insert(pat.to_owned(), Value::String(tier_str(tier).to_owned()));
            }
            out.insert(tool.to_owned(), Value::Object(pat_obj));
        }
    }

    if let Some(roots) = canonical
        .sandbox
        .as_ref()
        .and_then(|s| s.writable_roots.as_ref())
        && !roots.is_empty()
    {
        let mut ext_dir = Map::new();
        for root in roots {
            ext_dir.insert(root.clone(), Value::String("allow".to_owned()));
        }
        out.insert("external_directory".to_owned(), Value::Object(ext_dir));
    }

    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// Crush codec
// ---------------------------------------------------------------------------

fn crush_to_canonical_tool(tool: &str) -> &str {
    match tool {
        "view" => "Read",
        "ls" | "glob" => "Glob",
        "grep" | "sourcegraph" => "Grep",
        "edit" | "multiedit" => "Edit",
        "write" => "Write",
        "bash" => "Bash",
        "fetch" | "agentic_fetch" | "download" => "WebFetch",
        "agent" | "todos" => "Agent",
        other => other,
    }
}

fn canonical_to_crush_tool(tool: &str) -> Option<&'static str> {
    match tool {
        "Read" => Some("view"),
        "Glob" => Some("glob"),
        "Grep" => Some("grep"),
        "Edit" => Some("edit"),
        "Write" => Some("write"),
        "Bash" => Some("bash"),
        "WebFetch" => Some("fetch"),
        "Agent" => Some("agent"),
        _ => None,
    }
}

/// Decodes a Crush `{ allowed_tools: string[] }` object into a canonical [`AgentPermissionPolicy`].
///
/// # Errors
///
/// Returns [`CodecError::InvalidNativeInput`] on missing `allowed_tools`, unknown keys, or invalid
/// element types.
pub fn crush_decode(native: &Value) -> Result<AgentPermissionPolicy, CodecError> {
    let obj = require_object(native, "crush")?;
    check_allowed_keys(obj, &["allowed_tools"], "crush")?;
    let Some(allowed_tools) = opt_string_array(obj, "allowed_tools", "crush")? else {
        return Err(CodecError::InvalidNativeInput(
            "crush.allowed_tools: required array".to_owned(),
        ));
    };

    let rules: Vec<Rule> = allowed_tools
        .into_iter()
        .map(|tool| Rule {
            tool: crush_to_canonical_tool(&tool).to_owned(),
            pattern: None,
            tier: RuleTier::Allow,
            approvers: None,
            hidden: None,
            when: None,
        })
        .collect();

    Ok(AgentPermissionPolicy {
        rules: Some(rules),
        ..AgentPermissionPolicy::default()
    })
}

/// Encodes a canonical [`AgentPermissionPolicy`] into Crush's `{ allowed_tools: string[] }` form.
///
/// # Errors
///
/// Returns [`CodecError::UnsupportedCapability`] when any `deny`/`ask` rule is present.
pub fn crush_encode(canonical: &AgentPermissionPolicy) -> Result<Value, CodecError> {
    let all_rules = agent_rules(canonical, "crush")?;
    let mut allowed = Vec::new();
    let mut unsupported = Vec::new();

    for rule in all_rules {
        if rule.tier != RuleTier::Allow {
            unsupported.push(UnsupportedRule {
                rule,
                reason: "Crush has only an allowlist of tools: no deny, no ask".to_owned(),
            });
            continue;
        }
        if rule.pattern.is_some() {
            continue;
        }
        if let Some(crush_tool) = canonical_to_crush_tool(&rule.tool) {
            allowed.push(Value::String(crush_tool.to_owned()));
        }
    }

    if !unsupported.is_empty() {
        return Err(UnsupportedCapabilityError::new("crush", unsupported, Vec::new()).into());
    }

    let mut out = Map::new();
    out.insert("allowed_tools".to_owned(), Value::Array(allowed));
    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// Kiro codec
// ---------------------------------------------------------------------------

fn kiro_to_canonical_tool(tool: &str) -> &str {
    match tool {
        "read" => "Read",
        "write" => "Write",
        "shell" => "Bash",
        "aws" => "Aws",
        "glob" => "Glob",
        "grep" => "Grep",
        "web_search" => "WebSearch",
        "web_fetch" => "WebFetch",
        "code" => "Code",
        "delegate" => "Delegate",
        "subagent" => "Agent",
        other => other,
    }
}

fn canonical_to_kiro_tool(tool: &str) -> Option<&'static str> {
    match tool {
        "Read" => Some("read"),
        "Write" => Some("write"),
        "Bash" => Some("shell"),
        "Aws" => Some("aws"),
        "Glob" => Some("glob"),
        "Grep" => Some("grep"),
        "WebSearch" => Some("web_search"),
        "WebFetch" => Some("web_fetch"),
        "Code" => Some("code"),
        "Delegate" => Some("delegate"),
        "Agent" => Some("subagent"),
        _ => None,
    }
}

fn strip_kiro_anchors(pattern: &str) -> String {
    let s = pattern.strip_prefix(r"\A").unwrap_or(pattern);
    s.strip_suffix(r"\z").unwrap_or(s).to_owned()
}

fn add_kiro_anchors(pattern: &str) -> String {
    format!(r"\A{pattern}\z")
}

fn is_kiro_mcp_ref(entry: &str) -> bool {
    entry.starts_with('@')
}

fn kiro_glob_to_pattern(glob: &str) -> Option<String> {
    if !is_kiro_mcp_ref(glob) && !glob.contains('*') && !glob.contains('?') {
        None
    } else {
        Some(glob.to_owned())
    }
}

/// Decodes an Amazon Kiro agent permissions JSON object into a canonical
/// [`AgentPermissionPolicy`].
///
/// # Errors
///
/// Returns [`CodecError::InvalidNativeInput`] on invalid field types.
pub fn kiro_decode(native: &Value) -> Result<AgentPermissionPolicy, CodecError> {
    let obj = require_object(native, "kiro")?;
    let mut rules = Vec::new();
    let mut policy = AgentPermissionPolicy::default();

    if let Some(allowed_tools) = opt_string_array(obj, "allowedTools", "kiro")? {
        for entry in allowed_tools {
            if is_kiro_mcp_ref(&entry) {
                rules.push(Rule {
                    tool: entry,
                    pattern: None,
                    tier: RuleTier::Allow,
                    approvers: None,
                    hidden: None,
                    when: None,
                });
            } else {
                let canonical = kiro_to_canonical_tool(&entry).to_owned();
                let pattern = kiro_glob_to_pattern(&entry);
                rules.push(Rule {
                    tool: canonical,
                    pattern,
                    tier: RuleTier::Allow,
                    approvers: None,
                    hidden: None,
                    when: None,
                });
            }
        }
    }

    if let Some(ts_val) = obj.get("toolsSettings") {
        let ts = require_object(ts_val, "kiro.toolsSettings")?;

        if let Some(shell_val) = ts.get("shell") {
            let shell = require_object(shell_val, "kiro.toolsSettings.shell")?;
            if let Some(denied) =
                opt_string_array(shell, "deniedCommands", "kiro.toolsSettings.shell")?
            {
                for cmd in denied {
                    rules.push(Rule {
                        tool: "Bash".to_owned(),
                        pattern: Some(strip_kiro_anchors(&cmd)),
                        tier: RuleTier::Deny,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
            if let Some(allowed) =
                opt_string_array(shell, "allowedCommands", "kiro.toolsSettings.shell")?
            {
                for cmd in allowed {
                    rules.push(Rule {
                        tool: "Bash".to_owned(),
                        pattern: Some(strip_kiro_anchors(&cmd)),
                        tier: RuleTier::Allow,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
            let _ = opt_bool(shell, "autoAllowReadonly", "kiro.toolsSettings.shell")?;
            if opt_bool(shell, "denyByDefault", "kiro.toolsSettings.shell")? == Some(true) {
                policy.default_mode = Some(PermissionMode::Restricted);
            }
        }

        if let Some(read_val) = ts.get("read") {
            let read = require_object(read_val, "kiro.toolsSettings.read")?;
            if let Some(denied) = opt_string_array(read, "deniedPaths", "kiro.toolsSettings.read")?
            {
                for path in denied {
                    rules.push(Rule {
                        tool: "Read".to_owned(),
                        pattern: Some(path),
                        tier: RuleTier::Deny,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
            if let Some(allowed) =
                opt_string_array(read, "allowedPaths", "kiro.toolsSettings.read")?
            {
                for path in allowed {
                    rules.push(Rule {
                        tool: "Read".to_owned(),
                        pattern: Some(path),
                        tier: RuleTier::Allow,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
        }

        if let Some(write_val) = ts.get("write") {
            let write = require_object(write_val, "kiro.toolsSettings.write")?;
            if let Some(denied) =
                opt_string_array(write, "deniedPaths", "kiro.toolsSettings.write")?
            {
                for path in denied {
                    rules.push(Rule {
                        tool: "Write".to_owned(),
                        pattern: Some(path),
                        tier: RuleTier::Deny,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
            if let Some(allowed) =
                opt_string_array(write, "allowedPaths", "kiro.toolsSettings.write")?
            {
                for path in allowed {
                    rules.push(Rule {
                        tool: "Write".to_owned(),
                        pattern: Some(path),
                        tier: RuleTier::Allow,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
        }

        if let Some(aws_val) = ts.get("aws") {
            let aws = require_object(aws_val, "kiro.toolsSettings.aws")?;
            if let Some(denied) = opt_string_array(aws, "deniedServices", "kiro.toolsSettings.aws")?
            {
                for svc in denied {
                    rules.push(Rule {
                        tool: "Aws".to_owned(),
                        pattern: Some(format!("service:{svc}")),
                        tier: RuleTier::Deny,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
            if let Some(allowed) =
                opt_string_array(aws, "allowedServices", "kiro.toolsSettings.aws")?
            {
                for svc in allowed {
                    rules.push(Rule {
                        tool: "Aws".to_owned(),
                        pattern: Some(format!("service:{svc}")),
                        tier: RuleTier::Allow,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
            let _ = opt_bool(aws, "autoAllowReadonly", "kiro.toolsSettings.aws")?;
        }

        if let Some(wf_val) = ts.get("web_fetch") {
            let wf = require_object(wf_val, "kiro.toolsSettings.web_fetch")?;
            if let Some(blocked) = opt_string_array(wf, "blocked", "kiro.toolsSettings.web_fetch")?
            {
                for url_pat in blocked {
                    rules.push(Rule {
                        tool: "WebFetch".to_owned(),
                        pattern: Some(format!("url:{}", strip_kiro_anchors(&url_pat))),
                        tier: RuleTier::Deny,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
            if let Some(trusted) = opt_string_array(wf, "trusted", "kiro.toolsSettings.web_fetch")?
            {
                for url_pat in trusted {
                    rules.push(Rule {
                        tool: "WebFetch".to_owned(),
                        pattern: Some(format!("url:{}", strip_kiro_anchors(&url_pat))),
                        tier: RuleTier::Allow,
                        approvers: None,
                        hidden: None,
                        when: None,
                    });
                }
            }
        }
    }

    if !rules.is_empty() {
        policy.rules = Some(rules);
    }
    Ok(policy)
}

/// Encodes a canonical [`AgentPermissionPolicy`] into Kiro's native permissions format.
///
/// # Errors
///
/// Returns [`CodecError::UnsupportedCapability`] when restrictive rules have no Kiro equivalent.
pub fn kiro_encode(canonical: &AgentPermissionPolicy) -> Result<Value, CodecError> {
    let all_rules = agent_rules(canonical, "kiro")?;
    let mut allowed_tools: Vec<String> = Vec::new();
    let mut unsupported: Vec<UnsupportedRule> = Vec::new();

    let mut shell_allowed: Vec<String> = Vec::new();
    let mut shell_denied: Vec<String> = Vec::new();
    let mut read_allowed: Vec<String> = Vec::new();
    let mut read_denied: Vec<String> = Vec::new();
    let mut write_allowed: Vec<String> = Vec::new();
    let mut write_denied: Vec<String> = Vec::new();
    let mut aws_allowed: Vec<String> = Vec::new();
    let mut aws_denied: Vec<String> = Vec::new();
    let mut wf_trusted: Vec<String> = Vec::new();
    let mut wf_blocked: Vec<String> = Vec::new();

    for rule in all_rules {
        if rule.tier == RuleTier::Allow && rule.pattern.is_none() {
            let mapped = if is_kiro_mcp_ref(&rule.tool) {
                rule.tool.clone()
            } else {
                canonical_to_kiro_tool(&rule.tool)
                    .unwrap_or(&rule.tool)
                    .to_owned()
            };
            allowed_tools.push(mapped);
            continue;
        }

        let mut written = false;
        if rule.tool == "Bash"
            && let Some(pat) = &rule.pattern
        {
            if rule.tier == RuleTier::Deny {
                shell_denied.push(add_kiro_anchors(pat));
                written = true;
            } else if rule.tier == RuleTier::Allow {
                shell_allowed.push(add_kiro_anchors(pat));
                written = true;
            }
        } else if rule.tool == "Read"
            && let Some(pat) = &rule.pattern
        {
            if rule.tier == RuleTier::Deny {
                read_denied.push(pat.clone());
                written = true;
            } else if rule.tier == RuleTier::Allow {
                read_allowed.push(pat.clone());
                written = true;
            }
        } else if rule.tool == "Write"
            && let Some(pat) = &rule.pattern
        {
            if rule.tier == RuleTier::Deny {
                write_denied.push(pat.clone());
                written = true;
            } else if rule.tier == RuleTier::Allow {
                write_allowed.push(pat.clone());
                written = true;
            }
        } else if rule.tool == "Aws"
            && let Some(svc) = rule
                .pattern
                .as_deref()
                .and_then(|p| p.strip_prefix("service:"))
        {
            if rule.tier == RuleTier::Deny {
                aws_denied.push(svc.to_owned());
                written = true;
            } else if rule.tier == RuleTier::Allow {
                aws_allowed.push(svc.to_owned());
                written = true;
            }
        } else if rule.tool == "WebFetch"
            && let Some(url_pat) = rule.pattern.as_deref().and_then(|p| p.strip_prefix("url:"))
        {
            if rule.tier == RuleTier::Deny {
                wf_blocked.push(add_kiro_anchors(url_pat));
                written = true;
            } else if rule.tier == RuleTier::Allow {
                wf_trusted.push(add_kiro_anchors(url_pat));
                written = true;
            }
        }

        if !written && rule.tier != RuleTier::Allow {
            let tier_name = tier_str(rule.tier);
            let pat_suffix = match &rule.pattern {
                Some(p) => format!(" matching {p}"),
                None => String::new(),
            };
            let tool_name = rule.tool.clone();
            unsupported.push(UnsupportedRule {
                rule,
                reason: format!("Kiro has no setting for a {tier_name} on {tool_name}{pat_suffix}"),
            });
        }
    }

    if !unsupported.is_empty() {
        return Err(UnsupportedCapabilityError::new("kiro", unsupported, Vec::new()).into());
    }

    let mut shell_settings = Map::new();
    if !shell_allowed.is_empty() {
        shell_settings.insert(
            "allowedCommands".to_owned(),
            Value::Array(shell_allowed.into_iter().map(Value::String).collect()),
        );
    }
    if !shell_denied.is_empty() {
        shell_settings.insert(
            "deniedCommands".to_owned(),
            Value::Array(shell_denied.into_iter().map(Value::String).collect()),
        );
    }
    if canonical.default_mode == Some(PermissionMode::Restricted) {
        shell_settings.insert("denyByDefault".to_owned(), Value::Bool(true));
    }

    let mut read_settings = Map::new();
    if !read_allowed.is_empty() {
        read_settings.insert(
            "allowedPaths".to_owned(),
            Value::Array(read_allowed.into_iter().map(Value::String).collect()),
        );
    }
    if !read_denied.is_empty() {
        read_settings.insert(
            "deniedPaths".to_owned(),
            Value::Array(read_denied.into_iter().map(Value::String).collect()),
        );
    }

    let mut write_settings = Map::new();
    if !write_allowed.is_empty() {
        write_settings.insert(
            "allowedPaths".to_owned(),
            Value::Array(write_allowed.into_iter().map(Value::String).collect()),
        );
    }
    if !write_denied.is_empty() {
        write_settings.insert(
            "deniedPaths".to_owned(),
            Value::Array(write_denied.into_iter().map(Value::String).collect()),
        );
    }

    let mut aws_settings = Map::new();
    if !aws_allowed.is_empty() {
        aws_settings.insert(
            "allowedServices".to_owned(),
            Value::Array(aws_allowed.into_iter().map(Value::String).collect()),
        );
    }
    if !aws_denied.is_empty() {
        aws_settings.insert(
            "deniedServices".to_owned(),
            Value::Array(aws_denied.into_iter().map(Value::String).collect()),
        );
    }

    let mut wf_settings = Map::new();
    if !wf_trusted.is_empty() {
        wf_settings.insert(
            "trusted".to_owned(),
            Value::Array(wf_trusted.into_iter().map(Value::String).collect()),
        );
    }
    if !wf_blocked.is_empty() {
        wf_settings.insert(
            "blocked".to_owned(),
            Value::Array(wf_blocked.into_iter().map(Value::String).collect()),
        );
    }

    let mut tools_settings = Map::new();
    if !shell_settings.is_empty() {
        tools_settings.insert("shell".to_owned(), Value::Object(shell_settings));
    }
    if !read_settings.is_empty() {
        tools_settings.insert("read".to_owned(), Value::Object(read_settings));
    }
    if !write_settings.is_empty() {
        tools_settings.insert("write".to_owned(), Value::Object(write_settings));
    }
    if !aws_settings.is_empty() {
        tools_settings.insert("aws".to_owned(), Value::Object(aws_settings));
    }
    if !wf_settings.is_empty() {
        tools_settings.insert("web_fetch".to_owned(), Value::Object(wf_settings));
    }

    let mut out = Map::new();
    if !allowed_tools.is_empty() {
        out.insert(
            "allowedTools".to_owned(),
            Value::Array(allowed_tools.into_iter().map(Value::String).collect()),
        );
    }
    if !tools_settings.is_empty() {
        out.insert("toolsSettings".to_owned(), Value::Object(tools_settings));
    }

    Ok(Value::Object(out))
}

// ---------------------------------------------------------------------------
// Codex codec
// ---------------------------------------------------------------------------

const WORKSPACE_ROOTS: &str = ":workspace_roots";
const PROJECT_ROOTS: &str = ":project_roots";
const DOMAIN_PREFIX: &str = "domain:";

/// Result returned by [`encode_codex`]: Codex config object plus optional Starlark execpolicy rules.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodexEncoding {
    /// Codex native permission configuration object (`codex.toml` fields).
    pub config: Value,
    /// Generated Starlark `prefix_rule` lines for [`CODEX_EXECPOLICY_RULES_PATH`], if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodexFsAccess {
    Read,
    Write,
    Deny,
}

fn parse_codex_fs_access(s: &str, ctx: &str) -> Result<CodexFsAccess, CodecError> {
    parse_enum_str(s, ctx, &["read", "write", "deny", "none"], |v| match v {
        "read" => Some(CodexFsAccess::Read),
        "write" => Some(CodexFsAccess::Write),
        "deny" | "none" => Some(CodexFsAccess::Deny),
        _ => None,
    })
}

fn parse_codex_domain_access(s: &str, ctx: &str) -> Result<DomainAction, CodecError> {
    parse_enum_str(s, ctx, &["allow", "deny"], |v| match v {
        "allow" => Some(DomainAction::Allow),
        "deny" => Some(DomainAction::Deny),
        _ => None,
    })
}

fn codex_approval_to_mode(val: &Value) -> Result<PermissionMode, CodecError> {
    if let Some(s) = val.as_str() {
        return parse_enum_str(
            s,
            "codex.approval_policy",
            &["untrusted", "on-request", "on-failure", "never"],
            |v| match v {
                "untrusted" => Some(PermissionMode::Restricted),
                "on-request" | "on-failure" => Some(PermissionMode::Standard),
                "never" => Some(PermissionMode::Autonomous),
                _ => None,
            },
        );
    }
    let obj = require_object(val, "codex.approval_policy")?;
    let Some(gran_val) = obj.get("granular") else {
        return Err(CodecError::InvalidNativeInput(
            "codex.approval_policy: expected string or { granular }".to_owned(),
        ));
    };
    let gran = require_object(gran_val, "codex.approval_policy.granular")?;
    for req in ["sandbox_approval", "rules", "mcp_elicitations"] {
        if !gran.get(req).is_some_and(Value::is_boolean) {
            return Err(CodecError::InvalidNativeInput(format!(
                "codex.approval_policy.granular.{req}: expected boolean"
            )));
        }
    }
    let _ = opt_bool(
        gran,
        "request_permissions",
        "codex.approval_policy.granular",
    )?;
    let _ = opt_bool(gran, "skill_approval", "codex.approval_policy.granular")?;
    Ok(PermissionMode::Standard)
}

fn mode_to_codex_approval(mode: PermissionMode) -> &'static str {
    match map_mode(mode) {
        EvalMode::Autonomous => "never",
        EvalMode::Restricted | EvalMode::Readonly => "untrusted",
        EvalMode::Standard => "on-request",
    }
}

fn codex_sandbox_to_canonical(s: &str) -> Result<SandboxMode, CodecError> {
    parse_enum_str(
        s,
        "codex.sandbox_mode",
        &["read-only", "workspace-write", "danger-full-access"],
        |v| match v {
            "read-only" => Some(SandboxMode::Readonly),
            "workspace-write" => Some(SandboxMode::WorkspaceWrite),
            "danger-full-access" => Some(SandboxMode::FullAccess),
            _ => None,
        },
    )
}

const fn canonical_sandbox_to_codex(mode: SandboxMode) -> &'static str {
    match mode {
        SandboxMode::Readonly => "read-only",
        SandboxMode::WorkspaceWrite => "workspace-write",
        SandboxMode::FullAccess => "danger-full-access",
    }
}

fn has_codex_glob(text: &str) -> bool {
    text.chars().any(|c| matches!(c, '*' | '?' | '[' | ']'))
}

fn subtree_pattern(location: &str) -> String {
    if location == "/" {
        "/**".to_owned()
    } else {
        format!("{location}/**")
    }
}

fn literal_pattern(path: &str) -> String {
    path.replace('\\', r"\\")
}

fn canonical_location(key: &str, subpath: &str) -> Option<String> {
    if has_codex_glob(key) || has_codex_glob(subpath) {
        return None;
    }
    let base = if key == WORKSPACE_ROOTS || key == PROJECT_ROOTS {
        "."
    } else if key.starts_with('/') {
        key
    } else {
        return None;
    };
    if subpath == "." {
        return Some(base.to_owned());
    }
    if base.ends_with('/') {
        Some(format!("{base}{subpath}"))
    } else {
        Some(format!("{base}/{subpath}"))
    }
}

fn codex_filesystem_to_rules(
    fs: &Map<String, Value>,
    rules: &mut Vec<Rule>,
) -> Result<(), CodecError> {
    for (key, entry) in fs {
        let pairs: Vec<(String, CodexFsAccess)> = if let Some(s) = entry.as_str() {
            vec![(
                ".".to_owned(),
                parse_codex_fs_access(s, &format!("codex.filesystem.{key}"))?,
            )]
        } else {
            let submap = require_object(entry, &format!("codex.filesystem.{key}"))?;
            let mut list = Vec::with_capacity(submap.len());
            for (sub, val) in submap {
                let s = val.as_str().ok_or_else(|| {
                    CodecError::InvalidNativeInput(format!(
                        "codex.filesystem.{key}.{sub}: expected access string"
                    ))
                })?;
                list.push((
                    sub.clone(),
                    parse_codex_fs_access(s, &format!("codex.filesystem.{key}.{sub}"))?,
                ));
            }
            list
        };

        for (subpath, access) in pairs {
            if access == CodexFsAccess::Write {
                continue;
            }
            let Some(location) = canonical_location(key, &subpath) else {
                let where_str = if subpath == "." {
                    key.clone()
                } else {
                    format!("{key} {subpath}")
                };
                let access_label = if access == CodexFsAccess::Read {
                    "read"
                } else {
                    "deny"
                };
                return Err(CodecError::InvalidNativeInput(format!(
                    "Codex filesystem entry {where_str} = \"{access_label}\" has no canonical path: only absolute paths and :workspace_roots subpaths without glob syntax convert"
                )));
            };
            let tools: &[&str] = if access == CodexFsAccess::Read {
                &["Write", "Edit"]
            } else {
                &["Read", "Write", "Edit"]
            };
            let lit = literal_pattern(&location);
            let subtree = subtree_pattern(&lit);
            for &tool in tools {
                rules.push(Rule {
                    tool: tool.to_owned(),
                    pattern: Some(lit.clone()),
                    tier: RuleTier::Deny,
                    approvers: None,
                    hidden: None,
                    when: None,
                });
                rules.push(Rule {
                    tool: tool.to_owned(),
                    pattern: Some(subtree.clone()),
                    tier: RuleTier::Deny,
                    approvers: None,
                    hidden: None,
                    when: None,
                });
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodexRestriction {
    Read,
    Deny,
}

impl CodexRestriction {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Deny => "deny",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CommandRuleScope {
    ConfigOnly,
    RulesFile,
    Profile,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodexCommandDecision {
    Forbidden,
    Prompt,
}

impl CodexCommandDecision {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Forbidden => "forbidden",
            Self::Prompt => "prompt",
        }
    }
}

#[derive(Clone)]
struct CodexCommandRule {
    words: Vec<String>,
    decision: CodexCommandDecision,
}

enum CodexPathLocation {
    Absolute(String),
    Workspace(String),
    Refused(&'static str),
}

fn is_descendant_path(path: &str) -> bool {
    path.split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn codex_path_location(pattern: &str) -> CodexPathLocation {
    let path = match parse_rule_pattern(pattern) {
        ParsedPattern::Exact { content } => content,
        ParsedPattern::Prefix { .. } => {
            return CodexPathLocation::Refused("Codex matches a whole path, not a string prefix");
        }
        ParsedPattern::Wildcard { pattern: raw } => {
            let base = raw.strip_suffix("/**").or_else(|| raw.strip_suffix("/*"));
            match base.map(parse_rule_pattern) {
                Some(ParsedPattern::Exact { content }) => {
                    if content.is_empty() {
                        "/".to_owned()
                    } else {
                        content
                    }
                }
                _ => {
                    return CodexPathLocation::Refused(
                        "Codex matches a path and everything under it, not a wildcard elsewhere in the path",
                    );
                }
            }
        }
    };

    if has_codex_glob(&path) {
        return CodexPathLocation::Refused("Codex reads *, ?, [ and ] in a path as glob syntax");
    }
    if path == "." || path == "./" {
        return CodexPathLocation::Workspace(".".to_owned());
    }
    if let Some(rest) = path.strip_prefix("./") {
        let subpath = rest.strip_suffix('/').unwrap_or(rest);
        if is_descendant_path(subpath) {
            return CodexPathLocation::Workspace(subpath.to_owned());
        }
        return CodexPathLocation::Refused(
            "Codex takes a workspace path only as a descendant with no empty, . or .. segments",
        );
    }
    if path == "/" {
        return CodexPathLocation::Absolute("/".to_owned());
    }
    if path.starts_with('/') {
        let abs = path.strip_suffix('/').unwrap_or(&path);
        if is_descendant_path(&abs[1..]) {
            return CodexPathLocation::Absolute(abs.to_owned());
        }
        return CodexPathLocation::Refused(
            "Codex takes an absolute path only with no empty, . or .. segments",
        );
    }
    CodexPathLocation::Refused(
        "Codex takes an absolute path or a ./ path under the workspace roots",
    )
}

fn is_plain_word(word: &str) -> bool {
    !word.is_empty()
        && word.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b'_' | b'@' | b'%' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-'
                )
        })
}

fn codex_command_prefix(pattern: &str) -> Result<Vec<String>, &'static str> {
    let prefix = match parse_rule_pattern(pattern) {
        ParsedPattern::Prefix { prefix } => prefix,
        ParsedPattern::Wildcard { pattern: raw } => {
            let base = raw.strip_suffix(" *");
            match base.map(parse_rule_pattern) {
                Some(ParsedPattern::Exact { content }) => content,
                _ => {
                    return Err(
                        "Codex prefix rules match leading words, not a wildcard elsewhere in the command",
                    );
                }
            }
        }
        ParsedPattern::Exact { .. } => {
            return Err(
                "Codex prefix rules match a command with any arguments, not one exact command",
            );
        }
    };
    let words: Vec<String> = prefix.split(' ').map(str::to_owned).collect();
    if !words.iter().all(|w| is_plain_word(w)) {
        return Err(
            "Codex splits a command into shell words, so the prefix must be plain words separated by single spaces, with no quoting or shell syntax",
        );
    }
    if words.first().is_some_and(|w| w.contains('=')) {
        return Err(
            "Codex does not split a command that starts with a variable assignment into words",
        );
    }
    Ok(words)
}

fn codex_refusal(
    rule: &Rule,
    writes_blocked_by_sandbox: bool,
    command_scope: CommandRuleScope,
) -> Option<String> {
    if rule.when.is_some() {
        return Some("Codex cannot limit a rule with a condition".to_owned());
    }
    if rule.approvers.is_some() {
        return Some("Codex cannot restrict who may approve a request".to_owned());
    }
    if rule.tool == "WebFetch"
        && rule
            .pattern
            .as_deref()
            .is_some_and(|p| p.starts_with(DOMAIN_PREFIX))
    {
        return (rule.tier == RuleTier::Ask)
            .then(|| "Codex network domains are allowed or denied, never asked".to_owned());
    }
    if matches!(rule.tool.as_str(), "Read" | "Write" | "Edit") {
        if rule.pattern.is_none() {
            if rule.tier == RuleTier::Deny && rule.tool != "Read" && writes_blocked_by_sandbox {
                return None;
            }
            return Some("Codex takes filesystem access per path, not for a whole tool".to_owned());
        }
        return (rule.tier == RuleTier::Ask)
            .then(|| "Codex filesystem access is read, write or deny, never asked".to_owned());
    }
    if rule.tool == "Bash" {
        match command_scope {
            CommandRuleScope::ConfigOnly => {
                return Some(
                    "Codex enforces command rules through execpolicy rules files, which only encodeCodex writes".to_owned(),
                );
            }
            CommandRuleScope::Profile => {
                return Some(
                    "Codex execpolicy rules apply to every profile, not to one named profile"
                        .to_owned(),
                );
            }
            CommandRuleScope::RulesFile => {}
        }
        return rule
            .pattern
            .is_none()
            .then(|| "Codex prefix rules match a command, not the whole tool".to_owned());
    }
    Some(format!(
        "Codex has no equivalent of a {} rule for {}",
        tier_str(rule.tier),
        rule.tool
    ))
}

#[derive(Default)]
struct CodexRestrictions {
    absolute: OrderedMap<CodexRestriction>,
    workspace: OrderedMap<CodexRestriction>,
    domains: OrderedMap<DomainAction>,
    commands: OrderedMap<CodexCommandRule>,
}

const fn strictest_access(a: Option<CodexRestriction>, b: CodexRestriction) -> CodexRestriction {
    match (a, b) {
        (Some(CodexRestriction::Deny), _) | (_, CodexRestriction::Deny) => CodexRestriction::Deny,
        _ => CodexRestriction::Read,
    }
}

const fn strictest_domain(a: Option<DomainAction>, b: DomainAction) -> DomainAction {
    match (a, b) {
        (Some(DomainAction::Deny), _) | (_, DomainAction::Deny) => DomainAction::Deny,
        _ => DomainAction::Allow,
    }
}

const fn strictest_cmd_decision(
    a: Option<CodexCommandDecision>,
    b: CodexCommandDecision,
) -> CodexCommandDecision {
    match (a, b) {
        (Some(CodexCommandDecision::Forbidden), _) | (_, CodexCommandDecision::Forbidden) => {
            CodexCommandDecision::Forbidden
        }
        _ => CodexCommandDecision::Prompt,
    }
}

fn codex_restrictions(
    rules: &[Rule],
    profile: Option<&str>,
    writes_blocked_by_sandbox: bool,
    command_scope: CommandRuleScope,
    unsupported: &mut Vec<UnsupportedRule>,
) -> CodexRestrictions {
    let mut restrictions = CodexRestrictions::default();

    for rule in rules {
        if rule.tier == RuleTier::Allow {
            if rule.when.is_none()
                && rule.tool == "WebFetch"
                && let Some(domain) = rule
                    .pattern
                    .as_deref()
                    .and_then(|p| p.strip_prefix(DOMAIN_PREFIX))
            {
                let cur = restrictions.domains.get(domain).copied();
                restrictions.domains.insert(
                    domain.to_owned(),
                    strictest_domain(cur, DomainAction::Allow),
                );
            }
            continue;
        }

        let push_refusal = |unsupported: &mut Vec<UnsupportedRule>, reason: &str| {
            unsupported.push(UnsupportedRule {
                rule: rule.clone(),
                reason: match profile {
                    Some(name) => format!("{reason} (in profile \"{name}\")"),
                    None => reason.to_owned(),
                },
            });
        };

        if let Some(reason) = codex_refusal(rule, writes_blocked_by_sandbox, command_scope) {
            push_refusal(unsupported, &reason);
            continue;
        }

        if rule.tool == "Bash"
            && let Some(pat) = &rule.pattern
        {
            match codex_command_prefix(pat) {
                Err(reason) => push_refusal(unsupported, reason),
                Ok(words) => {
                    let key = words.join(" ");
                    let dec = if rule.tier == RuleTier::Deny {
                        CodexCommandDecision::Forbidden
                    } else {
                        CodexCommandDecision::Prompt
                    };
                    let existing = restrictions.commands.get(&key).map(|c| c.decision);
                    restrictions.commands.insert(
                        key,
                        CodexCommandRule {
                            words,
                            decision: strictest_cmd_decision(existing, dec),
                        },
                    );
                }
            }
        } else if rule.tool == "WebFetch"
            && let Some(domain) = rule
                .pattern
                .as_deref()
                .and_then(|p| p.strip_prefix(DOMAIN_PREFIX))
        {
            restrictions
                .domains
                .insert(domain.to_owned(), DomainAction::Deny);
        } else if let Some(pat) = &rule.pattern {
            match codex_path_location(pat) {
                CodexPathLocation::Refused(reason) => push_refusal(unsupported, reason),
                CodexPathLocation::Absolute(path) => {
                    let acc = if rule.tool == "Read" {
                        CodexRestriction::Deny
                    } else {
                        CodexRestriction::Read
                    };
                    let cur = restrictions.absolute.get(&path).copied();
                    restrictions
                        .absolute
                        .insert(path, strictest_access(cur, acc));
                }
                CodexPathLocation::Workspace(path) => {
                    let acc = if rule.tool == "Read" {
                        CodexRestriction::Deny
                    } else {
                        CodexRestriction::Read
                    };
                    let cur = restrictions.workspace.get(&path).copied();
                    restrictions
                        .workspace
                        .insert(path, strictest_access(cur, acc));
                }
            }
        }
    }

    restrictions
}

fn is_ancestor_path(ancestor: &str, path: &str) -> bool {
    if ancestor == path {
        return false;
    }
    if ancestor == "." || ancestor == "/" {
        return true;
    }
    path.strip_prefix(ancestor)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn inherit_ancestors(table: &OrderedMap<CodexRestriction>) -> Map<String, Value> {
    let mut out = Map::new();
    for (path, &access) in table {
        let mut strictest = access;
        for (ancestor, &inherited) in table {
            if is_ancestor_path(ancestor, path) {
                strictest = strictest_access(Some(strictest), inherited);
            }
        }
        out.insert(
            path.to_owned(),
            Value::String(strictest.as_str().to_owned()),
        );
    }
    out
}

fn merge_access(
    a: &OrderedMap<CodexRestriction>,
    b: &OrderedMap<CodexRestriction>,
) -> OrderedMap<CodexRestriction> {
    let mut merged = a.clone();
    for (path, &access) in b {
        let cur = merged.get(path).copied();
        merged.insert(path.to_owned(), strictest_access(cur, access));
    }
    merged
}

fn merge_domains(
    a: &OrderedMap<DomainAction>,
    b: &OrderedMap<DomainAction>,
) -> OrderedMap<DomainAction> {
    let mut merged = a.clone();
    for (domain, &action) in b {
        let cur = merged.get(domain).copied();
        merged.insert(domain.to_owned(), strictest_domain(cur, action));
    }
    merged
}

fn codex_profile_to_value(restrictions: &CodexRestrictions) -> Map<String, Value> {
    let mut profile = Map::new();
    let mut filesystem = inherit_ancestors(&restrictions.absolute);
    if !restrictions.workspace.is_empty() {
        let ws = inherit_ancestors(&restrictions.workspace);
        filesystem.insert(WORKSPACE_ROOTS.to_owned(), Value::Object(ws));
    }
    if !filesystem.is_empty() {
        profile.insert("filesystem".to_owned(), Value::Object(filesystem));
    }
    if !restrictions.domains.is_empty() {
        let mut doms = Map::new();
        for (domain, &action) in &restrictions.domains {
            let act_str = match action {
                DomainAction::Allow => "allow",
                DomainAction::Deny => "deny",
            };
            doms.insert(domain.to_owned(), Value::String(act_str.to_owned()));
        }
        let mut net = Map::new();
        net.insert("domains".to_owned(), Value::Object(doms));
        profile.insert("network".to_owned(), Value::Object(net));
    }
    profile
}

fn codex_encoding(
    canonical: &AgentPermissionPolicy,
    command_scope: CommandRuleScope,
) -> Result<(Value, Vec<CodexCommandRule>), CodecError> {
    let mut config = Map::new();
    let mut sandbox_mode_opt: Option<SandboxMode> = None;

    if let Some(default_mode) = canonical.default_mode {
        config.insert(
            "approval_policy".to_owned(),
            Value::String(mode_to_codex_approval(default_mode).to_owned()),
        );
    }

    if let Some(sb) = &canonical.sandbox {
        if let Some(mode) = sb.mode {
            sandbox_mode_opt = Some(mode);
            config.insert(
                "sandbox_mode".to_owned(),
                Value::String(canonical_sandbox_to_codex(mode).to_owned()),
            );
        }
        let has_roots = sb.writable_roots.as_ref().is_some_and(|r| !r.is_empty());
        if has_roots || sb.network_access.is_some() {
            let mut sw = Map::new();
            if let Some(roots) = &sb.writable_roots
                && !roots.is_empty()
            {
                sw.insert(
                    "writable_roots".to_owned(),
                    Value::Array(roots.iter().cloned().map(Value::String).collect()),
                );
            }
            if let Some(net) = sb.network_access {
                sw.insert("network_access".to_owned(), Value::Bool(net));
            }
            config.insert("sandbox_workspace_write".to_owned(), Value::Object(sw));
        }
    } else if let Some(default_mode) = canonical.default_mode {
        let mode = if map_mode(default_mode) == EvalMode::Readonly {
            SandboxMode::Readonly
        } else if matches!(
            default_mode,
            PermissionMode::Autonomous | PermissionMode::BypassPermissions
        ) {
            SandboxMode::FullAccess
        } else {
            SandboxMode::WorkspaceWrite
        };
        sandbox_mode_opt = Some(mode);
        config.insert(
            "sandbox_mode".to_owned(),
            Value::String(canonical_sandbox_to_codex(mode).to_owned()),
        );
    }

    if !config.contains_key("sandbox_workspace_write")
        && let Some(dirs) = canonical
            .permissions
            .as_ref()
            .and_then(|p| p.additional_directories.as_ref())
        && !dirs.is_empty()
    {
        let mut sw = Map::new();
        sw.insert(
            "writable_roots".to_owned(),
            Value::Array(dirs.iter().cloned().map(Value::String).collect()),
        );
        config.insert("sandbox_workspace_write".to_owned(), Value::Object(sw));
    }

    let mut unsupported = Vec::new();
    let writes_blocked_by_sandbox = sandbox_mode_opt == Some(SandboxMode::Readonly);
    let top_rules = collect_rules(canonical);
    let mut top_level = codex_restrictions(
        &top_rules,
        None,
        writes_blocked_by_sandbox,
        command_scope,
        &mut unsupported,
    );

    if let Some(domains) = canonical.network.as_ref().and_then(|n| n.domains.as_ref()) {
        for (domain, &action) in domains {
            let cur = top_level.domains.get(domain).copied();
            top_level
                .domains
                .insert(domain.to_owned(), strictest_domain(cur, action));
        }
    }

    let resolved_profiles =
        resolve_profiles(canonical.profiles.as_ref()).map_err(CodecError::InvalidNativeInput)?;
    let profile_scope = match command_scope {
        CommandRuleScope::ConfigOnly => CommandRuleScope::ConfigOnly,
        CommandRuleScope::RulesFile | CommandRuleScope::Profile => CommandRuleScope::Profile,
    };

    let mut profiles: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for (name, profile_tiers) in &resolved_profiles {
        let p_policy = AgentPermissionPolicy {
            permissions: Some(profile_tiers.clone()),
            ..AgentPermissionPolicy::default()
        };
        let p_rules = collect_rules(&p_policy);
        let own = codex_restrictions(
            &p_rules,
            Some(name),
            writes_blocked_by_sandbox,
            profile_scope,
            &mut unsupported,
        );
        let merged = CodexRestrictions {
            absolute: merge_access(&top_level.absolute, &own.absolute),
            workspace: merge_access(&top_level.workspace, &own.workspace),
            domains: merge_domains(&top_level.domains, &own.domains),
            commands: OrderedMap::new(),
        };
        profiles.insert(name.clone(), codex_profile_to_value(&merged));
    }

    if !unsupported.is_empty() {
        return Err(UnsupportedCapabilityError::new("codex", unsupported, Vec::new()).into());
    }

    if !profiles.is_empty() {
        let mut named = Map::new();
        for (name, profile) in profiles {
            if !profile.is_empty() {
                named.insert(name, Value::Object(profile));
            }
        }
        if !named.is_empty() {
            config.insert("permissions".to_owned(), Value::Object(named));
            if let Some(active) = &canonical.active_profile {
                config.insert(
                    "default_permissions".to_owned(),
                    Value::String(active.clone()),
                );
            }
        }
    } else {
        let profile = codex_profile_to_value(&top_level);
        if !profile.is_empty() {
            let mut perms = Map::new();
            perms.insert("default".to_owned(), Value::Object(profile));
            config.insert("permissions".to_owned(), Value::Object(perms));
            config.insert(
                "default_permissions".to_owned(),
                Value::String("default".to_owned()),
            );
        }
    }

    let commands: Vec<CodexCommandRule> = top_level.commands.into_iter().map(|(_, c)| c).collect();
    Ok((Value::Object(config), commands))
}

/// Decodes a Codex native permission configuration object into a canonical
/// [`AgentPermissionPolicy`].
///
/// # Errors
///
/// Returns [`CodecError::InvalidNativeInput`] on invalid types or unrepresentable filesystem paths.
pub fn codex_decode(native: &Value) -> Result<AgentPermissionPolicy, CodecError> {
    let obj = require_object(native, "codex")?;
    let mut rules: Vec<Rule> = Vec::new();
    let mut network_domains = OrderedMap::new();
    let mut named_profiles: BTreeMap<String, ProfileTiers> = BTreeMap::new();

    let mut default_mode = match obj.get("approval_policy") {
        Some(ap) => Some(codex_approval_to_mode(ap)?),
        None => None,
    };

    let mut sandbox: Option<Sandbox> = None;
    let sandbox_mode = match opt_string(obj, "sandbox_mode", "codex")? {
        Some(s) => {
            let m = codex_sandbox_to_canonical(&s)?;
            sandbox = Some(Sandbox {
                mode: Some(m),
                ..Sandbox::default()
            });
            Some(m)
        }
        None => None,
    };

    let active_profile = opt_string(obj, "default_permissions", "codex")?;

    if let Some(sw_val) = obj.get("sandbox_workspace_write") {
        let sw = require_object(sw_val, "codex.sandbox_workspace_write")?;
        let roots = opt_string_array(sw, "writable_roots", "codex.sandbox_workspace_write")?;
        let net_acc = opt_bool(sw, "network_access", "codex.sandbox_workspace_write")?;
        let _ = opt_bool(sw, "exclude_slash_tmp", "codex.sandbox_workspace_write")?;
        let _ = opt_bool(
            sw,
            "exclude_tmpdir_env_var",
            "codex.sandbox_workspace_write",
        )?;
        let sb = sandbox.get_or_insert_with(Sandbox::default);
        if let Some(r) = roots
            && !r.is_empty()
        {
            sb.writable_roots = Some(r);
        }
        if let Some(n) = net_acc {
            sb.network_access = Some(n);
        }
    }

    if sandbox_mode == Some(SandboxMode::Readonly) {
        default_mode = Some(PermissionMode::Readonly);
        rules.push(Rule {
            tool: "Write".to_owned(),
            pattern: None,
            tier: RuleTier::Deny,
            approvers: None,
            hidden: None,
            when: None,
        });
        rules.push(Rule {
            tool: "Edit".to_owned(),
            pattern: None,
            tier: RuleTier::Deny,
            approvers: None,
            hidden: None,
            when: None,
        });
    } else if sandbox_mode == Some(SandboxMode::FullAccess) && !obj.contains_key("approval_policy")
    {
        default_mode = Some(PermissionMode::Autonomous);
    }

    if let Some(perms_val) = obj.get("permissions") {
        let perms = require_object(perms_val, "codex.permissions")?;
        for (name, prof_val) in perms {
            let prof = require_object(prof_val, &format!("codex.permissions.{name}"))?;
            let mut profile_rules: Vec<Rule> = Vec::new();

            if let Some(fs_val) = prof.get("filesystem") {
                let fs = require_object(fs_val, &format!("codex.permissions.{name}.filesystem"))?;
                codex_filesystem_to_rules(fs, &mut profile_rules)?;
            }

            let mut prof_domains = OrderedMap::new();
            if let Some(net_val) = prof.get("network") {
                let net = require_object(net_val, &format!("codex.permissions.{name}.network"))?;
                let _ = opt_bool(net, "enabled", &format!("codex.permissions.{name}.network"))?;
                if let Some(dom_val) = net.get("domains") {
                    let doms = require_object(
                        dom_val,
                        &format!("codex.permissions.{name}.network.domains"),
                    )?;
                    for (domain, act_val) in doms {
                        let s = act_val.as_str().ok_or_else(|| {
                            CodecError::InvalidNativeInput(format!(
                                "codex.permissions.{name}.network.domains.{domain}: expected string"
                            ))
                        })?;
                        let act = parse_codex_domain_access(
                            s,
                            &format!("codex.permissions.{name}.network.domains.{domain}"),
                        )?;
                        prof_domains.insert(domain.clone(), act);
                        profile_rules.push(Rule {
                            tool: "WebFetch".to_owned(),
                            pattern: Some(format!("domain:{domain}")),
                            tier: if act == DomainAction::Allow {
                                RuleTier::Allow
                            } else {
                                RuleTier::Deny
                            },
                            approvers: None,
                            hidden: None,
                            when: None,
                        });
                    }
                }
            }

            if active_profile.as_deref().is_none_or(|a| a == name) {
                rules.extend(profile_rules.iter().cloned());
                for (dom, act) in prof_domains {
                    network_domains.insert(dom, act);
                }
            }

            if !profile_rules.is_empty() {
                let deny: Vec<String> = profile_rules
                    .iter()
                    .filter(|r| r.tier == RuleTier::Deny)
                    .map(rule_to_string)
                    .collect();
                let allow: Vec<String> = profile_rules
                    .iter()
                    .filter(|r| r.tier == RuleTier::Allow)
                    .map(rule_to_string)
                    .collect();
                named_profiles.insert(
                    name.clone(),
                    ProfileTiers {
                        deny: Some(deny),
                        allow: Some(allow),
                        ..ProfileTiers::default()
                    },
                );
            }
        }
    }

    let mut result = AgentPermissionPolicy::default();
    if let Some(dm) = default_mode {
        result.default_mode = Some(dm);
    }
    if let Some(sb) = sandbox {
        result.sandbox = Some(sb);
    }
    if !rules.is_empty() {
        result.rules = Some(rules);
    }
    if !named_profiles.is_empty() {
        result.profiles = Some(named_profiles);
        if let Some(ap) = active_profile {
            result.active_profile = Some(ap);
        }
    }
    if !network_domains.is_empty() {
        result.network = Some(Network {
            enabled: None,
            domains: Some(network_domains),
        });
    }
    Ok(result)
}

/// Encodes a canonical [`AgentPermissionPolicy`] for Codex config-only (refusing command rules).
///
/// # Errors
///
/// Returns [`CodecError::UnsupportedCapability`] when command rules or unrepresentable restrictions
/// are present.
pub fn codex_encode(canonical: &AgentPermissionPolicy) -> Result<Value, CodecError> {
    let (config, _) = codex_encoding(canonical, CommandRuleScope::ConfigOnly)?;
    Ok(config)
}

/// Encodes a canonical [`AgentPermissionPolicy`] for Codex, emitting both config object and an
/// execpolicy Starlark rules file when command `deny`/`ask` prefix rules are present.
///
/// # Errors
///
/// Returns [`CodecError::UnsupportedCapability`] when any restrictive rule cannot be enforced by
/// Codex config or execpolicy prefix rules.
pub fn encode_codex(canonical: &AgentPermissionPolicy) -> Result<CodexEncoding, CodecError> {
    let (config, commands) = codex_encoding(canonical, CommandRuleScope::RulesFile)?;
    if commands.is_empty() {
        return Ok(CodexEncoding {
            config,
            rules: None,
        });
    }
    let mut lines =
        String::from("# Generated by agent-perms from a canonical permission policy.\n");
    for cmd in commands {
        let words_json: Vec<String> = cmd
            .words
            .iter()
            .map(|w| serde_json::to_string(w).unwrap_or_default())
            .collect();
        lines.push_str(&format!(
            "prefix_rule(pattern = [{}], decision = \"{}\")\n",
            words_json.join(", "),
            cmd.decision.as_str()
        ));
    }
    Ok(CodexEncoding {
        config,
        rules: Some(lines),
    })
}

// ---------------------------------------------------------------------------
// Oh My Pi (OMP) codec
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum OmpApproval {
    Allow,
    Prompt,
    Deny,
}

impl OmpApproval {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Prompt => "prompt",
            Self::Deny => "deny",
        }
    }

    const fn to_tier(self) -> RuleTier {
        match self {
            Self::Allow => RuleTier::Allow,
            Self::Prompt => RuleTier::Ask,
            Self::Deny => RuleTier::Deny,
        }
    }
}

fn parse_omp_approval(s: &str, ctx: &str) -> Result<OmpApproval, CodecError> {
    parse_enum_str(s, ctx, &["allow", "prompt", "deny"], |v| match v {
        "allow" => Some(OmpApproval::Allow),
        "prompt" => Some(OmpApproval::Prompt),
        "deny" => Some(OmpApproval::Deny),
        _ => None,
    })
}

fn parse_omp_mode(s: &str, ctx: &str) -> Result<PermissionMode, CodecError> {
    parse_enum_str(s, ctx, OMP_APPROVAL_MODES, |v| match v {
        "always-ask" | "write" => Some(PermissionMode::Standard),
        "yolo" => Some(PermissionMode::Autonomous),
        _ => None,
    })
}

fn normalise_omp_text(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn omp_matches(pattern: Option<&str>) -> Result<Vec<String>, &'static str> {
    let Some(pattern) = pattern else {
        return Ok(vec!["*".to_owned()]);
    };
    let literal_star = "OMP has no way to match a literal asterisk";
    match parse_rule_pattern(pattern) {
        ParsedPattern::Exact { content } => {
            if content.contains('*') {
                Err(literal_star)
            } else {
                Ok(vec![content])
            }
        }
        ParsedPattern::Prefix { prefix } => {
            if prefix.contains('*') {
                Err(literal_star)
            } else {
                Ok(vec![prefix.clone(), format!("{prefix} *")])
            }
        }
        ParsedPattern::Wildcard { pattern: text } => {
            let chars: Vec<char> = text.chars().collect();
            let mut glob = String::new();
            let mut stars = 0usize;
            let mut i = 0usize;
            while i < chars.len() {
                let c = chars[i];
                let next = chars.get(i + 1).copied();
                if c == '\\' && next == Some('*') {
                    return Err(literal_star);
                }
                if c == '\\'
                    && let Some(n @ ('\\' | '(' | ')')) = next
                {
                    glob.push(n);
                    i += 2;
                    continue;
                }
                if c == '*' {
                    stars += 1;
                }
                glob.push(c);
                i += 1;
            }
            if let Some(base) = glob.strip_suffix(" *")
                && stars == 1
            {
                Ok(vec![base.to_owned(), glob])
            } else {
                Ok(vec![glob])
            }
        }
    }
}

/// Validates raw OMP config structure matching Zod `ompNative.parse`.
///
/// # Errors
///
/// Returns [`CodecError::InvalidNativeInput`] if `native` is not an OMP object or carries invalid
/// `bash.patterns` / `tools.approvalMode` types.
pub fn omp_parse(native: &Value) -> Result<Value, CodecError> {
    let obj = require_object(native, "omp")?;
    if let Some(bash_val) = obj.get("bash") {
        let bash = require_object(bash_val, "omp.bash")?;
        if let Some(pats) = bash.get("patterns")
            && !pats.is_array()
        {
            return Err(CodecError::InvalidNativeInput(
                "omp.bash.patterns: expected array".to_owned(),
            ));
        }
    }
    if let Some(tools_val) = obj.get("tools") {
        let tools = require_object(tools_val, "omp.tools")?;
        if let Some(mode_str) = opt_string(tools, "approvalMode", "omp.tools")? {
            let _ = parse_omp_mode(&mode_str, "omp.tools.approvalMode")?;
        }
    }
    Ok(native.clone())
}

/// Decodes an OMP `config.yml` JSON value into a canonical [`AgentPermissionPolicy`].
///
/// # Errors
///
/// Returns [`CodecError::InvalidNativeInput`] on invalid entry structure, empty matches, or `:*`
/// ambiguous suffix patterns.
pub fn omp_decode(native: &Value) -> Result<AgentPermissionPolicy, CodecError> {
    let parsed = omp_parse(native)?;
    let obj = require_object(&parsed, "omp")?;
    let mut rules = Vec::new();

    if let Some(pats) = obj
        .get("bash")
        .and_then(Value::as_object)
        .and_then(|b| b.get("patterns"))
        .and_then(Value::as_array)
    {
        for (idx, raw) in pats.iter().enumerate() {
            let entry = require_object(raw, &format!("omp.bash.patterns[{idx}]"))
                .map_err(|e| CodecError::SchemaValidation(e.to_string()))?;
            let Some(match_raw) = opt_string(entry, "match", &format!("omp.bash.patterns[{idx}]"))
                .map_err(|e| CodecError::SchemaValidation(e.to_string()))?
            else {
                return Err(CodecError::SchemaValidation(format!(
                    "omp.bash.patterns[{idx}].match: expected string"
                )));
            };
            let Some(app_raw) = opt_string(entry, "approval", &format!("omp.bash.patterns[{idx}]"))
                .map_err(|e| CodecError::SchemaValidation(e.to_string()))?
            else {
                return Err(CodecError::SchemaValidation(format!(
                    "omp.bash.patterns[{idx}].approval: expected allow|prompt|deny"
                )));
            };
            let approval =
                parse_omp_approval(&app_raw, &format!("omp.bash.patterns[{idx}].approval"))
                    .map_err(|e| CodecError::SchemaValidation(e.to_string()))?;
            let normalised = normalise_omp_text(&match_raw);
            if normalised.is_empty() {
                return Err(CodecError::InvalidNativeInput(format!(
                    "bash.patterns[{idx}] has an empty match"
                )));
            }
            if normalised.ends_with(":*") {
                return Err(CodecError::InvalidNativeInput(format!(
                    "bash.patterns[{idx}] ends in \":*\", which the canonical pattern dialect reads as a prefix rule and OMP as a literal colon"
                )));
            }
            rules.push(Rule {
                tool: "Bash".to_owned(),
                pattern: Some(normalised.replace('\\', r"\\")),
                tier: approval.to_tier(),
                approvers: None,
                hidden: None,
                when: None,
            });
        }
    }

    let default_mode = match obj
        .get("tools")
        .and_then(Value::as_object)
        .and_then(|t| opt_string(t, "approvalMode", "omp.tools").transpose())
    {
        Some(res) => Some(parse_omp_mode(&res?, "omp.tools.approvalMode")?),
        None => None,
    };

    let mut policy = AgentPermissionPolicy::default();
    if let Some(dm) = default_mode {
        policy.default_mode = Some(dm);
    }
    if !rules.is_empty() {
        policy.rules = Some(rules);
    }
    Ok(policy)
}

/// Encodes a canonical [`AgentPermissionPolicy`] into OMP's `bash.patterns` + `tools.approvalMode`.
///
/// # Errors
///
/// Returns [`CodecError::UnsupportedCapability`] when `readonly`/`dontAsk` mode or non-Bash/
/// unrepresentable restrictive rules are present.
pub fn omp_encode(canonical: &AgentPermissionPolicy) -> Result<Value, CodecError> {
    let default_mode = canonical
        .default_mode
        .or_else(|| canonical.permissions.as_ref().and_then(|p| p.default_mode));

    let mut settings: Vec<UnsupportedSetting> = Vec::new();
    let mut emit_always_ask = false;
    if let Some(mode) = default_mode {
        match map_mode(mode) {
            EvalMode::Autonomous => {}
            EvalMode::Readonly => {
                settings.push(UnsupportedSetting {
                    setting: "defaultMode".to_owned(),
                    value: mode.as_str().to_owned(),
                    reason: "OMP has no mode that denies calls no rule covers, and none that prompts for a read".to_owned(),
                });
            }
            EvalMode::Standard | EvalMode::Restricted => {
                emit_always_ask = true;
            }
        }
    }

    let mut unsupported: Vec<UnsupportedRule> = Vec::new();
    let mut deny_matches: Vec<String> = Vec::new();
    let mut prompt_matches: Vec<String> = Vec::new();
    let mut allow_matches: Vec<String> = Vec::new();

    for rule in agent_rules(canonical, "omp")? {
        let approval = match rule.tier {
            RuleTier::Allow => OmpApproval::Allow,
            RuleTier::Ask => OmpApproval::Prompt,
            RuleTier::Deny => OmpApproval::Deny,
        };

        let mut reason: Option<&str> = None;
        let mut matches: Vec<String> = Vec::new();

        if !rule.tool.eq_ignore_ascii_case("bash") {
            reason = Some("OMP applies bash.patterns to the bash tool only");
        } else if rule.when.is_some() {
            reason = Some("OMP cannot limit a rule with a condition");
        } else {
            match omp_matches(rule.pattern.as_deref()) {
                Err(r) => reason = Some(r),
                Ok(list) => {
                    matches = list.iter().map(|m| normalise_omp_text(m)).collect();
                    if matches.iter().any(String::is_empty) {
                        reason = Some("OMP ignores an empty pattern");
                    }
                }
            }
        }

        if let Some(r) = reason {
            if rule.tier != RuleTier::Allow {
                unsupported.push(UnsupportedRule {
                    rule,
                    reason: r.to_owned(),
                });
            }
            continue;
        }

        let bucket = match approval {
            OmpApproval::Deny => &mut deny_matches,
            OmpApproval::Prompt => &mut prompt_matches,
            OmpApproval::Allow => &mut allow_matches,
        };
        for m in matches {
            if !bucket.contains(&m) {
                bucket.push(m);
            }
        }
    }

    if !unsupported.is_empty() || !settings.is_empty() {
        return Err(UnsupportedCapabilityError::new("omp", unsupported, settings).into());
    }

    let mut patterns = Vec::new();
    for (approval, bucket) in [
        (OmpApproval::Deny, &deny_matches),
        (OmpApproval::Prompt, &prompt_matches),
        (OmpApproval::Allow, &allow_matches),
    ] {
        for m in bucket {
            let mut item = Map::new();
            item.insert("match".to_owned(), Value::String(m.clone()));
            item.insert(
                "approval".to_owned(),
                Value::String(approval.as_str().to_owned()),
            );
            patterns.push(Value::Object(item));
        }
    }

    let mut out = Map::new();
    if !patterns.is_empty() {
        let mut bash = Map::new();
        bash.insert("patterns".to_owned(), Value::Array(patterns));
        out.insert("bash".to_owned(), Value::Object(bash));
    }
    if emit_always_ask {
        let mut tools = Map::new();
        tools.insert(
            "approvalMode".to_owned(),
            Value::String("always-ask".to_owned()),
        );
        out.insert("tools".to_owned(), Value::Object(tools));
    }
    Ok(Value::Object(out))
}
