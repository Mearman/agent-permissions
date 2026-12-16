//! Fail-closed error reporting when a target agent cannot enforce a canonical rule or setting.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::evaluate::rule_to_string;
use crate::schema::Rule;

/// One rule a codec refused to convert, together with why the target cannot enforce it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsupportedRule {
    /// Canonical rule that could not be lowered without weakening the policy.
    pub rule: Rule,
    /// Explanation of why the target format cannot enforce `rule`.
    pub reason: String,
}

/// One policy-wide setting a codec refused to convert, together with why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsupportedSetting {
    /// Canonical setting key (e.g., `"defaultMode"`).
    pub setting: String,
    /// Canonical setting value that lacks a faithful target representation.
    pub value: String,
    /// Explanation of why the target format cannot enforce this setting.
    pub reason: String,
}

/// Error raised when a target agent cannot enforce one or more restrictive rules or settings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsupportedCapabilityError {
    /// Identifier of the target agent whose native format rejected the policy.
    pub agent: String,
    /// Refused rules in traversal order.
    pub unsupported: Vec<UnsupportedRule>,
    /// Refused policy-wide settings.
    pub settings: Vec<UnsupportedSetting>,
    /// Human-readable error summary matching conformance error messages.
    pub message: String,
}

impl UnsupportedCapabilityError {
    /// Constructs an [`UnsupportedCapabilityError`] with formatted diagnostic details.
    #[must_use]
    pub fn new(
        agent: impl Into<String>,
        unsupported: Vec<UnsupportedRule>,
        settings: Vec<UnsupportedSetting>,
    ) -> Self {
        let agent = agent.into();
        let mut lines = Vec::with_capacity(settings.len() + unsupported.len());
        for s in &settings {
            lines.push(format!("  {}: {}: {}", s.setting, s.value, s.reason));
        }
        for u in &unsupported {
            let tier = match u.rule.tier {
                crate::schema::RuleTier::Allow => "allow",
                crate::schema::RuleTier::Deny => "deny",
                crate::schema::RuleTier::Ask => "ask",
            };
            lines.push(format!(
                "  {} [{tier}]: {}",
                rule_to_string(&u.rule),
                u.reason
            ));
        }

        let mut counts = Vec::new();
        if !unsupported.is_empty() {
            counts.push(format!("{} rule(s)", unsupported.len()));
        }
        if !settings.is_empty() {
            counts.push(format!("{} setting(s)", settings.len()));
        }

        let message = format!(
            "{agent} cannot enforce {} in this policy, and converting them would weaken it:\n{}",
            counts.join(" and "),
            lines.join("\n")
        );

        Self {
            agent,
            unsupported,
            settings,
            message,
        }
    }
}

impl fmt::Display for UnsupportedCapabilityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for UnsupportedCapabilityError {}
