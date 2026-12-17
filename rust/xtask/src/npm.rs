//! Builds the 100% isomorphic `agent-perms` npm package into gitignored
//! `<repo_root>/dist/npm/agent-perms/` using `ExaDev/trilean`'s `wasm-npm` generator.

use std::fs;
use std::path::{Path, PathBuf};
use wasm_npm::{Kind, Package, build};

const PACKAGE_NAME: &str = "agent-perms";
const WASM_BINDING: &str = "agent-perms-wasm";
const WASM_GLUE: &str = "agent_perms_wasm";

const ERRORS_JS: &str = r#"/** Error thrown when policy validation or format conversion fails. */
export class ConvertError extends Error {
  constructor(message) {
    super(message);
    this.name = "ConvertError";
  }
}

/** Error thrown when a native agent codec cannot represent restrictive rules or settings. */
export class UnsupportedCapabilityError extends Error {
  constructor(agent, unsupported = [], settings = [], message = undefined) {
    super(message ?? `${agent}: unsupported capabilities`);
    this.name = "UnsupportedCapabilityError";
    this.agent = agent;
    this.unsupported = unsupported;
    this.settings = settings;
  }
}
"#;

const ERRORS_DECLARATIONS: &str = r#"/** Error thrown when policy validation or format conversion fails. */
export declare class ConvertError extends Error {
  constructor(message: string);
}

/** Error thrown when a native agent codec cannot represent restrictive rules or settings. */
export declare class UnsupportedCapabilityError extends Error {
  readonly agent: string;
  readonly unsupported: Array<Record<string, unknown>>;
  readonly settings: Array<Record<string, unknown>>;
  constructor(
    agent: string,
    unsupported?: Array<Record<string, unknown>>,
    settings?: Array<Record<string, unknown>>,
    message?: string
  );
}
"#;

/// Executes `cargo run -p xtask -- npm build`.
pub fn run(args: &[String]) -> Result<(), String> {
    match args {
        [cmd] if cmd == "build" => build_package(),
        _ => Err("usage: xtask npm build".to_owned()),
    }
}

fn rust_dir() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "xtask has no parent rust/ directory".to_owned())
}

fn read_workspace_version(cargo_toml: &str) -> Result<String, String> {
    let mut in_workspace_package = false;
    for line in cargo_toml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_workspace_package = trimmed == "[workspace.package]";
            continue;
        }
        if in_workspace_package
            && let Some(rest) = trimmed.strip_prefix("version")
            && let Some(after_eq) = rest.trim_start().strip_prefix('=')
        {
            let val = after_eq.trim().trim_matches('"');
            if !val.is_empty() {
                return Ok(val.to_owned());
            }
        }
    }
    Err("could not locate [workspace.package].version in rust/Cargo.toml".to_owned())
}

fn locked_crate_version(lock: &str, name: &str) -> Option<String> {
    let mut lines = lock.lines();
    let target = format!("name = \"{name}\"");
    while let Some(line) = lines.next() {
        if line == target {
            let ver_line = lines.next()?.strip_prefix("version = \"")?;
            return Some(ver_line.strip_suffix('"')?.to_owned());
        }
    }
    None
}

fn copy_plugin_dir(from: &Path, to: &Path) -> Result<(), String> {
    if !from.is_dir() {
        return Err(format!("missing plugin directory {}", from.display()));
    }
    if to.exists() {
        fs::remove_dir_all(to).map_err(|err| format!("{}: {err}", to.display()))?;
    }
    fs::create_dir_all(to).map_err(|err| format!("{}: {err}", to.display()))?;
    let entries = fs::read_dir(from).map_err(|err| format!("{}: {err}", from.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name();
            fs::copy(&path, to.join(name)).map_err(|err| format!("{}: {err}", path.display()))?;
        }
    }
    Ok(())
}

