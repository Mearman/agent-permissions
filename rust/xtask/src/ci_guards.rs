//! Pure-Rust CI and workspace structural guards:
//! 1. Every external `uses:` ref in `.github/workflows/*.yml` is pinned to a 40-hex commit SHA.
//! 2. Every `raw.githubusercontent.com/<owner>/<repo>/<ref>/` URL in workflows uses a 40-hex SHA.
//! 3. Every workflow step invoking `curl` verifies integrity with `sha256sum --check`.
//! 4. `.github/workflows/ci.yml` `required-checks` aggregates every non-push-only job.
//! 5. Every member `Cargo.toml` under `rust/` inherits workspace edition, MSRV, license, and lints.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

const USAGE: &str = "usage: xtask ci-guards";

const PUSH_ONLY_CONDITIONS: [&str; 2] = [
    "github.event_name == 'push'",
    "github.ref == 'refs/heads/main' && github.event_name == 'push'",
];

fn repo_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "xtask could not locate repository root".to_owned())
}

fn is_full_sha(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_workflow_pins(path: &Path, text: &str) -> Result<(), String> {
    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        let after_dash = trimmed.strip_prefix("- ").map_or(trimmed, str::trim_start);
        if let Some(rest) = after_dash.strip_prefix("uses:") {
            let reference = rest.split('#').next().unwrap_or("").trim();
            if !reference.starts_with("./") {
                let sha = reference.split('@').nth(1).unwrap_or("");
                if !is_full_sha(sha) {
                    return Err(format!(
                        "{}:{}: external action `{reference}` is not pinned to a 40-hex SHA",
                        path.display(),
                        idx + 1
                    ));
                }
            }
        }

        let mut search = line;
        let marker = "raw.githubusercontent.com/";
        while let Some(pos) = search.find(marker) {
            let tail = &search[pos + marker.len()..];
            let mut parts = tail.split('/');
            let _owner = parts.next();
            let _repo = parts.next();
            if let Some(git_ref) = parts.next()
                && !is_full_sha(git_ref)
            {
                return Err(format!(
                    "{}:{}: raw.githubusercontent.com ref `{git_ref}` is not a 40-hex SHA",
                    path.display(),
                    idx + 1
                ));
            }
            search = &search[pos + marker.len()..];
        }
    }

    let mut current_step = String::new();
    let mut in_step = false;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("- name:")
            || trimmed.starts_with("- uses:")
            || trimmed.starts_with("- run:")
        {
            if in_step
                && contains_word_curl(&current_step)
                && !current_step.contains("sha256sum --check")
            {
                return Err(format!(
                    "{}: workflow step invokes curl without `sha256sum --check`",
                    path.display()
                ));
            }
            current_step.clear();
            in_step = true;
        }
        if in_step {
            current_step.push_str(line);
            current_step.push('\n');
        }
    }
    if in_step && contains_word_curl(&current_step) && !current_step.contains("sha256sum --check") {
        return Err(format!(
            "{}: workflow step invokes curl without `sha256sum --check`",
            path.display()
        ));
    }

    Ok(())
}

