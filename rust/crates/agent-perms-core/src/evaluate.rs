//! Permission evaluator — deny-first rule matching, layer ceilings, and explanation steps.
//!
//! Evaluation order for each tool call (or split shell command):
//!
//! 1. All `deny` rules (any match or unknown condition → `"deny"`)
//! 2. All `ask` rules (any match or unknown condition → `"ask"`)
//! 3. All `allow` rules (any match with definite satisfied conditions & within ceilings → `"allow"`)
//! 4. `default_mode` fallback

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use trilean_eval::evaluate::Evaluation;
use trilean_eval::{IndeterminateCode, IndeterminateReason, PredicateNode};
use trilean_regex::{CompiledPattern, compile_pattern};

use crate::predicate::{evaluate_predicate_condition, parse_predicate};
use crate::remote::normalise_remote;
use crate::schema::{
    AgentPermissionPolicy, Delegation, PermissionMode, Rule, RuleCondition, RuleTier,
};
use crate::shell::split_shell_command;

// ---------------------------------------------------------------------------
// Public types
// ---------------------------------------------------------------------------

/// Outcome of evaluating a tool call.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionDecision {
    /// Reject the tool call unconditionally.
    Deny,
    /// Prompt interactively for approval.
    Ask,
    /// Allow execution without prompting.
    Allow,
}

impl PermissionDecision {
    /// Wire string representation of this decision.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::Ask => "ask",
            Self::Allow => "allow",
        }
    }
}

/// Alias matching TypeScript `PermissionTier`.
pub type PermissionTier = RuleTier;

/// Normalised evaluation default mode.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EvalMode {
    /// Allow unmatched calls unless explicitly denied or asked.
    Autonomous,
    /// Prompt for unmatched calls.
    #[default]
    Standard,
    /// Prompt for unmatched calls cleanly.
    Restricted,
    /// Deny unmatched calls.
    Readonly,
}

impl EvalMode {
    /// Wire string representation of this normalised mode.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Autonomous => "autonomous",
            Self::Standard => "standard",
            Self::Restricted => "restricted",
            Self::Readonly => "readonly",
        }
    }
}

/// Metadata identifying a merged layer source and whether it bounds deeper layers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyLayerRef {
    /// Provenance label (typically a config path) attached to rules from this layer.
    pub source: String,
    /// True when this layer acts as an `allow` ceiling for deeper layers.
    #[serde(default)]
    pub ceiling: bool,
}

/// Policy input passed into [`merge_layer_policies`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyLayerInput {
    /// Provenance identifier reported by [`explain`].
    pub source: String,
    /// Parsed policy document contributed by this layer.
    pub policy: AgentPermissionPolicy,
    /// True when this layer's `allow` rules bound deeper layers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ceiling: Option<bool>,
}

/// Evaluator-ready subagent delegation limits.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct DelegationLimits {
    /// Maximum nesting depth permitted for subagents (`0` forbids spawning).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_depth: Option<u64>,
    /// Rules forbidden to any subagent (`depth > 0`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub non_delegable: Vec<Rule>,
}

/// Prepared permission policy evaluated by [`compile`], [`evaluate`], and [`explain`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PermissionPolicy {
    /// Fallback mode when no rule decides a call (`PermissionMode` variants accepted on input).
    pub default_mode: PermissionMode,
    /// Unified flattened rule list.
    #[serde(default)]
    pub rules: Vec<Rule>,
    /// Provenance source path/label keyed by rule index in `rules`.
    #[serde(default, skip_serializing)]
    pub provenance: BTreeMap<usize, String>,
    /// Ordered layers from outermost to innermost when ceilings are active.
    #[serde(default)]
    pub layers: Vec<PolicyLayerRef>,
    /// Subagent depth and non-delegable call constraints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation: Option<DelegationLimits>,
}

/// Why one [`DecisionStep`] reached its decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepReason {
    /// A policy rule matched.
    Rule,
    /// No rule matched; `default_mode` decided.
    Default,
    /// A compound/unparseable shell line could not be split safely, so an `allow` became `ask`.
    Unsplittable,
    /// Subagent depth or `non_delegable` constraint denied the call.
    Delegation,
}

/// Principals permitted to approve an `ask` step, minus the requester.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Approvers {
    /// Role names permitted to approve.
    pub roles: Vec<String>,
    /// Actor names permitted to approve (requester omitted).
    pub actors: Vec<String>,
    /// Optional timeout in seconds before unresolved approval becomes `deny`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
}

/// Explanation for a single command or whole tool call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionStep {
    /// The command or tool input string evaluated in this step.
    pub command: String,
    /// Resulting decision for this command.
    pub decision: PermissionDecision,
    /// Why `decision` was chosen.
    pub reason: StepReason,
    /// Matching rule when `reason` is [`StepReason::Rule`], [`StepReason::Unsplittable`], or
    /// non-delegable [`StepReason::Delegation`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<Rule>,
    /// Layer provenance of `rule`, if recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    /// Present and `true` when a `hidden` deny rule matched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<bool>,
    /// Eligible approvers when an `ask` rule names approvers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approvers: Option<Approvers>,
}

/// Full evaluation decision with per-command diagnostic steps.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Explanation {
    /// Strictest decision across all steps.
    pub decision: PermissionDecision,
    /// Individual judgement steps.
    pub steps: Vec<DecisionStep>,
    /// True if any step matched a `hidden: true` deny rule.
    pub hidden: bool,
}

/// Runtime context supplied by the host for conditional `when` guards and `when.predicate`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EvaluationContext {
    /// Working directory path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Git branch name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// Environment variables explicitly reported by the host (`None` value treated as unset).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, Option<String>>>,
    /// Git remote URL or host/path identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// Principal executing the call.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    /// Roles held by `actor` as reported by the host.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub roles: Option<Vec<String>>,
    /// Subagent nesting depth (`0` or `None` means top-level agent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub depth: Option<u64>,
}

/// Parsed form of a canonical [`Rule::pattern`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum ParsedPattern {
    /// Exact literal match after unescaping.
    Exact {
        /// Unescaped literal content.
        content: String,
    },
    /// Word-boundary prefix match (`prefix:*`).
    Prefix {
        /// Unescaped prefix string before `:*`.
        prefix: String,
    },
    /// Wildcard or `domain:` pattern matched via trilean-regex.
    Wildcard {
        /// Raw wildcard pattern.
        pattern: String,
    },
}

// ---------------------------------------------------------------------------
// Rule normalisation & pattern parsing
// ---------------------------------------------------------------------------

