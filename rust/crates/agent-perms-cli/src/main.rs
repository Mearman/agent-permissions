//! Standalone `agent-perms` CLI binary entrypoint.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![deny(missing_docs)]

use std::collections::BTreeMap;
use std::io::Write;
use std::process::ExitCode;

use agent_perms_cli::{CliIo, run_cli};

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "fatal: {err}");
            return ExitCode::from(1);
        }
    };
    let env: BTreeMap<String, String> = std::env::vars().collect();
    let mut stdin = std::io::BufReader::new(std::io::stdin());
    let mut stdout = std::io::stdout();
    let mut stderr = std::io::stderr();
    let mut io = CliIo {
        cwd,
        env,
        stdin: &mut stdin,
        stdout: &mut stdout,
        stderr: &mut stderr,
    };
    let code = run_cli(&argv, &mut io);
    let byte = u8::try_from(code).unwrap_or(1);
    ExitCode::from(byte)
}