fn assert_zero_node_builtins(dir: &Path) -> Result<(), String> {
    let entries = fs::read_dir(dir).map_err(|err| format!("{}: {err}", dir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|err| err.to_string())?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("js") {
            let text =
                fs::read_to_string(&path).map_err(|err| format!("{}: {err}", path.display()))?;
            if text.contains("\"node:") || text.contains("'node:") {
                return Err(format!(
                    "isomorphic WASM artifact {} illegally imports node:* built-in",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

fn render_package_json(version: &str) -> Result<String, String> {
    let version_json = serde_json::to_string(version).map_err(|err| err.to_string())?;
    let name_json = serde_json::to_string(PACKAGE_NAME).map_err(|err| err.to_string())?;
    let rendered = format!(
        r##"{{
  "name": {name_json},
  "version": {version_json},
  "description": "Cross-agent permission policy specification, evaluator, codecs, and session replay for AI coding agents",
  "license": "Apache-2.0",
  "homepage": "https://github.com/ExaDev/agent-permissions#readme",
  "repository": {{
    "type": "git",
    "url": "git+https://github.com/ExaDev/agent-permissions.git"
  }},
  "bugs": {{
    "url": "https://github.com/ExaDev/agent-permissions/issues"
  }},
  "type": "module",
  "exports": {{
    ".": {{
      "types": "./dist/index.d.ts",
      "default": "./dist/index.js"
    }},
    "./wasm": {{
      "types": "./dist/index.d.ts",
      "default": "./dist/index.js"
    }},
    "./agent-permissions.schema.json": "./agent-permissions.schema.json",
    "./package.json": "./package.json"
  }},
  "imports": {{
    "#init": {{
      "workerd": "./dist/init.workerd.js",
      "node": "./dist/init.node.js",
      "default": "./dist/init.browser.js"
    }}
  }},
  "files": [
    "dist",
    "agent-permissions.schema.json",
    ".claude-plugin",
    "README.md",
    "LICENSE"
  ],
  "keywords": [
    "agents",
    "permissions",
    "ai",
    "coding-agent",
    "claude-code",
    "codex",
    "opencode",
    "crush",
    "cross-agent",
    "policy",
    "wasm"
  ],
  "engines": {{
    "node": ">=22"
  }}
}}
"##
    );
    serde_json::from_str::<serde_json::Value>(&rendered)
        .map_err(|err| format!("internal package.json format error: {err}"))?;
    Ok(rendered)
}

fn build_package() -> Result<(), String> {
    let rust = rust_dir()?;
    let root = rust
        .parent()
        .ok_or_else(|| "rust/ has no repository root parent".to_owned())?;
    let pkg_dir = root.join("dist/npm/agent-perms");
    fs::create_dir_all(&pkg_dir).map_err(|err| format!("{}: {err}", pkg_dir.display()))?;

    let cargo_toml = fs::read_to_string(rust.join("Cargo.toml"))
        .map_err(|err| format!("failed reading rust/Cargo.toml: {err}"))?;
    let version = read_workspace_version(&cargo_toml)?;
    let lock = fs::read_to_string(rust.join("Cargo.lock"))
        .map_err(|err| format!("failed reading rust/Cargo.lock: {err}"))?;
    let wb_ver =
        locked_crate_version(&lock, "wasm-bindgen").unwrap_or_else(|| "0.2.129".to_owned());

    fs::write(pkg_dir.join("package.json"), render_package_json(&version)?)
        .map_err(|err| format!("failed writing package.json: {err}"))?;

    for asset in ["agent-permissions.schema.json", "README.md", "LICENSE"] {
        let src = root.join(asset);
        fs::copy(&src, pkg_dir.join(asset))
            .map_err(|err| format!("failed copying {}: {err}", src.display()))?;
    }
    copy_plugin_dir(
        &root.join(".claude-plugin"),
        &pkg_dir.join(".claude-plugin"),
    )?;

    let package = Package {
        name: PACKAGE_NAME,
        binding: WASM_BINDING,
        glue: WASM_GLUE,
        out_dir: "dist",
        kind: Kind::Api,
        errors_js: ERRORS_JS,
        errors_declarations: ERRORS_DECLARATIONS,
        measure_cfg: None,
    };
    let install_cmd = format!("cargo install wasm-bindgen-cli --version {wb_ver} --locked");
    let layout = build::Layout {
        rust: &rust,
        package_directory: &pkg_dir,
        install_command: &install_cmd,
    };
    build::build_npm_package(&package, None, &layout, None)?;
    assert_zero_node_builtins(&pkg_dir.join("dist"))?;

    println!(
        "built {} v{} at {}",
        PACKAGE_NAME,
        version,
        pkg_dir.display()
    );
    Ok(())
}
