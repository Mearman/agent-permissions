//! Pure-Rust repository source guard ensuring zero committed `.ts`, `.tsx`, `.mts`, `.cts`,
//! `.js`, `.mjs`, `.cjs`, `.py`, or `.sh` files exist anywhere in `ExaDev/agent-permissions`.

use std::fs;
use std::path::{Path, PathBuf};

const PRUNED_ROOT_DIRS: [&str; 2] = [".git", "dist"];
const DISALLOWED_EXTS: [&str; 9] = ["ts", "tsx", "mts", "cts", "js", "mjs", "cjs", "py", "sh"];

/// Walks the repository root (pruning `.git`, `dist`, and `rust/target`) and fails if any
/// disallowed non-Rust source or maintenance script exists.
pub fn run(args: &[String]) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: xtask hygiene".to_owned());
    }
    let root = repo_root()?;
    let mut violations = Vec::new();
    walk(&root, &root, &mut violations)?;
    violations.sort();
    if violations.is_empty() {
        println!("hygiene check passed: zero disallowed non-Rust source/script files found");
        Ok(())
    } else {
        Err(format!(
            "disallowed non-Rust files found:\n  {}",
            violations.join("\n  ")
        ))
    }
}

fn repo_root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .map(Path::to_path_buf)
        .ok_or_else(|| "xtask could not locate repository root".to_owned())
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        let file_name = entry.file_name();
        let name = file_name.to_string_lossy();
        let file_type = entry
            .file_type()
            .map_err(|err| format!("{}: {err}", path.display()))?;
        if file_type.is_dir() {
            let is_rust_target = name == "target" && dir.file_name().is_some_and(|p| p == "rust");
            if (dir == root && PRUNED_ROOT_DIRS.contains(&name.as_ref()))
                || is_rust_target
                || name == ".git"
            {
                continue;
            }
            walk(root, &path, out)?;
        } else if file_type.is_file()
            && let Some(ext) = path.extension().and_then(|e| e.to_str())
            && DISALLOWED_EXTS.contains(&ext)
        {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .display()
                .to_string();
            out.push(rel);
        }
    }
    Ok(())
}
