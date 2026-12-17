//! Canonical Agent Permission Policy types and Draft-07 + semantic validator.

use std::collections::BTreeMap;
use std::fmt;
use std::marker::PhantomData;
use std::sync::OnceLock;

use jsonschema::{Draft, Validator};
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::predicate::validate_rule_predicate;
use crate::profiles::profile_problems;

/// Insertion-ordered string-keyed map preserving JSON property order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderedMap<V>(Vec<(String, V)>);

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self::new()
    }
}

impl<V> OrderedMap<V> {
    /// Creates an empty [`OrderedMap`].
    #[must_use]
    pub const fn new() -> Self {
        Self(Vec::new())
    }

    /// Returns an iterator over key-value pairs in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &V)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }

    /// Returns a reference to the value associated with `key`, if present.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&V> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Returns a mutable reference to the value associated with `key`, if present.
    #[must_use]
    pub fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.0.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// Inserts `key` and `value`, updating the existing slot in place on duplicate keys.
    pub fn insert(&mut self, key: String, value: V) -> Option<V> {
        if let Some((_, slot)) = self.0.iter_mut().find(|(k, _)| k == &key) {
            return Some(std::mem::replace(slot, value));
        }
        self.0.push((key, value));
        None
    }

    /// Returns `true` if the map contains no entries.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the number of entries in the map.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }

    /// Returns an iterator over keys in insertion order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|(k, _)| k.as_str())
    }
}

impl<V> FromIterator<(String, V)> for OrderedMap<V> {
    fn from_iter<T: IntoIterator<Item = (String, V)>>(iter: T) -> Self {
        let mut out = Self::new();
        for (k, v) in iter {
            out.insert(k, v);
        }
        out
    }
}

impl<'a, V> IntoIterator for &'a OrderedMap<V> {
    type Item = (&'a str, &'a V);
    type IntoIter =
        std::iter::Map<std::slice::Iter<'a, (String, V)>, fn(&'a (String, V)) -> (&'a str, &'a V)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }
}

impl<V> IntoIterator for OrderedMap<V> {
    type Item = (String, V);
    type IntoIter = std::vec::IntoIter<(String, V)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<V: Serialize> Serialize for OrderedMap<V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            map.serialize_entry(k, v)?;
        }
        map.end()
    }
}

impl<'de, V: Deserialize<'de>> Deserialize<'de> for OrderedMap<V> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct OrderedMapVisitor<V>(PhantomData<V>);

        impl<'de, V: Deserialize<'de>> Visitor<'de> for OrderedMapVisitor<V> {
            type Value = OrderedMap<V>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON object")
            }

            fn visit_map<M: MapAccess<'de>>(self, mut access: M) -> Result<Self::Value, M::Error> {
                let mut map = OrderedMap::new();
                while let Some((key, value)) = access.next_entry::<String, V>()? {
                    map.insert(key, value);
                }
                Ok(map)
            }
        }

        deserializer.deserialize_map(OrderedMapVisitor(PhantomData))
    }
}

/// Committed Draft-07 JSON Schema document embedded at compile time for offline validation.
pub const COMMITTED_SCHEMA_JSON: &str = include_str!("../../../../agent-permissions.schema.json");

const REQUIRED_SCHEMA_MODES: [&str; 10] = [
    "standard",
    "autonomous",
    "restricted",
    "readonly",
    "plan",
    "dontAsk",
    "acceptEdits",
    "bypassPermissions",
    "default",
    "auto",
];

const REQUIRED_SCHEMA_PROPERTIES: [&str; 16] = [
    "$schema",
    "activeProfile",
    "ceiling",
    "defaultMode",
    "delegation",
    "env",
    "network",
    "permissions",
    "profiles",
    "roles",
    "rules",
    "sandbox",
    "sync",
    "up",
    "with",
    "without",
];

