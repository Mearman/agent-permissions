//! Pure-Rust maintenance task runner for `ExaDev/agent-permissions`.

#![forbid(unsafe_code)]
#![deny(missing_docs)]

mod ci_guards;
mod hygiene;
mod npm;
mod schema;

use std::env;
use std::process::ExitCode;

fn print_usage() {
    eprintln!(
        "usage: cargo run --manifest-path rust/Cargo.toml -p xtask -- <command>\n\
         \n\
         commands:\n\
           schema [--check]   Emit or verify committed agent-permissions.schema.json\n\
           npm build          Build isomorphic npm package at dist/npm/agent-perms/\n\
           hygiene            Verify zero disallowed non-Rust source/script files exist\n\
           ci-guards          Verify SHA-pinned CI workflows, required-checks, and workspace TOMLs"
    );
}

fn dispatch() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        print_usage();
        return Err("missing xtask subcommand".to_owned());
    };
    match cmd.as_str() {
        "schema" => schema::run(rest),
        "npm" => npm::run(rest),
        "hygiene" => hygiene::run(rest),
        "ci-guards" => ci_guards::run(rest),
        "--help" | "-h" | "help" => {
            print_usage();
            Ok(())
        }
        other => {
            print_usage();
            Err(format!("unknown xtask subcommand: {other}"))
        }
    }
}

fn main() -> ExitCode {
    match dispatch() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("xtask error: {err}");
            ExitCode::FAILURE
        }
    }
}
