//! Bidirectional native agent compatibility codecs and shared enum definitions.

pub mod codecs;
pub mod enums;
pub mod unsupported;

pub use codecs::{
    AgentId, CODEX_EXECPOLICY_RULES_PATH, CodecError, CodexEncoding, KIRO_TOOL_NAMES,
    OMP_APPROVAL_MODES, OPENCODE_NATIVE_KEYS, claude_code_decode, claude_code_encode, codex_decode,
    codex_encode, crush_decode, crush_encode, decode_for_agent, encode_codex, encode_for_agent,
    kiro_decode, kiro_encode, modelled_paths, omp_decode, omp_encode, omp_parse, opencode_decode,
    opencode_encode,
};
pub use enums::{
    ClaudeCodePermissionMode, CodexApprovalMode, CodexDomainAccess, CodexFilesystemAccess,
    CodexSandboxMode, OpenCodePermissionTool, PermissionBehavior,
};
pub use unsupported::{UnsupportedCapabilityError, UnsupportedRule, UnsupportedSetting};
