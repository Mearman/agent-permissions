//! Typed synchronization error types matching `src/sync-error.ts` and `src/sync.ts`.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Machine-readable reason [`SyncRefusedError`] aborted before writing files.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SyncRefusalReason {
    /// The file exists and cannot be read (a permission error, a directory, an I/O error).
    Unreadable,
    /// The file's bytes are not valid UTF-8, so rewriting them would change bytes sync does not own.
    NotUtf8,
    /// The file is not valid for its agent, for example malformed JSON or comments in strict JSON.
    InvalidFormat,
    /// A path sync would edit occurs more than once in the file.
    DuplicateKey,
    /// The file's top level is not an object (or a mapping, for YAML).
    NotAnObject,
    /// A value the agent's codec models could not be decoded.
    Undecodable,
    /// The file changed after sync read it.
    Changed,
    /// The path is a symbolic link to a file that does not exist.
    DanglingLink,
    /// The file belongs to another user and its ownership cannot be kept.
    Owner,
}

impl SyncRefusalReason {
    /// Canonical kebab-case identifier matching TS `SyncRefusalReason`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unreadable => "unreadable",
            Self::NotUtf8 => "not-utf8",
            Self::InvalidFormat => "invalid-format",
            Self::DuplicateKey => "duplicate-key",
            Self::NotAnObject => "not-an-object",
            Self::Undecodable => "undecodable",
            Self::Changed => "changed",
            Self::DanglingLink => "dangling-link",
            Self::Owner => "owner",
        }
    }
}

impl fmt::Display for SyncRefusalReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Refusal raised when sync refuses to read or write a named file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncRefusedError {
    /// The file the refusal is about.
    pub path: String,
    /// Why it was refused.
    pub reason: SyncRefusalReason,
    /// Diagnostic explanation matching TS constructor `detail`.
    pub detail: String,
    /// Optional underlying error message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause_message: Option<String>,
}

impl SyncRefusedError {
    /// Constructs a [`SyncRefusedError`] for `path`, `reason`, and `detail`.
    #[must_use]
    pub fn new(
        path: impl Into<String>,
        reason: SyncRefusalReason,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            path: path.into(),
            reason,
            detail: detail.into(),
            cause_message: None,
        }
    }

    /// Attaches an underlying cause message.
    #[must_use]
    pub fn with_cause(mut self, cause: impl Into<String>) -> Self {
        self.cause_message = Some(cause.into());
        self
    }

    /// Error class name matching TS `SyncRefusedError`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        "SyncRefusedError"
    }
}

impl fmt::Display for SyncRefusedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.detail)
    }
}

impl std::error::Error for SyncRefusedError {}

/// Error raised when writing the planned files stops partway through.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncWriteError {
    /// Files that were replaced before the failure occurred.
    pub written: Vec<String>,
    /// Remaining target files (the failed one first).
    pub not_written: Vec<String>,
    /// Underlying failure reason.
    pub cause_message: String,
}

impl SyncWriteError {
    /// Constructs a [`SyncWriteError`] matching TS `SyncWriteError(cause, written, notWritten)`.
    #[must_use]
    pub fn new(
        cause_message: impl Into<String>,
        written: Vec<String>,
        not_written: Vec<String>,
    ) -> Self {
        Self {
            written,
            not_written,
            cause_message: cause_message.into(),
        }
    }

    /// Error class name matching TS `SyncWriteError`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        "SyncWriteError"
    }
}

impl fmt::Display for SyncWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let written_str = if self.written.is_empty() {
            "none".to_owned()
        } else {
            self.written.join(", ")
        };
        let not_written_str = self.not_written.join(", ");
        write!(
            f,
            "{}. Written: {written_str}. Not written: {not_written_str}.",
            self.cause_message
        )
    }
}

impl std::error::Error for SyncWriteError {}