/// Normalises a Claude Code string rule (`"Read"`, `"Bash(npm:*)"`, `"Bash()"`).
#[must_use]
pub fn normalise_string_rule(rule: &str, tier: PermissionTier) -> Rule {
    let Some(open_idx) = find_first_unescaped(rule, '(') else {
        return Rule {
            tool: rule.to_owned(),
            pattern: None,
            tier,
            approvers: None,
            hidden: None,
            when: None,
        };
    };
    let Some(close_idx) = find_last_unescaped(rule, ')') else {
        return Rule {
            tool: rule.to_owned(),
            pattern: None,
            tier,
            approvers: None,
            hidden: None,
            when: None,
        };
    };
    if close_idx <= open_idx || close_idx + 1 != rule.len() {
        return Rule {
            tool: rule.to_owned(),
            pattern: None,
            tier,
            approvers: None,
            hidden: None,
            when: None,
        };
    }
    let tool = &rule[..open_idx];
    if tool.is_empty() {
        return Rule {
            tool: rule.to_owned(),
            pattern: None,
            tier,
            approvers: None,
            hidden: None,
            when: None,
        };
    }
    let raw_content = &rule[open_idx + 1..close_idx];
    if raw_content.is_empty() || raw_content == "*" {
        return Rule {
            tool: tool.to_owned(),
            pattern: None,
            tier,
            approvers: None,
            hidden: None,
            when: None,
        };
    }
    Rule {
        tool: tool.to_owned(),
        pattern: Some(raw_content.to_owned()),
        tier,
        approvers: None,
        hidden: None,
        when: None,
    }
}

/// Parses `Rule.pattern` into [`ParsedPattern`] (`exact`, `prefix`, or `wildcard`).
#[must_use]
pub fn parse_rule_pattern(pattern: &str) -> ParsedPattern {
    if let Some(domain) = pattern.strip_prefix("domain:") {
        return ParsedPattern::Wildcard {
            pattern: format!("*{domain}*"),
        };
    }
    if let Some(prefix_raw) = pattern.strip_suffix(":*")
        && !prefix_raw.is_empty()
    {
        return ParsedPattern::Prefix {
            prefix: unescape_content(prefix_raw),
        };
    }
    if has_unescaped_wildcard(pattern) {
        return ParsedPattern::Wildcard {
            pattern: pattern.to_owned(),
        };
    }
    ParsedPattern::Exact {
        content: unescape_content(pattern),
    }
}

// ---------------------------------------------------------------------------
// Pattern builders matching trilean/derived-patterns.ts
// ---------------------------------------------------------------------------

const ANY_CHARACTERS: &str = r"[\s\S]*";

const fn is_regex_syntax_char(c: char) -> bool {
    matches!(
        c,
        '^' | '$' | '\\' | '.' | '*' | '+' | '?' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | '/'
    )
}

fn push_escaped_regex(out: &mut String, ch: char) {
    if is_regex_syntax_char(ch) {
        out.push('\\');
    }
    out.push(ch);
}

fn escape_regex_literal(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        push_escaped_regex(&mut out, ch);
    }
    out
}

fn prefix_regex_source(prefix: &str) -> String {
    format!("^{}(?: {ANY_CHARACTERS})?$", escape_regex_literal(prefix))
}

fn trailing_unescaped_star_after_space(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    if bytes.len() < 2 || bytes[bytes.len() - 2] != b' ' || bytes[bytes.len() - 1] != b'*' {
        return false;
    }
    let mut bs = 0usize;
    let mut i = bytes.len() - 2;
    while i > 0 {
        i -= 1;
        if bytes[i] == b'\\' {
            bs += 1;
        } else {
            break;
        }
    }
    bs.is_multiple_of(2)
}

fn wildcard_regex_source(pattern: &str) -> String {
    let has_trailing = trailing_unescaped_star_after_space(pattern);
    let body = if has_trailing {
        &pattern[..pattern.len() - 2]
    } else {
        pattern
    };

    let mut out = String::from("^");
    let chars: Vec<char> = body.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '*' || next == '\\' {
                push_escaped_regex(&mut out, next);
                i += 2;
                continue;
            }
            push_escaped_regex(&mut out, ch);
            i += 1;
            continue;
        }
        if ch == '*' {
            out.push_str(ANY_CHARACTERS);
        } else {
            push_escaped_regex(&mut out, ch);
        }
        i += 1;
    }
    if has_trailing {
        out.push_str("(?: ");
        out.push_str(ANY_CHARACTERS);
        out.push_str(")?");
    }
    out.push('$');
    out
}

fn hierarchical_glob_regex_source(glob: &str) -> String {
    let mut out = String::from("^");
    let chars: Vec<char> = glob.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '*' {
            if i + 1 < chars.len() && chars[i + 1] == '*' {
                out.push_str(ANY_CHARACTERS);
                i += 2;
            } else {
                out.push_str(r"[^\/]*");
                i += 1;
            }
        } else if chars[i] == '?' {
            out.push_str(r"[^\/]");
            i += 1;
        } else {
            push_escaped_regex(&mut out, chars[i]);
            i += 1;
        }
    }
    out.push('$');
    out
}

#[derive(Clone, Debug)]
struct SafeRegex {
    inner: Option<Arc<Mutex<CompiledPattern>>>,
}

impl SafeRegex {
    fn compile(source: &str) -> Self {
        let compiled = compile_pattern(source)
            .ok()
            .map(|p| Arc::new(Mutex::new(p)));
        Self { inner: compiled }
    }

    fn test(&self, input: &str) -> bool {
        let Some(arc) = &self.inner else {
            return false;
        };
        let guard = arc.lock().unwrap_or_else(PoisonError::into_inner);
        guard.test(input).unwrap_or(false)
    }
}

#[derive(Clone)]
enum PatternMatcher {
    Exact(String),
    Regex(SafeRegex),
}

impl PatternMatcher {
    fn compile(pattern: &str) -> Self {
        match parse_rule_pattern(pattern) {
            ParsedPattern::Exact { content } => Self::Exact(content),
            ParsedPattern::Prefix { prefix } => {
                Self::Regex(SafeRegex::compile(&prefix_regex_source(&prefix)))
            }
            ParsedPattern::Wildcard { pattern } => {
                Self::Regex(SafeRegex::compile(&wildcard_regex_source(&pattern)))
            }
        }
    }

    fn matches(&self, input: &str) -> bool {
        match self {
            Self::Exact(exact) => exact == input,
            Self::Regex(regex) => regex.test(input),
        }
    }
}

#[derive(Clone)]
enum GlobMatcher {
    Exact(String),
    Glob { literal: String, regex: SafeRegex },
}

impl GlobMatcher {
    fn compile_simple(pattern: &str) -> Self {
        if !pattern.contains('*') {
            return Self::Exact(pattern.to_owned());
        }
        let mut src = String::from("^");
        for ch in pattern.chars() {
            if ch == '*' {
                src.push_str(ANY_CHARACTERS);
            } else {
                push_escaped_regex(&mut src, ch);
            }
        }
        src.push('$');
        Self::Glob {
            literal: pattern.to_owned(),
            regex: SafeRegex::compile(&src),
        }
    }

    fn compile_path(pattern: &str) -> Self {
        if !pattern.contains('*') && !pattern.contains('?') {
            return Self::Exact(pattern.to_owned());
        }
        Self::Glob {
            literal: pattern.to_owned(),
            regex: SafeRegex::compile(&hierarchical_glob_regex_source(pattern)),
        }
    }

    fn matches(&self, text: &str) -> bool {
        match self {
            Self::Exact(exact) => exact == text,
            Self::Glob { literal, regex } => literal == text || regex.test(text),
        }
    }
}

