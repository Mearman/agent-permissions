//! Standalone `agent-perms-mcp` binary entrypoint.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![deny(missing_docs)]

use std::io::Write;
use std::process::ExitCode;

use agent_perms_mcp::{McpServerOptions, start_mcp_server};

fn main() -> ExitCode {
    let mut permission_prompt = false;
    for arg in std::env::args().skip(1) {
        if arg == "--permission-prompt" {
            permission_prompt = true;
        } else {
            let _ = writeln!(std::io::stderr(), "unknown option: {arg}");
            return ExitCode::from(1);
        }
    }

    if let Err(err) = start_mcp_server(&McpServerOptions { permission_prompt }) {
        let _ = writeln!(std::io::stderr(), "fatal: {err}");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