/// Validates all Draft-07 and policy invariants on [`COMMITTED_SCHEMA_JSON`] and formats the
/// canonical schema text with 2-space indentation and a trailing newline.
///
/// # Errors
///
/// Returns an error if the schema JSON fails to parse, fails Draft-07 compilation, uses a non-canonical
/// `$id` or `$schema`, omits `additionalProperties: false`, or misses required modes or top-level
/// property definitions.
pub fn json_schema_text() -> Result<String, String> {
    let val: Value = serde_json::from_str(COMMITTED_SCHEMA_JSON)
        .map_err(|err| format!("failed parsing schema JSON: {err}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "root schema must be a JSON object".to_owned())?;

    let actual_id = obj.get("$id").and_then(Value::as_str);
    if actual_id != Some(crate::CANONICAL_SCHEMA_URL) {
        return Err(format!(
            "unexpected schema $id: {actual_id:?} (expected {})",
            crate::CANONICAL_SCHEMA_URL
        ));
    }

    let actual_meta = obj.get("$schema").and_then(Value::as_str);
    if actual_meta != Some(crate::EXPECTED_META_SCHEMA) {
        return Err(format!(
            "unexpected schema $schema: {actual_meta:?} (expected {})",
            crate::EXPECTED_META_SCHEMA
        ));
    }

    if obj.get("type").and_then(Value::as_str) != Some("object") {
        return Err("root schema `type` must be \"object\"".to_owned());
    }
    if obj.get("additionalProperties") != Some(&Value::Bool(false)) {
        return Err("root schema `additionalProperties` must be false".to_owned());
    }

    jsonschema::draft7::new(&val)
        .map_err(|err| format!("failed Draft-07 schema compilation: {err}"))?;

    let props = obj
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| "root schema missing `properties` object".to_owned())?;
    for key in REQUIRED_SCHEMA_PROPERTIES {
        if !props.contains_key(key) {
            return Err(format!("schema properties missing required key `{key}`"));
        }
    }

    let mode_enum = props
        .get("defaultMode")
        .and_then(Value::as_object)
        .and_then(|dm| dm.get("enum"))
        .and_then(Value::as_array)
        .ok_or_else(|| "schema properties.defaultMode missing `enum` array".to_owned())?;
    let mut seen_modes = Vec::with_capacity(mode_enum.len());
    for item in mode_enum {
        let mode = serde_json::from_value::<PermissionMode>(item.clone())
            .map_err(|err| format!("invalid mode in properties.defaultMode.enum: {err}"))?;
        seen_modes.push(mode.as_str());
    }
    for req in REQUIRED_SCHEMA_MODES {
        if !seen_modes.contains(&req) {
            return Err(format!("defaultMode.enum missing required mode `{req}`"));
        }
    }

    let mut rendered = serde_json::to_string_pretty(&val)
        .map_err(|err| format!("failed formatting schema JSON: {err}"))?;
    rendered.push('\n');
    Ok(rendered)
}

static POLICY_VALIDATOR: OnceLock<Result<Validator, String>> = OnceLock::new();

fn policy_validator() -> Result<&'static Validator, String> {
    POLICY_VALIDATOR
        .get_or_init(|| {
            let schema: Value = serde_json::from_str(COMMITTED_SCHEMA_JSON)
                .map_err(|err| format!("failed parsing committed schema JSON: {err}"))?;
            jsonschema::options()
                .with_draft(Draft::Draft7)
                .build(&schema)
                .map_err(|err| format!("failed compiling Draft-07 policy validator: {err}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

/// Permission mode supported by `agent-permissions.schema.json`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PermissionMode {
    /// Standard interactive approval mode.
    #[default]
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

impl PermissionMode {
    /// Wire string spelling of this permission mode.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Autonomous => "autonomous",
            Self::Restricted => "restricted",
            Self::Readonly => "readonly",
            Self::Plan => "plan",
            Self::DontAsk => "dontAsk",
            Self::AcceptEdits => "acceptEdits",
            Self::BypassPermissions => "bypassPermissions",
            Self::Default => "default",
            Self::Auto => "auto",
        }
    }
}

/// Evaluation tier of a structured permission rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleTier {
    /// Auto-approve matching calls.
    Allow,
    /// Unconditionally deny matching calls.
    Deny,
    /// Prompt interactively for matching calls.
    Ask,
}

/// Domain access rule action in [`Network`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DomainAction {
    /// Allow HTTP(S) access to the domain.
    Allow,
    /// Deny HTTP(S) access to the domain.
    Deny,
}

/// OS-level sandbox isolation mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SandboxMode {
    /// Read-only filesystem sandbox.
    Readonly,
    /// Writes confined to workspace roots and `writableRoots`.
    WorkspaceWrite,
    /// No OS-level filesystem restrictions.
    FullAccess,
}

/// Native agent identifier accepted in canonical `with`/`without` filters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CompatAgentId {
    /// Claude Code settings format.
    ClaudeCode,
    /// OpenAI Codex configuration format.
    Codex,
    /// Amazon Kiro permission configuration format.
    Kiro,
    /// OpenCode permission configuration format.
    Opencode,
    /// Crush allowlist configuration format.
    Crush,
}

