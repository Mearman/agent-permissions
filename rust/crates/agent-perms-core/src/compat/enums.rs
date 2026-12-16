//! Agent-specific enum definitions shared across codecs and schema validators.

use serde::{Deserialize, Serialize};

/// Permission tier actions shared across Claude Code, OpenCode, and the canonical schema.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PermissionBehavior {
    /// Auto-approve matching calls.
    Allow,
    /// Unconditionally block matching calls.
    Deny,
    /// Prompt interactively for matching calls.
    Ask,
}

impl PermissionBehavior {
    /// Wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
            Self::Ask => "ask",
        }
    }
}

/// Tool names that appear in OpenCode's `AgentConfig.permission` block.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OpenCodePermissionTool {
    /// Shell execution tool (`bash`).
    Bash,
    /// Doom-loop guard (`doom_loop`).
    DoomLoop,
    /// File editing tool (`edit`).
    Edit,
    /// External directory access (`external_directory`).
    ExternalDirectory,
    /// File glob tool (`glob`).
    Glob,
    /// Content search tool (`grep`).
    Grep,
    /// Directory listing tool (`list`).
    List,
    /// Language server integration (`lsp`).
    Lsp,
    /// User clarification prompt (`question`).
    Question,
    /// File read tool (`read`).
    Read,
    /// Agent skill invocation (`skill`).
    Skill,
    /// Subagent spawning (`task`).
    Task,
    /// Todo write tool (`todowrite`).
    Todowrite,
    /// HTTP fetch tool (`webfetch`).
    Webfetch,
    /// Web search tool (`websearch`).
    Websearch,
}

/// Claude Code permission mode values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClaudeCodePermissionMode {
    /// Auto-accept edits mode (`acceptEdits`).
    #[serde(rename = "acceptEdits")]
    AcceptEdits,
    /// Auto permission mode (`auto`).
    #[serde(rename = "auto")]
    Auto,
    /// Bypass permissions mode (`bypassPermissions`).
    #[serde(rename = "bypassPermissions")]
    BypassPermissions,
    /// Default prompt mode (`default`).
    #[serde(rename = "default")]
    Default,
    /// Deny on unknown/unmatched mode (`dontAsk`).
    #[serde(rename = "dontAsk")]
    DontAsk,
    /// Planning-only mode (`plan`).
    #[serde(rename = "plan")]
    Plan,
}

impl ClaudeCodePermissionMode {
    /// Wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AcceptEdits => "acceptEdits",
            Self::Auto => "auto",
            Self::BypassPermissions => "bypassPermissions",
            Self::Default => "default",
            Self::DontAsk => "dontAsk",
            Self::Plan => "plan",
        }
    }
}

/// Codex approval policy values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CodexApprovalMode {
    /// Never prompt automatically (`never`).
    Never,
    /// Prompt on command failure (`on-failure`).
    OnFailure,
    /// Prompt when explicitly requested (`on-request`).
    OnRequest,
    /// Prompt for untrusted actions (`untrusted`).
    Untrusted,
}

impl CodexApprovalMode {
    /// Wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::OnFailure => "on-failure",
            Self::OnRequest => "on-request",
            Self::Untrusted => "untrusted",
        }
    }
}

/// Codex OS-level sandbox mode values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CodexSandboxMode {
    /// Full unrestricted host access (`danger-full-access`).
    DangerFullAccess,
    /// Read-only filesystem sandbox (`read-only`).
    ReadOnly,
    /// Workspace-write filesystem sandbox (`workspace-write`).
    WorkspaceWrite,
}

impl CodexSandboxMode {
    /// Wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DangerFullAccess => "danger-full-access",
            Self::ReadOnly => "read-only",
            Self::WorkspaceWrite => "workspace-write",
        }
    }
}

/// Codex filesystem access levels (`none` is read as a legacy alias of `deny`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodexFilesystemAccess {
    /// Read access (`read`).
    Read,
    /// Write access (`write`).
    Write,
    /// Access denied (`deny`).
    Deny,
    /// Legacy alias for `deny` (`none`).
    None,
}

/// Codex network domain access levels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CodexDomainAccess {
    /// Allow outbound connections (`allow`).
    Allow,
    /// Block outbound connections (`deny`).
    Deny,
}

impl CodexDomainAccess {
    /// Wire string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Deny => "deny",
        }
    }
}