#[derive(Clone)]
struct ToolMatcher {
    rule_lower: String,
    r_parts: Option<Vec<String>>,
    whole_glob: GlobMatcher,
    wildcard_server_tool: Option<GlobMatcher>,
}

impl ToolMatcher {
    fn compile(rule_tool: &str) -> Self {
        let r = rule_tool.to_lowercase();
        let r_parts: Option<Vec<String>> = if r.starts_with("mcp__") {
            Some(r.split("__").map(str::to_owned).collect())
        } else {
            None
        };
        let whole_glob = GlobMatcher::compile_simple(&r);
        let wildcard_server_tool = r_parts.as_ref().and_then(|parts| {
            if parts.len() == 3 && parts[1] == "*" {
                Some(GlobMatcher::compile_simple(&parts[2]))
            } else {
                None
            }
        });
        Self {
            rule_lower: r,
            r_parts,
            whole_glob,
            wildcard_server_tool,
        }
    }

    fn matches(&self, event_tool: &str) -> bool {
        let e = event_tool.to_lowercase();
        if self.rule_lower == e {
            return true;
        }
        if let Some(r_parts) = &self.r_parts
            && e.starts_with("mcp__")
        {
            let e_parts: Vec<&str> = e.split("__").collect();
            if r_parts.len() == 2 && e_parts.len() >= 3 {
                return r_parts[1] == e_parts[1];
            }
            if r_parts.len() == 3 && e_parts.len() >= 3 {
                if r_parts[2] == "*" {
                    return r_parts[1] == e_parts[1];
                }
                if let Some(tool_glob) = &self.wildcard_server_tool {
                    return tool_glob.matches(e_parts[2]);
                }
            }
        }
        self.whole_glob.matches(&e)
    }
}

// ---------------------------------------------------------------------------
// Condition compilation
// ---------------------------------------------------------------------------

#[derive(Clone)]
enum ConditionCheck {
    Cwd(GlobMatcher),
    Branch(GlobMatcher),
    Env { name: String, expected: String },
    Remote(GlobMatcher),
    Actor(GlobMatcher),
    Role(GlobMatcher),
    Predicate(Result<PredicateNode, String>),
}

impl ConditionCheck {
    fn try_eval(&self, ctx: &EvaluationContext) -> Result<Evaluation<bool>, String> {
        match self {
            Self::Predicate(Err(msg)) => Err(msg.clone()),
            _ => Ok(self.eval(ctx)),
        }
    }

    fn eval(&self, ctx: &EvaluationContext) -> Evaluation<bool> {
        match self {
            Self::Cwd(matcher) => match &ctx.cwd {
                None => indeterminate_not_found("the context has no cwd"),
                Some(actual) => Evaluation::Definite(matcher.matches(actual)),
            },
            Self::Branch(matcher) => match &ctx.branch {
                None => indeterminate_not_found("the context has no branch"),
                Some(actual) => Evaluation::Definite(matcher.matches(actual)),
            },
            Self::Env { name, expected } => {
                let actual = ctx
                    .env
                    .as_ref()
                    .and_then(|env| env.get(name))
                    .and_then(|v| v.as_deref());
                match actual {
                    None => indeterminate_not_found(format!("the context has no env {name}")),
                    Some(val) => Evaluation::Definite(val == expected),
                }
            }
            Self::Remote(matcher) => match &ctx.remote {
                None => indeterminate_not_found("the context has no remote"),
                Some(raw) => {
                    let norm = normalise_remote(raw);
                    if norm.is_empty() {
                        indeterminate_not_found("the remote cannot be interpreted")
                    } else {
                        Evaluation::Definite(matcher.matches(&norm))
                    }
                }
            },
            Self::Actor(matcher) => match &ctx.actor {
                None => indeterminate_not_found("the context has no actor"),
                Some(actual) => Evaluation::Definite(matcher.matches(actual)),
            },
            Self::Role(matcher) => match &ctx.roles {
                None => indeterminate_not_found("the context has no roles"),
                Some(roles) => Evaluation::Definite(roles.iter().any(|r| matcher.matches(r))),
            },
            Self::Predicate(parsed) => match parsed {
                Ok(node) => evaluate_predicate_condition(node, ctx),
                Err(msg) => Evaluation::Indeterminate(IndeterminateReason {
                    code: IndeterminateCode::WrongType,
                    message: msg.clone(),
                }),
            },
        }
    }
}

fn indeterminate_not_found(message: impl Into<String>) -> Evaluation<bool> {
    Evaluation::Indeterminate(IndeterminateReason {
        code: IndeterminateCode::NotFound,
        message: message.into(),
    })
}

#[derive(Clone)]
struct CompiledConditions {
    checks: Vec<ConditionCheck>,
}

impl CompiledConditions {
    fn compile(when: &RuleCondition) -> Self {
        let mut checks = Vec::new();
        if let Some(cwd) = &when.cwd {
            checks.push(ConditionCheck::Cwd(GlobMatcher::compile_path(cwd)));
        }
        if let Some(branch) = &when.branch {
            checks.push(ConditionCheck::Branch(GlobMatcher::compile_path(branch)));
        }
        if let Some(env) = &when.env {
            for (name, expected) in env {
                checks.push(ConditionCheck::Env {
                    name: name.clone(),
                    expected: expected.clone(),
                });
            }
        }
        if let Some(remote) = &when.remote {
            checks.push(ConditionCheck::Remote(GlobMatcher::compile_path(
                &remote.to_lowercase(),
            )));
        }
        if let Some(actor) = &when.actor {
            checks.push(ConditionCheck::Actor(GlobMatcher::compile_path(actor)));
        }
        if let Some(role) = &when.role {
            checks.push(ConditionCheck::Role(GlobMatcher::compile_path(role)));
        }
        if let Some(pred_val) = &when.predicate {
            checks.push(ConditionCheck::Predicate(parse_predicate(pred_val)));
        }
        Self { checks }
    }

    fn validate_predicates(&self) -> Result<(), String> {
        for check in &self.checks {
            if let ConditionCheck::Predicate(Err(msg)) = check {
                return Err(msg.clone());
            }
        }
        Ok(())
    }

    fn try_eval(&self, ctx: &EvaluationContext) -> Result<Evaluation<bool>, String> {
        self.validate_predicates()?;
        let mut first_indeterminate: Option<IndeterminateReason> = None;
        for check in &self.checks {
            match check.try_eval(ctx)? {
                Evaluation::Definite(false) => return Ok(Evaluation::Definite(false)),
                Evaluation::Definite(true) => {}
                Evaluation::Indeterminate(reason) => {
                    if first_indeterminate.is_none() {
                        first_indeterminate = Some(reason);
                    }
                }
            }
        }
        Ok(match first_indeterminate {
            Some(reason) => Evaluation::Indeterminate(reason),
            None => Evaluation::Definite(true),
        })
    }

    fn eval(&self, ctx: &EvaluationContext) -> Evaluation<bool> {
        let mut first_indeterminate: Option<IndeterminateReason> = None;
        for check in &self.checks {
            match check.eval(ctx) {
                Evaluation::Definite(false) => return Evaluation::Definite(false),
                Evaluation::Definite(true) => {}
                Evaluation::Indeterminate(reason) => {
                    if first_indeterminate.is_none() {
                        first_indeterminate = Some(reason);
                    }
                }
            }
        }
        match first_indeterminate {
            Some(reason) => Evaluation::Indeterminate(reason),
            None => Evaluation::Definite(true),
        }
    }
}

