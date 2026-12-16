//! Unified CLI frontend for `agent-permissions` (`convert`, `validate`, `check`, `replay`,
//! `suggest`, `confine`, `sync`, `mcp`).

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![deny(missing_docs)]

pub mod cli;

pub use cli::{CliIo, run_cli};
