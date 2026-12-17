//! `schema` validates and emits `agent-permissions.schema.json` from `agent-perms-core`, and
//! `schema --check` verifies the committed schema, `.agents/permissions.json`, `spec/examples/*`,
//! and `README.md` canonical URL alignment.

use std::fs;
use std::path::{Path, PathBuf};

use agent_perms_core::CANONICAL_SCHEMA_URL;
use agent_perms_core::schema::{PolicyValidation, json_schema_text, validate_policy};
use serde_json::Value;

const USAGE: &str = "usage: xtask schema [--check]";

fn repo_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "xtask could not locate repository root".to_owned())
}

fn check_committed_files(root: &Path) -> Result<(), String> {
    let generated = json_schema_text()?;
    let schema_path = root.join("agent-permissions.schema.json");
    let committed = fs::read_to_string(&schema_path)
        .map_err(|err| format!("{}: {err}", schema_path.display()))?;
    if committed != generated {
        return Err(format!(
            "{} is out of sync with agent_perms_core::schema::json_schema_text(); run `cargo run -p xtask -- schema`",
            schema_path.display()
        ));
    }

    let team_policy_path = root.join(".agents/permissions.json");
    let team_raw = fs::read_to_string(&team_policy_path)
        .map_err(|err| format!("{}: {err}", team_policy_path.display()))?;
    let team_val: Value = serde_json::from_str(&team_raw)
        .map_err(|err| format!("{}: invalid JSON: {err}", team_policy_path.display()))?;
    if team_val.get("$schema").and_then(Value::as_str) != Some(CANONICAL_SCHEMA_URL) {
        return Err(format!(
            "{} `$schema` must equal {CANONICAL_SCHEMA_URL}",
            team_policy_path.display()
        ));
    }
    if let PolicyValidation::Err { error, .. } = validate_policy(&team_val) {
        return Err(format!("{}: {error}", team_policy_path.display()));
    }

    let examples_dir = root.join("spec/examples");
    let mut checked_examples = 0usize;
    let entries =
        fs::read_dir(&examples_dir).map_err(|err| format!("{}: {err}", examples_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let raw = fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
        let val: Value = serde_json::from_str(&raw)
            .map_err(|err| format!("{}: invalid JSON: {err}", path.display()))?;
        if let PolicyValidation::Err { error, .. } = validate_policy(&val) {
            return Err(format!("{}: {error}", path.display()));
        }
        checked_examples += 1;
    }
    if checked_examples == 0 {
        return Err("no JSON files found under spec/examples/".to_owned());
    }

    let readme_path = root.join("README.md");
    let readme = fs::read_to_string(&readme_path)
        .map_err(|err| format!("{}: {err}", readme_path.display()))?;
    if !readme.contains(CANONICAL_SCHEMA_URL) {
        return Err(format!(
            "{} does not mention canonical URL {CANONICAL_SCHEMA_URL}",
            readme_path.display()
        ));
    }
    for (label, text) in [
        (".agents/permissions.json", &team_raw),
        ("README.md", &readme),
        ("agent-permissions.schema.json", &committed),
    ] {
        if text.contains("Mearman/agent-permissions") {
            return Err(format!(
                "{label} still references stale Mearman/agent-permissions"
            ));
        }
        if text.contains("releases/latest/download") {
            return Err(format!(
                "{label} still references unpinned releases/latest/download"
            ));
        }
    }

    Ok(())
}

/// Runs `xtask schema [--check]`.
pub fn run(args: &[String]) -> Result<(), String> {
    let check = match args {
        [] => false,
        [flag] if flag == "--check" => true,
        _ => return Err(USAGE.to_owned()),
    };
    let root = repo_root()?;
    if check {
        check_committed_files(&root)?;
        println!(
            "schema check passed: schema, .agents/permissions.json, spec/examples/*, and README.md verified"
        );
        Ok(())
    } else {
        let generated = json_schema_text()?;
        let schema_path = root.join("agent-permissions.schema.json");
        fs::write(&schema_path, generated)
            .map_err(|err| format!("{}: {err}", schema_path.display()))?;
        println!("wrote {}", schema_path.display());
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn schema_check_rejects_bad_args() {
        assert_eq!(run(&["--bad".to_owned()]), Err(USAGE.to_owned()));
    }
}