struct CompiledRule {
    rule: Rule,
    rule_idx: Option<usize>,
    layer: usize,
    tool_matcher: OnceLock<ToolMatcher>,
    pattern_matcher: OnceLock<Option<PatternMatcher>>,
    conditions: OnceLock<Option<CompiledConditions>>,
}

impl CompiledRule {
    fn new(rule: Rule, rule_idx: Option<usize>, layer: usize) -> Self {
        Self {
            rule,
            rule_idx,
            layer,
            tool_matcher: OnceLock::new(),
            pattern_matcher: OnceLock::new(),
            conditions: OnceLock::new(),
        }
    }

    fn matches_tool(&self, tool_name: &str) -> bool {
        self.tool_matcher
            .get_or_init(|| ToolMatcher::compile(&self.rule.tool))
            .matches(tool_name)
    }

    fn matches_input(&self, input: &str) -> bool {
        let matcher = self
            .pattern_matcher
            .get_or_init(|| self.rule.pattern.as_deref().map(PatternMatcher::compile));
        match matcher {
            None => true,
            Some(m) => m.matches(input),
        }
    }

    fn try_eval_conditions(
        &self,
        ctx: &EvaluationContext,
    ) -> Result<Option<Evaluation<bool>>, String> {
        let compiled = self
            .conditions
            .get_or_init(|| self.rule.when.as_ref().map(CompiledConditions::compile));
        compiled.as_ref().map(|c| c.try_eval(ctx)).transpose()
    }

    fn eval_conditions(&self, ctx: &EvaluationContext) -> Option<Evaluation<bool>> {
        let compiled = self
            .conditions
            .get_or_init(|| self.rule.when.as_ref().map(CompiledConditions::compile));
        compiled.as_ref().map(|c| c.eval(ctx))
    }