/// Directory walk-up limit in `up`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpLimit {
    /// Walk up to the filesystem root (`"all"`).
    All,
    /// Walk up at most `n` parent directories (`0` means cwd only).
    Depth(u64),
}

impl Serialize for UpLimit {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::All => serializer.serialize_str("all"),
            Self::Depth(n) => serializer.serialize_u64(*n),
        }
    }
}

impl<'de> Deserialize<'de> for UpLimit {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::String(s) if s == "all" => Ok(Self::All),
            Value::Number(num) => num
                .as_u64()
                .filter(|n| *n <= 9_007_199_254_740_991)
                .map(Self::Depth)
                .ok_or_else(|| serde::de::Error::custom("expected 'all' or non-negative integer")),
            _ => Err(serde::de::Error::custom(
                "expected 'all' or non-negative integer",
            )),
        }
    }
}

/// Sync behavior configured under `sync.mode`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SyncMode {
    /// One-shot sync at startup.
    Sync,
    /// Continuous sync using filesystem watching.
    Watch,
    /// Sync disabled (`false`).
    #[default]
    Disabled,
}

impl Serialize for SyncMode {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Sync => serializer.serialize_str("sync"),
            Self::Watch => serializer.serialize_str("watch"),
            Self::Disabled => serializer.serialize_bool(false),
        }
    }
}

impl<'de> Deserialize<'de> for SyncMode {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        match value {
            Value::String(s) if s == "sync" => Ok(Self::Sync),
            Value::String(s) if s == "watch" => Ok(Self::Watch),
            Value::Bool(false) => Ok(Self::Disabled),
            _ => Err(serde::de::Error::custom(
                "expected 'sync', 'watch', or false",
            )),
        }
    }
}

/// Sync daemon/CLI configuration block.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SyncSettings {
    /// Active sync mode (`"sync"`, `"watch"`, or `false`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<SyncMode>,
    /// Whether `.bak` backup files are written before overwriting native files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<bool>,
}

/// Claude Code compatible tier lists (`permissions` object).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct PermissionTiers {
    /// String permission rules that auto-approve.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
    /// String permission rules that unconditionally deny.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,
    /// String permission rules that always prompt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask: Option<Vec<String>>,
    /// Extra workspace roots agents may access.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_directories: Option<Vec<String>>,
    /// Default permission mode nested under `permissions` (Claude Code placement).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_mode: Option<PermissionMode>,
}

/// Permission tier lists for a named role.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RoleTiers {
    /// Denied rule strings for holders of the role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,
    /// Prompting rule strings for holders of the role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask: Option<Vec<String>>,
    /// Allowed rule strings for holders of the role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
}

/// Named profile definition with optional `extends` inheritance.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ProfileTiers {
    /// Allowed rule strings in this profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allow: Option<Vec<String>>,
    /// Denied rule strings in this profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deny: Option<Vec<String>>,
    /// Prompting rule strings in this profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ask: Option<Vec<String>>,
    /// Additional directories accessible in this profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub additional_directories: Option<Vec<String>>,
    /// Default permission mode for this profile.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_mode: Option<PermissionMode>,
    /// Parent profile names whose rules precede this profile's own.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub extends: Option<Vec<String>>,
}

/// Principals permitted to resolve an `ask` rule.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct ApproversConfig {
    /// Roles whose holders may approve requests.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<String>>,
    /// Specific actors permitted to approve requests (requester excluded at evaluation time).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actors: Option<Vec<String>>,
    /// Maximum wait seconds before an unresolved prompt expires as deny.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
}

/// Optional contextual guards on a structured [`Rule`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct RuleCondition {
    /// Hierarchical glob matched against current working directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Hierarchical glob matched against git branch.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Environment variable equality requirements.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    /// Hierarchical glob matched against the reported actor.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// Hierarchical glob matched against any reported role.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// Lowercase hierarchical glob matched against normalized git remote.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Trilean three-valued predicate AST over context keys.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub predicate: Option<Value>,
}