fn contains_word_curl(text: &str) -> bool {
    let bytes = text.as_bytes();
    let pat = b"curl";
    let mut i = 0;
    while i + pat.len() <= bytes.len() {
        if &bytes[i..i + pat.len()] == pat {
            let before_ok =
                i == 0 || !(bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
            let after_ok = i + pat.len() == bytes.len()
                || !(bytes[i + pat.len()].is_ascii_alphanumeric() || bytes[i + pat.len()] == b'_');
            if before_ok && after_ok {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[derive(Default)]
struct CiJob {
    id: String,
    name: Option<String>,
    cond: Option<String>,
    needs: Vec<String>,
}

fn normalise_cond(raw: &str) -> String {
    let trimmed = raw.trim();
    let unwrapped = trimmed
        .strip_prefix("${{")
        .and_then(|s| s.strip_suffix("}}"))
        .unwrap_or(trimmed);
    unwrapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_status_fn(cond: &str) -> bool {
    let lower = cond.to_ascii_lowercase();
    ["always(", "failure(", "cancelled(", "success("]
        .iter()
        .any(|needle| lower.contains(needle))
}

fn parse_ci_jobs(text: &str) -> Vec<CiJob> {
    let mut jobs: Vec<CiJob> = Vec::new();
    let mut in_jobs = false;
    let mut current: Option<CiJob> = None;
    let mut in_needs_list = false;

    for line in text.lines() {
        let uncommented = line.split('#').next().unwrap_or("");
        if uncommented.trim().is_empty() {
            continue;
        }
        let indent = uncommented.len() - uncommented.trim_start().len();
        let trimmed = uncommented.trim();

        if indent == 0 {
            if let Some(job) = current.take() {
                jobs.push(job);
            }
            in_jobs = trimmed == "jobs:";
            in_needs_list = false;
            continue;
        }
        if !in_jobs {
            continue;
        }
        if indent == 2 && trimmed.ends_with(':') {
            if let Some(job) = current.take() {
                jobs.push(job);
            }
            current = Some(CiJob {
                id: trimmed.trim_end_matches(':').to_owned(),
                ..CiJob::default()
            });
            in_needs_list = false;
            continue;
        }
        let Some(ref mut job) = current else {
            continue;
        };
        if indent == 4 {
            in_needs_list = false;
            if let Some(val) = trimmed.strip_prefix("name:") {
                job.name = Some(val.trim().trim_matches('"').trim_matches('\'').to_owned());
            } else if let Some(val) = trimmed.strip_prefix("if:") {
                job.cond = Some(normalise_cond(val));
            } else if let Some(val) = trimmed.strip_prefix("needs:") {
                let v = val.trim();
                if v.is_empty() {
                    in_needs_list = true;
                } else if let Some(inner) = v.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                    for part in inner.split(',') {
                        let p = part.trim().trim_matches('"').trim_matches('\'');
                        if !p.is_empty() {
                            job.needs.push(p.to_owned());
                        }
                    }
                } else {
                    job.needs
                        .push(v.trim_matches('"').trim_matches('\'').to_owned());
                }
            }
        } else if in_needs_list && trimmed.starts_with("- ") {
            let item = trimmed.trim_start_matches("- ").trim();
            if !item.is_empty() {
                job.needs.push(item.to_owned());
            }
        }
    }
    if let Some(job) = current.take() {
        jobs.push(job);
    }
    jobs
}

fn check_required_checks(ci_path: &Path, text: &str) -> Result<(), String> {
    let jobs = parse_ci_jobs(text);
    let agg = jobs
        .iter()
        .find(|j| j.id == "required-checks")
        .ok_or_else(|| format!("{}: missing `required-checks` job", ci_path.display()))?;
    if agg.name.as_deref() != Some("Required Checks") {
        return Err(format!(
            "{}: `required-checks` must have name \"Required Checks\" (got {:?})",
            ci_path.display(),
            agg.name
        ));
    }
    if agg.cond.as_deref() != Some("always()") {
        return Err(format!(
            "{}: `required-checks` must set `if: always()` (got {:?})",
            ci_path.display(),
            agg.cond
        ));
    }

    let expected: BTreeSet<String> = jobs
        .iter()
        .filter(|j| j.id != "required-checks")
        .filter(|j| match j.cond.as_deref() {
            Some(c) if PUSH_ONLY_CONDITIONS.contains(&c) => false,
            Some(c) if is_status_fn(c) => true,
            _ => true,
        })
        .map(|j| j.id.clone())
        .collect();
    let actual: BTreeSet<String> = agg.needs.iter().cloned().collect();
    if actual != expected {
        return Err(format!(
            "{}: required-checks needs {actual:?}, expected all non-push-only jobs {expected:?}",
            ci_path.display()
        ));
    }
    Ok(())
}

fn extract_workspace_members(cargo_toml: &str) -> Vec<String> {
    let mut members = Vec::new();
    let mut in_members = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("members") && trimmed.contains('[') {
            in_members = true;
            if trimmed.contains(']') {
                for item in trimmed
                    .split('[')
                    .nth(1)
                    .unwrap_or("")
                    .split(']')
                    .next()
                    .unwrap_or("")
                    .split(',')
                {
                    let s = item.trim().trim_matches('"');
                    if !s.is_empty() {
                        members.push(s.to_owned());
                    }
                }
                in_members = false;
            }
            continue;
        }
        if in_members {
            if trimmed.contains(']') {
                in_members = false;
                continue;
            }
            let s = trimmed.trim_end_matches(',').trim().trim_matches('"');
            if !s.is_empty() && !s.starts_with('#') {
                members.push(s.to_owned());
            }
        }
    }
    members
}

fn has_key_true(section_lines: &[&str], key: &str) -> bool {
    section_lines.iter().any(|line| {
        let stripped = line.split('#').next().unwrap_or("").trim();
        stripped.starts_with(key)
            && stripped[key.len()..].trim_start().starts_with('=')
            && stripped[key.len()..].split('=').nth(1).map(str::trim) == Some("true")
    })
}

fn check_workspace_members(rust_dir: &Path) -> Result<(), String> {
    let root_manifest = rust_dir.join("Cargo.toml");
    let raw = fs::read_to_string(&root_manifest)
        .map_err(|err| format!("{}: {err}", root_manifest.display()))?;
    let members = extract_workspace_members(&raw);
    if members.is_empty() {
        return Err("no [workspace] members found in rust/Cargo.toml".to_owned());
    }

    for member in members {
        let manifest_path = rust_dir.join(&member).join("Cargo.toml");
        let text = fs::read_to_string(&manifest_path)
            .map_err(|err| format!("{}: {err}", manifest_path.display()))?;
        let mut pkg_lines: Vec<&str> = Vec::new();
        let mut lint_lines: Vec<&str> = Vec::new();
        let mut section = "";
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.starts_with('[') && !trimmed.starts_with("[[") {
                section = trimmed;
                continue;
            }
            if section == "[package]" {
                pkg_lines.push(line);
            } else if section == "[lints]" {
                lint_lines.push(line);
            }
        }
        for key in [
            "version.workspace",
            "edition.workspace",
            "rust-version.workspace",
            "license.workspace",
        ] {
            if !has_key_true(&pkg_lines, key) {
                return Err(format!(
                    "{}: `[package]` missing `{key} = true`",
                    manifest_path.display()
                ));
            }
        }
        if !has_key_true(&lint_lines, "workspace") {
            return Err(format!(
                "{}: `[lints]` missing `workspace = true`",
                manifest_path.display()
            ));
        }
    }
    Ok(())
}

/// Executes `xtask ci-guards`.
pub fn run(args: &[String]) -> Result<(), String> {
    if !args.is_empty() {
        return Err(USAGE.to_owned());
    }
    let root = repo_root()?;
    let workflows_dir = root.join(".github/workflows");
    let entries = fs::read_dir(&workflows_dir)
        .map_err(|err| format!("{}: {err}", workflows_dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("yml") {
            let text =
                fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            check_workflow_pins(&path, &text)?;
            if path.file_name().and_then(|n| n.to_str()) == Some("ci.yml") {
                check_required_checks(&path, &text)?;
            }
        }
    }
    check_workspace_members(&root.join("rust"))?;
    println!(
        "ci-guards passed: SHA pins, curl hashes, required-checks, and workspace TOMLs verified"
    );
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn detects_unpinned_action_and_raw_refs() {
        let bad_action = "steps:\n  - uses: actions/checkout@v7\n";
        assert!(check_workflow_pins(Path::new("ci.yml"), bad_action).is_err());

        let bad_raw = "steps:\n  - run: curl https://raw.githubusercontent.com/a/b/main/x.sh && sha256sum --check\n";
        assert!(check_workflow_pins(Path::new("ci.yml"), bad_raw).is_err());

        let bad_curl = "steps:\n  - run: curl -fsSL https://example.com/tool.tgz\n";
        assert!(check_workflow_pins(Path::new("ci.yml"), bad_curl).is_err());
    }

    #[test]
    fn checks_required_checks_job_coverage() {
        let good = r#"
jobs:
  rust:
    runs-on: ubuntu-latest
  release:
    if: github.ref == 'refs/heads/main' && github.event_name == 'push'
  required-checks:
    name: Required Checks
    if: always()
    needs: [rust]
"#;
        assert!(check_required_checks(Path::new("ci.yml"), good).is_ok());

        let missing = r#"
jobs:
  rust:
    runs-on: ubuntu-latest
  wasm-npm:
    runs-on: ubuntu-latest
  required-checks:
    name: Required Checks
    if: always()
    needs: [rust]
"#;
        assert!(check_required_checks(Path::new("ci.yml"), missing).is_err());
    }
}