    fn try_grants(
        &self,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> Result<bool, String> {
        if !self.matches_tool(tool_name) {
            return Ok(false);
        }
        if let Some(eval) = self.try_eval_conditions(ctx)?
            && eval != Evaluation::Definite(true)
        {
            return Ok(false);
        }
        Ok(self.matches_input(input))
    }

    fn grants(&self, tool_name: &str, input: &str, ctx: &EvaluationContext) -> bool {
        if !self.matches_tool(tool_name) {
            return false;
        }
        if let Some(eval) = self.eval_conditions(ctx)
            && eval != Evaluation::Definite(true)
        {
            return false;
        }
        self.matches_input(input)
    }
}

// ---------------------------------------------------------------------------
// Compiled policy & evaluation functions
// ---------------------------------------------------------------------------

struct CeilingGroup {
    index: usize,
    allow_indices: Vec<usize>,
}

/// Pre-compiled policy prepared for repeated synchronous evaluations.
pub struct CompiledPolicy {
    deny_rules: Vec<CompiledRule>,
    ask_rules: Vec<CompiledRule>,
    allow_rules: Vec<CompiledRule>,
    ceilings: Vec<CeilingGroup>,
    provenance: BTreeMap<usize, String>,
    fallback: PermissionDecision,
    max_depth: Option<u64>,
    non_delegable: Vec<CompiledRule>,
}

impl CompiledPolicy {
    /// Evaluates a single tool call and returns the decision.
    #[must_use]
    pub fn evaluate(
        &self,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> PermissionDecision {
        self.explain(tool_name, input, ctx).decision
    }

    /// Fallible variant of [`CompiledPolicy::evaluate`] returning an error on invalid predicates.
    ///
    /// # Errors
    ///
    /// Returns an error string when a matching rule carries an invalid or unsupported predicate.
    pub fn try_evaluate(
        &self,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> Result<PermissionDecision, String> {
        self.try_explain(tool_name, input, ctx).map(|e| e.decision)
    }

    /// Evaluates a tool call and returns both the decision and every per-command step.
    #[must_use]
    pub fn explain(&self, tool_name: &str, input: &str, ctx: &EvaluationContext) -> Explanation {
        let (decision, steps) = self.resolve(tool_name, input, ctx);
        let hidden = steps.iter().any(|s| s.hidden == Some(true));
        Explanation {
            decision,
            steps,
            hidden,
        }
    }

    /// Fallible variant of [`CompiledPolicy::explain`] returning an error on invalid predicates.
    ///
    /// # Errors
    ///
    /// Returns an error string when a matching rule carries an invalid or unsupported predicate.
    pub fn try_explain(
        &self,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> Result<Explanation, String> {
        let (decision, steps) = self.try_resolve(tool_name, input, ctx)?;
        let hidden = steps.iter().any(|s| s.hidden == Some(true));
        Ok(Explanation {
            decision,
            steps,
            hidden,
        })
    }

    /// Returns `true` when no `hidden: true` deny rule hides `tool_name` wholesale.
    #[must_use]
    pub fn is_visible(&self, tool_name: &str, ctx: &EvaluationContext) -> bool {
        !self.deny_rules.iter().any(|compiled| {
            if compiled.rule.hidden != Some(true) || compiled.rule.pattern.is_some() {
                return false;
            }
            if !compiled.matches_tool(tool_name) {
                return false;
            }
            !matches!(
                compiled.eval_conditions(ctx),
                Some(Evaluation::Definite(false))
            )
        })
    }

    /// Fallible variant of [`CompiledPolicy::is_visible`].
    ///
    /// # Errors
    ///
    /// Returns an error string when a matching hidden rule carries an invalid predicate.
    pub fn try_is_visible(&self, tool_name: &str, ctx: &EvaluationContext) -> Result<bool, String> {
        for compiled in &self.deny_rules {
            if compiled.rule.hidden != Some(true) || compiled.rule.pattern.is_some() {
                continue;
            }
            if !compiled.matches_tool(tool_name) {
                continue;
            }
            if !matches!(
                compiled.try_eval_conditions(ctx)?,
                Some(Evaluation::Definite(false))
            ) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn tier_rules(&self, tier: RuleTier) -> &[CompiledRule] {
        match tier {
            RuleTier::Deny => &self.deny_rules,
            RuleTier::Ask => &self.ask_rules,
            RuleTier::Allow => &self.allow_rules,
        }
    }

    fn try_within_ceilings(
        &self,
        candidate: &CompiledRule,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> Result<bool, String> {
        for ceiling in &self.ceilings {
            if ceiling.index >= candidate.layer {
                continue;
            }
            let mut granted = false;
            for &allow_idx in &ceiling.allow_indices {
                if self.allow_rules[allow_idx].try_grants(tool_name, input, ctx)? {
                    granted = true;
                    break;
                }
            }
            if !granted {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn within_ceilings(
        &self,
        candidate: &CompiledRule,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> bool {
        self.ceilings.iter().all(|ceiling| {
            ceiling.index >= candidate.layer
                || ceiling
                    .allow_indices
                    .iter()
                    .any(|&allow_idx| self.allow_rules[allow_idx].grants(tool_name, input, ctx))
        })
    }

    fn try_match_rules(
        &self,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> Result<Option<(RuleTier, &CompiledRule)>, String> {
        for tier in [RuleTier::Deny, RuleTier::Ask, RuleTier::Allow] {
            for compiled in self.tier_rules(tier) {
                if !compiled.matches_tool(tool_name) {
                    continue;
                }
                let cond = compiled.try_eval_conditions(ctx)?;
                if matches!(cond, Some(Evaluation::Definite(false))) {
                    continue;
                }
                if matches!(cond, Some(Evaluation::Indeterminate(_))) && tier == RuleTier::Allow {
                    continue;
                }
                if !compiled.matches_input(input) {
                    continue;
                }
                if tier == RuleTier::Allow
                    && !self.try_within_ceilings(compiled, tool_name, input, ctx)?
                {
                    continue;
                }
                return Ok(Some((tier, compiled)));
            }
        }
        Ok(None)
    }

    fn match_rules(
        &self,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> Option<(RuleTier, &CompiledRule)> {
        for tier in [RuleTier::Deny, RuleTier::Ask, RuleTier::Allow] {
            for compiled in self.tier_rules(tier) {
                if !compiled.matches_tool(tool_name) {
                    continue;
                }
                let cond = compiled.eval_conditions(ctx);
                if matches!(cond, Some(Evaluation::Definite(false))) {
                    continue;
                }
                if matches!(cond, Some(Evaluation::Indeterminate(_))) && tier == RuleTier::Allow {
                    continue;
                }
                if !compiled.matches_input(input) {
                    continue;
                }
                if tier == RuleTier::Allow && !self.within_ceilings(compiled, tool_name, input, ctx)
                {
                    continue;
                }
                return Some((tier, compiled));
            }
        }
        None
    }

    fn try_judge(
        &self,
        tool_name: &str,
        command: &str,
        ctx: &EvaluationContext,
    ) -> Result<DecisionStep, String> {
        if ctx.depth.unwrap_or(0) > 0
            && let Some(barred) = self
                .non_delegable
                .iter()
                .find(|c| c.matches_tool(tool_name) && c.matches_input(command))
        {
            return Ok(DecisionStep {
                command: command.to_owned(),
                decision: PermissionDecision::Deny,
                reason: StepReason::Delegation,
                rule: Some(barred.rule.clone()),
                layer: None,
                hidden: None,
                approvers: None,
            });
        }

        let Some((tier, compiled)) = self.try_match_rules(tool_name, command, ctx)? else {
            return Ok(DecisionStep {
                command: command.to_owned(),
                decision: self.fallback,
                reason: StepReason::Default,
                rule: None,
                layer: None,
                hidden: None,
                approvers: None,
            });
        };

        let layer = compiled
            .rule_idx
            .and_then(|idx| self.provenance.get(&idx))
            .cloned();
        let decision = tier_to_decision(tier);
        let hidden = (compiled.rule.hidden == Some(true)).then_some(true);
        let approvers = approvers_for(tier, &compiled.rule, ctx);

        Ok(DecisionStep {
            command: command.to_owned(),
            decision,
            reason: StepReason::Rule,
            rule: Some(compiled.rule.clone()),
            layer,
            hidden,
            approvers,
        })
    }

    fn judge(&self, tool_name: &str, command: &str, ctx: &EvaluationContext) -> DecisionStep {
        if ctx.depth.unwrap_or(0) > 0
            && let Some(barred) = self
                .non_delegable
                .iter()
                .find(|c| c.matches_tool(tool_name) && c.matches_input(command))
        {
            return DecisionStep {
                command: command.to_owned(),
                decision: PermissionDecision::Deny,
                reason: StepReason::Delegation,
                rule: Some(barred.rule.clone()),
                layer: None,
                hidden: None,
                approvers: None,
            };
        }

        let Some((tier, compiled)) = self.match_rules(tool_name, command, ctx) else {
            return DecisionStep {
                command: command.to_owned(),
                decision: self.fallback,
                reason: StepReason::Default,
                rule: None,
                layer: None,
                hidden: None,
                approvers: None,
            };
        };

        let layer = compiled
            .rule_idx
            .and_then(|idx| self.provenance.get(&idx))
            .cloned();
        let decision = tier_to_decision(tier);
        let hidden = (compiled.rule.hidden == Some(true)).then_some(true);
        let approvers = approvers_for(tier, &compiled.rule, ctx);

        DecisionStep {
            command: command.to_owned(),
            decision,
            reason: StepReason::Rule,
            rule: Some(compiled.rule.clone()),
            layer,
            hidden,
            approvers,
        }
    }

    fn try_resolve(
        &self,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> Result<(PermissionDecision, Vec<DecisionStep>), String> {
        if let Some(max_depth) = self.max_depth
            && ctx.depth.unwrap_or(0) > max_depth
        {
            return Ok((
                PermissionDecision::Deny,
                vec![DecisionStep {
                    command: input.to_owned(),
                    decision: PermissionDecision::Deny,
                    reason: StepReason::Delegation,
                    rule: None,
                    layer: None,
                    hidden: None,
                    approvers: None,
                }],
            ));
        }

        let whole = self.try_judge(tool_name, input, ctx)?;
        if !is_shell_tool(tool_name) {
            return Ok((whole.decision, vec![whole]));
        }

        let Some(commands) = split_shell_command(input) else {
            if whole.reason == StepReason::Rule && whole.decision == PermissionDecision::Allow {
                return Ok((
                    PermissionDecision::Ask,
                    vec![DecisionStep {
                        command: whole.command,
                        decision: PermissionDecision::Ask,
                        reason: StepReason::Unsplittable,
                        rule: whole.rule,
                        layer: whole.layer,
                        hidden: whole.hidden,
                        approvers: None,
                    }],
                ));
            }
            return Ok((whole.decision, vec![whole]));
        };

        let mut steps = Vec::with_capacity(commands.len());
        for cmd in &commands {
            steps.push(self.try_judge(tool_name, cmd, ctx)?);
        }
        if whole.reason == StepReason::Rule
            && matches!(
                whole.decision,
                PermissionDecision::Deny | PermissionDecision::Ask
            )
        {
            steps.push(whole.clone());
        }
        if steps.is_empty() {
            return Ok((whole.decision, vec![whole]));
        }
        let decision = strictest(steps.iter().map(|s| s.decision));
        Ok((decision, steps))
    }

    fn resolve(
        &self,
        tool_name: &str,
        input: &str,
        ctx: &EvaluationContext,
    ) -> (PermissionDecision, Vec<DecisionStep>) {
        if let Some(max_depth) = self.max_depth
            && ctx.depth.unwrap_or(0) > max_depth
        {
            return (
                PermissionDecision::Deny,
                vec![DecisionStep {
                    command: input.to_owned(),
                    decision: PermissionDecision::Deny,
                    reason: StepReason::Delegation,
                    rule: None,
                    layer: None,
                    hidden: None,
                    approvers: None,
                }],
            );
        }

        let whole = self.judge(tool_name, input, ctx);
        if !is_shell_tool(tool_name) {
            return (whole.decision, vec![whole]);
        }

        let Some(commands) = split_shell_command(input) else {
            if whole.reason == StepReason::Rule && whole.decision == PermissionDecision::Allow {
                return (
                    PermissionDecision::Ask,
                    vec![DecisionStep {
                        command: whole.command,
                        decision: PermissionDecision::Ask,
                        reason: StepReason::Unsplittable,
                        rule: whole.rule,
                        layer: whole.layer,
                        hidden: whole.hidden,
                        approvers: None,
                    }],
                );
            }
            return (whole.decision, vec![whole]);
        };

        let mut steps: Vec<DecisionStep> = commands
            .iter()
            .map(|cmd| self.judge(tool_name, cmd, ctx))
            .collect();
        if whole.reason == StepReason::Rule
            && matches!(
                whole.decision,
                PermissionDecision::Deny | PermissionDecision::Ask
            )
        {
            steps.push(whole.clone());
        }
        if steps.is_empty() {
            return (whole.decision, vec![whole]);
        }
        let decision = strictest(steps.iter().map(|s| s.decision));
        (decision, steps)
    }
}

/// Prepares a [`PermissionPolicy`] for repeated evaluation.
#[must_use]
pub fn compile(policy: &PermissionPolicy) -> CompiledPolicy {
    let mut layer_index = BTreeMap::new();
    for (idx, layer) in policy.layers.iter().enumerate() {
        layer_index.insert(layer.source.as_str(), idx);
    }

    let layer_of = |rule_idx: usize| -> usize {
        policy
            .provenance
            .get(&rule_idx)
            .and_then(|src| layer_index.get(src.as_str()).copied())
            .unwrap_or(policy.layers.len())
    };

    let build_tier = |target: RuleTier| -> Vec<CompiledRule> {
        let mut items: Vec<(usize, &Rule)> = policy
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| r.tier == target)
            .collect();
        items.sort_by_key(|(_, r)| usize::from(r.hidden != Some(true)));
        items
            .into_iter()
            .map(|(idx, r)| CompiledRule::new(r.clone(), Some(idx), layer_of(idx)))
            .collect()
    };

    let deny_rules = build_tier(RuleTier::Deny);
    let ask_rules = build_tier(RuleTier::Ask);
    let allow_rules = build_tier(RuleTier::Allow);

    let ceilings = policy
        .layers
        .iter()
        .enumerate()
        .filter_map(|(idx, layer)| {
            if !layer.ceiling {
                return None;
            }
            let allow_indices: Vec<usize> = allow_rules
                .iter()
                .enumerate()
                .filter_map(|(allow_i, compiled)| (compiled.layer == idx).then_some(allow_i))
                .collect();
            if allow_indices.is_empty() {
                None
            } else {
                Some(CeilingGroup {
                    index: idx,
                    allow_indices,
                })
            }
        })
        .collect();

    let non_delegable = policy
        .delegation
        .as_ref()
        .map(|d| {
            d.non_delegable
                .iter()
                .cloned()
                .map(|r| CompiledRule::new(r, None, 0))
                .collect()
        })
        .unwrap_or_default();

    CompiledPolicy {
        deny_rules,
        ask_rules,
        allow_rules,
        ceilings,
        provenance: policy.provenance.clone(),
        fallback: default_decision(map_mode(policy.default_mode)),
        max_depth: policy.delegation.as_ref().and_then(|d| d.max_depth),
        non_delegable,
    }
}

/// Prepares a [`PermissionPolicy`] for repeated fallible evaluation, rejecting invalid rule
/// predicates eagerly.
///
/// # Errors
///
/// Returns an error string when any rule contains an invalid or unsupported predicate AST.
pub fn try_compile(policy: &PermissionPolicy) -> Result<CompiledPolicy, String> {
    for rule in &policy.rules {
        if let Some(when) = &rule.when
            && let Some(pred) = &when.predicate
        {
            parse_predicate(pred)?;
        }
    }
    Ok(compile(policy))
}

/// Evaluates a single tool call against `policy` and returns its decision.
#[must_use]
pub fn evaluate(
    policy: &PermissionPolicy,
    tool_name: &str,
    input: &str,
    ctx: &EvaluationContext,
) -> PermissionDecision {
    compile(policy).evaluate(tool_name, input, ctx)
}

/// Fallible variant of [`evaluate`] returning an error on invalid or unsupported predicates.
///
/// # Errors
///
/// Returns an error string when compilation or evaluation hits an invalid or unsupported predicate.
pub fn try_evaluate(
    policy: &PermissionPolicy,
    tool_name: &str,
    input: &str,
    ctx: &EvaluationContext,
) -> Result<PermissionDecision, String> {
    try_compile(policy)?.try_evaluate(tool_name, input, ctx)
}

/// Evaluates a single tool call against `policy` with per-command step diagnostics.
#[must_use]
pub fn explain(
    policy: &PermissionPolicy,
    tool_name: &str,
    input: &str,
    ctx: &EvaluationContext,
) -> Explanation {
    compile(policy).explain(tool_name, input, ctx)
}

/// Fallible variant of [`explain`] returning an error on invalid or unsupported predicates.
///
/// # Errors
///
/// Returns an error string when compilation or evaluation hits an invalid or unsupported predicate.
pub fn try_explain(
    policy: &PermissionPolicy,
    tool_name: &str,
    input: &str,
    ctx: &EvaluationContext,
) -> Result<Explanation, String> {
    try_compile(policy)?.try_explain(tool_name, input, ctx)
}

/// Builds evaluator delegation limits from canonical [`Delegation`] blocks.
#[must_use]
pub fn delegation_limits(blocks: &[Option<&Delegation>]) -> Option<DelegationLimits> {
    let mut max_depth: Option<u64> = None;
    let mut non_delegable: Vec<Rule> = Vec::new();
    for block in blocks.iter().flatten() {
        if let Some(d) = block.max_depth {
            max_depth = Some(max_depth.map_or(d, |cur| cur.min(d)));
        }
        if let Some(list) = &block.non_delegable {
            for rule in list {
                non_delegable.push(normalise_string_rule(rule, RuleTier::Deny));
            }
        }
    }
    if max_depth.is_none() && non_delegable.is_empty() {
        None
    } else {
        Some(DelegationLimits {
            max_depth,
            non_delegable,
        })
    }
}

/// Returns `"allow"` or `"deny"` depending on whether an agent at `depth` may spawn a child.
#[must_use]
pub fn check_spawn(policy: &PermissionPolicy, depth: u64) -> PermissionDecision {
    match policy.delegation.as_ref().and_then(|d| d.max_depth) {
        Some(max_depth) if depth.saturating_add(1) > max_depth => PermissionDecision::Deny,
        _ => PermissionDecision::Allow,
    }
}

/// Returns `true` when `tool_name` is visible (not hidden by a bare `hidden: true` deny rule).
#[must_use]
pub fn is_tool_visible(
    policy: &PermissionPolicy,
    tool_name: &str,
    ctx: &EvaluationContext,
) -> bool {
    compile(policy).is_visible(tool_name, ctx)
}

/// Filters `tool_names` keeping only visible tools in their original order.
#[must_use]
pub fn visible_tools(
    policy: &PermissionPolicy,
    tool_names: &[String],
    ctx: &EvaluationContext,
) -> Vec<String> {
    let compiled = compile(policy);
    tool_names
        .iter()
        .filter(|name| compiled.is_visible(name, ctx))
        .cloned()
        .collect()
}

fn approvers_for(tier: RuleTier, rule: &Rule, ctx: &EvaluationContext) -> Option<Approvers> {
    if tier != RuleTier::Ask {
        return None;
    }
    let named = rule.approvers.as_ref()?;
    let requester = ctx.actor.as_deref();
    Some(Approvers {
        roles: named.roles.clone().unwrap_or_default(),
        actors: named
            .actors
            .as_ref()
            .map(|list| {
                list.iter()
                    .filter(|a| Some(a.as_str()) != requester)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default(),
        timeout_seconds: named.timeout_seconds,
    })
}

const fn tier_to_decision(tier: RuleTier) -> PermissionDecision {
    match tier {
        RuleTier::Deny => PermissionDecision::Deny,
        RuleTier::Ask => PermissionDecision::Ask,
        RuleTier::Allow => PermissionDecision::Allow,
    }
}

fn is_shell_tool(tool_name: &str) -> bool {
    tool_name.eq_ignore_ascii_case("bash")
}

fn strictest(decisions: impl Iterator<Item = PermissionDecision>) -> PermissionDecision {
    let mut best = PermissionDecision::Allow;
    for d in decisions {
        match d {
            PermissionDecision::Deny => return PermissionDecision::Deny,
            PermissionDecision::Ask => best = PermissionDecision::Ask,
            PermissionDecision::Allow => {}
        }
    }
    best
}

const fn default_decision(mode: EvalMode) -> PermissionDecision {
    match mode {
        EvalMode::Autonomous => PermissionDecision::Allow,
        EvalMode::Readonly => PermissionDecision::Deny,
        EvalMode::Restricted | EvalMode::Standard => PermissionDecision::Ask,
    }
}

// ---------------------------------------------------------------------------
// Escape helpers (Claude Code compatible)
// ---------------------------------------------------------------------------

fn find_first_unescaped(s: &str, target: char) -> Option<usize> {
    let bytes = s.as_bytes();
    let target_b = target as u8;
    for (i, &b) in bytes.iter().enumerate() {
        if b == target_b {
            let mut bs = 0usize;
            let mut j = i;
            while j > 0 {
                j -= 1;
                if bytes[j] == b'\\' {
                    bs += 1;
                } else {
                    break;
                }
            }
            if bs.is_multiple_of(2) {
                return Some(i);
            }
        }
    }
    None
}

fn find_last_unescaped(s: &str, target: char) -> Option<usize> {
    let bytes = s.as_bytes();
    let target_b = target as u8;
    let mut i = bytes.len();
    while i > 0 {
        i -= 1;
        if bytes[i] == target_b {
            let mut bs = 0usize;
            let mut j = i;
            while j > 0 {
                j -= 1;
                if bytes[j] == b'\\' {
                    bs += 1;
                } else {
                    break;
                }
            }
            if bs.is_multiple_of(2) {
                return Some(i);
            }
        }
    }
    None
}

fn has_unescaped_wildcard(pattern: &str) -> bool {
    if pattern.ends_with(":*") {
        return false;
    }
    let bytes = pattern.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b == b'*' {
            let mut bs = 0usize;
            let mut j = i;
            while j > 0 {
                j -= 1;
                if bytes[j] == b'\\' {
                    bs += 1;
                } else {
                    break;
                }
            }
            if bs.is_multiple_of(2) {
                return true;
            }
        }
    }
    false
}

fn unescape_content(content: &str) -> String {
    content
        .replace("\\(", "(")
        .replace("\\)", ")")
        .replace("\\*", "*")
        .replace("\\\\", "\\")
}

// ---------------------------------------------------------------------------
// Rule formatting, collection, mode mapping & deduplication
// ---------------------------------------------------------------------------

/// Converts a structured [`Rule`] back to Claude Code `"Tool(pattern)"` or `"Tool"` syntax.
#[must_use]
pub fn rule_to_string(rule: &Rule) -> String {
    match &rule.pattern {
        None => rule.tool.clone(),
        Some(pattern) => format!("{}({pattern})", rule.tool),
    }
}

/// Formats what decided one [`DecisionStep`] (`"Bash(git:*) [allow] from ..."` or `"the default mode"`).
#[must_use]
pub fn step_source(step: &DecisionStep) -> String {
    let Some(rule) = &step.rule else {
        return "the default mode".to_owned();
    };
    let tier = match rule.tier {
        RuleTier::Allow => "allow",
        RuleTier::Deny => "deny",
        RuleTier::Ask => "ask",
    };
    match &step.layer {
        Some(layer) => format!("{} [{tier}] from {layer}", rule_to_string(rule)),
        None => format!("{} [{tier}]", rule_to_string(rule)),
    }
}

/// Collects rules from `permissions.{deny,ask,allow}`, `rules[]`, and `roles{}` in canonical order.
#[must_use]
pub fn collect_rules(policy: &AgentPermissionPolicy) -> Vec<Rule> {
    let mut result = Vec::new();
    if let Some(perms) = &policy.permissions {
        if let Some(deny) = &perms.deny {
            result.extend(
                deny.iter()
                    .map(|r| normalise_string_rule(r, RuleTier::Deny)),
            );
        }
        if let Some(ask) = &perms.ask {
            result.extend(ask.iter().map(|r| normalise_string_rule(r, RuleTier::Ask)));
        }
        if let Some(allow) = &perms.allow {
            result.extend(
                allow
                    .iter()
                    .map(|r| normalise_string_rule(r, RuleTier::Allow)),
            );
        }
    }
    if let Some(rules) = &policy.rules {
        result.extend(rules.iter().cloned());
    }
    if let Some(roles) = &policy.roles {
        for (role, tiers) in roles {
            for (tier, entries) in [
                (RuleTier::Deny, tiers.deny.as_deref()),
                (RuleTier::Ask, tiers.ask.as_deref()),
                (RuleTier::Allow, tiers.allow.as_deref()),
            ] {
                if let Some(list) = entries {
                    for rule in list {
                        let mut normalised = normalise_string_rule(rule, tier);
                        normalised.when = Some(RuleCondition {
                            role: Some(role.to_owned()),
                            ..RuleCondition::default()
                        });
                        result.push(normalised);
                    }
                }
            }
        }
    }
    result
}

const fn mode_restrictiveness(mode: PermissionMode) -> u8 {
    match mode {
        PermissionMode::Readonly | PermissionMode::DontAsk => 4,
        PermissionMode::Restricted | PermissionMode::Plan => 3,
        PermissionMode::Standard
        | PermissionMode::AcceptEdits
        | PermissionMode::Default
        | PermissionMode::Auto => 2,
        PermissionMode::Autonomous | PermissionMode::BypassPermissions => 1,
    }
}

const fn eval_mode_restrictiveness(mode: EvalMode) -> u8 {
    match mode {
        EvalMode::Readonly => 4,
        EvalMode::Restricted => 3,
        EvalMode::Standard => 2,
        EvalMode::Autonomous => 1,
    }
}

const fn eval_mode_to_schema(mode: EvalMode) -> PermissionMode {
    match mode {
        EvalMode::Autonomous => PermissionMode::Autonomous,
        EvalMode::Standard => PermissionMode::Standard,
        EvalMode::Restricted => PermissionMode::Restricted,
        EvalMode::Readonly => PermissionMode::Readonly,
    }
}

const fn tier_rank(tier: RuleTier) -> u8 {
    match tier {
        RuleTier::Deny => 3,
        RuleTier::Ask => 2,
        RuleTier::Allow => 1,
    }
}

/// Maps any schema [`PermissionMode`] to a normalised [`EvalMode`].
#[must_use]
pub const fn map_mode(mode: PermissionMode) -> EvalMode {
    match mode {
        PermissionMode::Autonomous | PermissionMode::BypassPermissions => EvalMode::Autonomous,
        PermissionMode::Restricted | PermissionMode::Plan => EvalMode::Restricted,
        PermissionMode::Readonly | PermissionMode::DontAsk => EvalMode::Readonly,
        PermissionMode::Standard
        | PermissionMode::AcceptEdits
        | PermissionMode::Default
        | PermissionMode::Auto => EvalMode::Standard,
    }
}

/// Returns the more restrictive of two optional [`PermissionMode`] values.
#[must_use]
pub const fn most_restrictive_mode(
    a: Option<PermissionMode>,
    b: Option<PermissionMode>,
) -> Option<PermissionMode> {
    match (a, b) {
        (None, rhs) => rhs,
        (lhs, None) => lhs,
        (Some(lhs), Some(rhs)) => {
            if mode_restrictiveness(rhs) > mode_restrictiveness(lhs) {
                Some(rhs)
            } else {
                Some(lhs)
            }
        }
    }
}

/// Computes the canonical identity key of a [`Rule`] (tool, pattern, sorted `when`, `hidden`).
#[must_use]
pub fn rule_key(rule: &Rule) -> String {
    let mut when_entries: Vec<(&str, Value)> = Vec::new();
    if let Some(when) = &rule.when {
        if let Some(cwd) = &when.cwd {
            when_entries.push(("cwd", Value::String(cwd.clone())));
        }
        if let Some(branch) = &when.branch {
            when_entries.push(("branch", Value::String(branch.clone())));
        }
        if let Some(env) = &when.env {
            let map: serde_json::Map<String, Value> = env
                .iter()
                .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                .collect();
            when_entries.push(("env", Value::Object(map)));
        }
        if let Some(actor) = &when.actor {
            when_entries.push(("actor", Value::String(actor.clone())));
        }
        if let Some(role) = &when.role {
            when_entries.push(("role", Value::String(role.clone())));
        }
        if let Some(remote) = &when.remote {
            when_entries.push(("remote", Value::String(remote.clone())));
        }
        if let Some(predicate) = &when.predicate {
            when_entries.push(("predicate", predicate.clone()));
        }
        when_entries.sort_by(|a, b| a.0.cmp(b.0));
    }

    let when_json: Vec<Value> = when_entries
        .into_iter()
        .map(|(k, v)| Value::Array(vec![Value::String(k.to_owned()), v]))
        .collect();

    let key_array = Value::Array(vec![
        Value::String(rule.tool.clone()),
        Value::String(rule.pattern.clone().unwrap_or_default()),
        Value::Array(when_json),
        Value::Bool(rule.hidden == Some(true)),
    ]);

    serde_json::to_string(&key_array).unwrap_or_default()
}

/// Deduplicates `rules` preserving insertion order, replacing existing entries with stricter tiers.
#[must_use]
pub fn deduplicate_rules(rules: &[Rule]) -> Vec<Rule> {
    let mut index_by_key: BTreeMap<String, usize> = BTreeMap::new();
    let mut out: Vec<Rule> = Vec::new();
    for rule in rules {
        let key = rule_key(rule);
        if let Some(&idx) = index_by_key.get(&key) {
            if tier_rank(rule.tier) > tier_rank(out[idx].tier) {
                out[idx] = rule.clone();
            }
        } else {
            index_by_key.insert(key, out.len());
            out.push(rule.clone());
        }
    }
    out
}

fn deduplicate_rules_with_provenance(
    rules: Vec<(Rule, String)>,
) -> (Vec<Rule>, BTreeMap<usize, String>) {
    let mut index_by_key: BTreeMap<String, usize> = BTreeMap::new();
    let mut out_rules: Vec<Rule> = Vec::new();
    let mut provenance: BTreeMap<usize, String> = BTreeMap::new();

    for (rule, source) in rules {
        let key = rule_key(&rule);
        if let Some(&idx) = index_by_key.get(&key) {
            if tier_rank(rule.tier) > tier_rank(out_rules[idx].tier) {
                out_rules[idx] = rule;
                provenance.insert(idx, source);
            }
        } else {
            let idx = out_rules.len();
            index_by_key.insert(key, idx);
            out_rules.push(rule);
            provenance.insert(idx, source);
        }
    }
    (out_rules, provenance)
}

/// Merges outermost-first [`PolicyLayerInput`] items into one [`PermissionPolicy`] with
/// provenance and ceiling enforcement.
#[must_use]
pub fn merge_layer_policies(layers: &[PolicyLayerInput]) -> PermissionPolicy {
    if layers.is_empty() {
        return PermissionPolicy::default();
    }

    let mut mode = EvalMode::Standard;
    let mut ceiling_above = false;
    let mut all_rules: Vec<(Rule, String)> = Vec::new();

    for layer in layers {
        if let Some(raw_mode) = layer.policy.default_mode {
            let layer_mode = map_mode(raw_mode);
            mode = if ceiling_above {
                if eval_mode_restrictiveness(layer_mode) > eval_mode_restrictiveness(mode) {
                    layer_mode
                } else {
                    mode
                }
            } else {
                layer_mode
            };
        }
        for rule in collect_rules(&layer.policy) {
            all_rules.push((rule, layer.source.clone()));
        }
        if layer.ceiling == Some(true) || layer.policy.ceiling == Some(true) {
            ceiling_above = true;
        }
    }

    let (rules, provenance) = deduplicate_rules_with_provenance(all_rules);
    let delegation_refs: Vec<Option<&Delegation>> = layers
        .iter()
        .map(|l| l.policy.delegation.as_ref())
        .collect();
    let delegation = delegation_limits(&delegation_refs);
    let has_ceiling = layers
        .iter()
        .any(|l| l.ceiling == Some(true) || l.policy.ceiling == Some(true));
    let layer_refs = if has_ceiling {
        layers
            .iter()
            .map(|l| PolicyLayerRef {
                source: l.source.clone(),
                ceiling: l.ceiling == Some(true) || l.policy.ceiling == Some(true),
            })
            .collect()
    } else {
        Vec::new()
    };

    PermissionPolicy {
        default_mode: eval_mode_to_schema(mode),
        rules,
        provenance,
        layers: layer_refs,
        delegation,
    }
}