/// Structured permission rule.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// Canonical tool name or MCP selector (e.g., `"Bash"`, `"Read"`, `"mcp__github__*"`).
    pub tool: String,
    /// Optional rule pattern (absent matches any input to `tool`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    /// Permission tier applied when this rule matches.
    pub tier: RuleTier,
    /// Optional approver set valid exclusively on `ask` rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvers: Option<ApproversConfig>,
    /// When `true` on a `deny` rule with no pattern, requests hiding `tool` from the host list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    /// Optional contextual guards (all must hold under Kleene AND logic).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<RuleCondition>,
}

/// Subagent delegation constraints.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Delegation {
    /// Maximum nesting depth allowed for spawned agents (`0` forbids all subagents).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u64>,
    /// Rule strings forbidden at any depth `> 0`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub non_delegable: Option<Vec<String>>,
    /// Whether subagents may bubble elevation prompts upward.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bubble_up: Option<bool>,
    /// Per-agent tier overrides keyed by agent name/pattern.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agents: Option<BTreeMap<String, PermissionTiers>>,
}

/// OS-level sandbox configuration.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct Sandbox {
    /// Filesystem isolation mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode: Option<SandboxMode>,
    /// Extra paths writable under `workspace-write` mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub writable_roots: Option<Vec<String>>,
    /// Whether outbound network requests are permitted from the sandbox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_access: Option<bool>,
}

/// Network access controls.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Network {
    /// Global switch allowing/disallowing network tools.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Per-domain allow/deny overrides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub domains: Option<OrderedMap<DomainAction>>,
}

/// Canonical `.agents/permissions.json` policy document.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
pub struct AgentPermissionPolicy {
    /// JSON Schema URI for editor diagnostics.
    #[serde(rename = "$schema", skip_serializing_if = "Option::is_none")]
    pub schema: Option<String>,
    /// Fallback permission mode when no rule matches.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_mode: Option<PermissionMode>,
    /// Ceiling marker bounding allow rules of deeper configuration layers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ceiling: Option<bool>,
    /// Selected named profile from `profiles`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_profile: Option<String>,
    /// Unified deny-first rule list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<Vec<Rule>>,
    /// Tool permission tier lists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<PermissionTiers>,
    /// Role-scoped permission tier lists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<OrderedMap<RoleTiers>>,
    /// Named permission profiles.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profiles: Option<BTreeMap<String, ProfileTiers>>,
    /// Subagent delegation controls.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delegation: Option<Delegation>,
    /// OS-level sandbox configuration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<Sandbox>,
    /// Network access rules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network: Option<Network>,
    /// Environment variables injected into agent sessions.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    /// Native agent configs to include when walking directories.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<Vec<CompatAgentId>>,
    /// Native agent configs to exclude when walking directories.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub without: Option<Vec<CompatAgentId>>,
    /// Maximum parent directory depth (`"all"` or integer `>= 0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub up: Option<UpLimit>,
    /// Sync settings for `agent-perms mcp` and `agent-perms sync`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sync: Option<SyncSettings>,
}

/// Structured field-level validation failure.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationError {
    /// Dot-separated field path, or `"(root)"` for document root errors.
    pub path: String,
    /// Human-readable validation error message.
    pub message: String,
}

/// Result of [`validate_policy`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicyValidation {
    /// Policy passed Draft-07 JSON Schema and semantic refinements.
    Ok(Box<AgentPermissionPolicy>),
    /// Policy failed one or more schema or semantic checks.
    Err {
        /// Combined human-readable error summary.
        error: String,
        /// Per-field validation issues.
        errors: Vec<ValidationError>,
    },
}

/// Zod-compatible `safeParse` return shape matching conformance expectations.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SafeParseResult {
    /// True when policy validated cleanly.
    pub success: bool,
    /// Validated policy payload when `success` is `true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<AgentPermissionPolicy>,
    /// Validation issues when `success` is `false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Vec<ValidationError>>,
}

/// Validates a parsed JSON policy document against the committed Draft-07 schema and semantic rules.
#[must_use]
pub fn validate_policy(value: &Value) -> PolicyValidation {
    let validator = match policy_validator() {
        Ok(v) => v,
        Err(err) => {
            let issue = ValidationError {
                path: "(root)".to_owned(),
                message: err.clone(),
            };
            return PolicyValidation::Err {
                error: format!("validation failed: (root): {err}"),
                errors: vec![issue],
            };
        }
    };

    let mut errors: Vec<ValidationError> = validator
        .iter_errors(value)
        .map(|err| {
            let ptr = err.instance_path().to_string();
            let mut path = if ptr.is_empty() {
                "(root)".to_owned()
            } else {
                ptr.trim_start_matches('/').replace('/', ".")
            };
            if let jsonschema::error::ValidationErrorKind::Required { property } = err.kind()
                && let Some(prop) = property.as_str()
            {
                if path == "(root)" {
                    path = prop.to_owned();
                } else {
                    path.push('.');
                    path.push_str(prop);
                }
            }
            ValidationError {
                path,
                message: err.to_string(),
            }
        })
        .collect();

    if let Some(rules) = value.get("rules").and_then(Value::as_array) {
        for (idx, rule_val) in rules.iter().enumerate() {
            if let Some(pred) = rule_val.get("when").and_then(|w| w.get("predicate"))
                && let Err(msg) = validate_rule_predicate(pred)
            {
                errors.push(ValidationError {
                    path: format!("rules.{idx}.when.predicate"),
                    message: msg,
                });
            }
        }
    }

    if !errors.is_empty() {
        return PolicyValidation::Err {
            error: format_validation_errors(&errors),
            errors,
        };
    }

    let policy: AgentPermissionPolicy = match serde_json::from_value(value.clone()) {
        Ok(p) => p,
        Err(err) => {
            let issues = vec![ValidationError {
                path: "(root)".to_owned(),
                message: err.to_string(),
            }];
            return PolicyValidation::Err {
                error: format_validation_errors(&issues),
                errors: issues,
            };
        }
    };

    let semantic_errors = semantic_checks(&policy);
    if !semantic_errors.is_empty() {
        return PolicyValidation::Err {
            error: format_validation_errors(&semantic_errors),
            errors: semantic_errors,
        };
    }

    PolicyValidation::Ok(Box::new(policy))
}

/// Validates a policy document matching Zod's `AgentPermissionPolicy.safeParse` contract.
#[must_use]
pub fn safe_parse(value: &Value) -> SafeParseResult {
    match validate_policy(value) {
        PolicyValidation::Ok(policy) => SafeParseResult {
            success: true,
            data: Some(*policy),
            error: None,
        },
        PolicyValidation::Err { errors, .. } => SafeParseResult {
            success: false,
            data: None,
            error: Some(errors),
        },
    }
}

fn semantic_checks(policy: &AgentPermissionPolicy) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    if let Some(rules) = &policy.rules {
        for (idx, rule) in rules.iter().enumerate() {
            if rule.hidden == Some(true) && rule.tier != RuleTier::Deny {
                errors.push(ValidationError {
                    path: format!("rules.{idx}.hidden"),
                    message: "`hidden` is only valid on a deny rule".to_owned(),
                });
            }
            if rule.hidden == Some(false) {
                errors.push(ValidationError {
                    path: format!("rules.{idx}.hidden"),
                    message: "`hidden` must be true when present".to_owned(),
                });
            }
            if let Some(approvers) = &rule.approvers {
                if rule.tier != RuleTier::Ask {
                    errors.push(ValidationError {
                        path: format!("rules.{idx}.approvers"),
                        message: "`approvers` is only valid on an ask rule".to_owned(),
                    });
                }
                let role_len = approvers.roles.as_ref().map_or(0, Vec::len);
                let actor_len = approvers.actors.as_ref().map_or(0, Vec::len);
                if role_len + actor_len == 0 {
                    errors.push(ValidationError {
                        path: format!("rules.{idx}.approvers"),
                        message: "`approvers` must name at least one role or actor".to_owned(),
                    });
                }
            }
            if let Some(pred) = rule.when.as_ref().and_then(|w| w.predicate.as_ref())
                && let Err(msg) = validate_rule_predicate(pred)
            {
                errors.push(ValidationError {
                    path: format!("rules.{idx}.when.predicate"),
                    message: msg,
                });
            }
        }
    }

    for problem in profile_problems(policy.profiles.as_ref()) {
        errors.push(ValidationError {
            path: format!("profiles.{}.extends", problem.profile),
            message: problem.message,
        });
    }

    if policy.with.is_some() && policy.without.is_some() {
        errors.push(ValidationError {
            path: "with".to_owned(),
            message: "'with' and 'without' are mutually exclusive.".to_owned(),
        });
    }

    errors
}

fn format_validation_errors(errors: &[ValidationError]) -> String {
    let joined: Vec<String> = errors
        .iter()
        .map(|e| format!("{}: {}", e.path, e.message))
        .collect();
    format!("validation failed: {}", joined.join(", "))
}
