//! Agent configuration discovery, native extraction, formatting, and atomic safe file I/O
//! matching `src/agent-files.ts`.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use agent_perms_core::api::Format;
use agent_perms_core::compat::{AgentId, CodecError, decode_for_agent, modelled_paths};
use agent_perms_core::schema::{
    AgentPermissionPolicy, PolicyValidation, ValidationError, validate_policy,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::jsonc::{
    self, is_blank, parse_json as parse_strict_json, parse_native_json as parse_native_json_inner,
};
use crate::sync_error::{SyncRefusalReason, SyncRefusedError};
use crate::yaml_edit;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Top-level keys of the canonical file that `sync` owns; all other keys belong to the user.
pub const CANONICAL_OWNED_KEYS: &[&str] = &[
    "defaultMode",
    "rules",
    "permissions",
    "sandbox",
    "network",
    "profiles",
    "activeProfile",
    "delegation",
    "roles",
    "env",
];

/// Result of parsing a config or JSON file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ParseResult {
    /// Whether parsing succeeded.
    pub ok: bool,
    /// Parsed JSON representation on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<Value>,
    /// Human-readable error message on failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Result of extracting and decoding a native agent config into a canonical policy.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecodeNativeResult {
    /// Whether decoding and canonical schema validation succeeded.
    pub ok: bool,
    /// Validated canonical [`AgentPermissionPolicy`] on success.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<AgentPermissionPolicy>,
    /// Human-readable failure summary on error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Structured validation errors (empty for non-validation failures).
    #[serde(default)]
    pub errors: Vec<ValidationError>,
}

/// Test hook replacing `fs::rename` during [`write_file_atomic`].
pub type RenameFileHook<'a> = &'a mut dyn FnMut(&Path, &Path) -> std::io::Result<()>;

/// Test hook replacing Unix `chown` during [`write_file_atomic`].
pub type ChownFileHook<'a> = &'a mut dyn FnMut(&Path, u32, u32) -> std::io::Result<()>;

/// Test hooks and overrides accepted by [`write_file_atomic`].
#[derive(Default)]
pub struct WriteFileOptions<'a> {
    /// Explicit Unix permissions mode for created/replaced file; defaults to replaced file's mode.
    pub mode: Option<u32>,
    /// Optional replacement for `fs::rename` (test hook).
    pub rename_file: Option<RenameFileHook<'a>>,
    /// Test override for effective user UID (`current_euid()` when `None`).
    pub uid: Option<u32>,
    /// Optional replacement for Unix `chown` when existing owner differs (test hook).
    pub chown_file: Option<ChownFileHook<'a>>,
    /// Hook executed immediately after temp file is flushed/synced, before final unchanged check.
    pub after_temporary_written: Option<&'a mut dyn FnMut() -> std::io::Result<()>>,
}

/// Error returned by [`write_file_atomic`], [`write_backup`], and [`write_native_config`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteAtomicError {
    /// Typed sync refusal (`Changed`, `DanglingLink`, `Owner`, `InvalidFormat`, etc.).
    Refused(SyncRefusedError),
    /// Any other filesystem error formatted as `"{path}: could not be written ({reason})"`.
    Io(String),
}

impl std::fmt::Display for WriteAtomicError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(err) => err.fmt(f),
            Self::Io(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for WriteAtomicError {}

impl From<SyncRefusedError> for WriteAtomicError {
    fn from(value: SyncRefusedError) -> Self {
        Self::Refused(value)
    }
}

/// Returns the default relative filename for `format` matching TS `defaultFileName`.
#[must_use]
pub const fn default_file_name(format: Format) -> &'static str {
    match format {
        Format::Canonical => ".agents/permissions.json",
        Format::Agent(AgentId::ClaudeCode) => ".claude/settings.json",
        Format::Agent(AgentId::Opencode) => "opencode.json",
        Format::Agent(AgentId::Codex) => "codex.toml",
        Format::Agent(AgentId::Kiro) => ".kiro/permissions.json",
        Format::Agent(AgentId::Crush) => ".crush.json",
        Format::Agent(AgentId::Omp) => ".omp/config.yml",
    }
}

/// Relative local override filename (`permissions.local.json` / `settings.local.json`) if any.
#[must_use]
pub const fn local_file_name(format: Format) -> Option<&'static str> {
    match format {
        Format::Canonical => Some(".agents/permissions.local.json"),
        Format::Agent(AgentId::ClaudeCode) => Some(".claude/settings.local.json"),
        _ => None,
    }
}

/// Every relative filename under which `format`'s main file is read, preferred alternate first.
#[must_use]
pub fn native_file_names(format: Format) -> Vec<&'static str> {
    match format {
        Format::Agent(AgentId::Opencode) => vec!["opencode.jsonc", "opencode.json"],
        _ => vec![default_file_name(format)],
    }
}

/// Whether `format`'s native file uses JSONC (comments and trailing commas valid).
#[must_use]
pub const fn uses_jsonc(format: Format) -> bool {
    matches!(format, Format::Agent(AgentId::Opencode))
}

/// Top-level wrapper key extracted by an agent's config file, if any.
#[must_use]
pub const fn payload_key(agent: AgentId) -> Option<&'static str> {
    match agent {
        AgentId::ClaudeCode => Some("permissions"),
        AgentId::Opencode => Some("permission"),
        _ => None,
    }
}

/// Whether `format` has a native extractor in `agent-files` (i.e., excluding Codex & Crush).
#[must_use]
pub const fn has_extractor(format: Format) -> bool {
    !matches!(
        format,
        Format::Agent(AgentId::Codex) | Format::Agent(AgentId::Crush)
    )
}

/// Returns the preferred main config path for `format` inside `dir`: first existing candidate, else
/// the default name.
#[must_use]
pub fn native_config_path(dir: &Path, format: Format) -> PathBuf {
    for rel in native_file_names(format) {
        let candidate = dir.join(rel);
        if candidate.exists() {
            return candidate;
        }
    }
    dir.join(default_file_name(format))
}

/// All formats recognized by config-path matching, in deterministic order.
const ALL_FORMATS: [Format; 7] = [
    Format::Canonical,
    Format::Agent(AgentId::ClaudeCode),
    Format::Agent(AgentId::Codex),
    Format::Agent(AgentId::Opencode),
    Format::Agent(AgentId::Crush),
    Format::Agent(AgentId::Omp),
    Format::Agent(AgentId::Kiro),
];

/// Determines which configuration [`Format`] an absolute file path belongs to, if any.
#[must_use]
pub fn config_format_of_path(path: &Path) -> Option<Format> {
    let normalized = path.to_string_lossy().replace('\\', "/");
    for fmt in ALL_FORMATS {
        let mut names = native_file_names(fmt);
        if let Some(local) = local_file_name(fmt) {
            names.push(local);
        }
        if names.iter().any(|n| normalized.ends_with(&format!("/{n}"))) {
            return Some(fmt);
        }
    }
    None
}

/// Returns the native [`AgentId`] whose config file `path` is when that file holds other settings
/// and is edited in place (the JSON agents and Oh My Pi).
#[must_use]
pub fn native_format_of_path(path: &Path) -> Option<AgentId> {
    let fmt = config_format_of_path(path)?;
    match fmt {
        Format::Canonical => None,
        Format::Agent(agent) => {
            if modelled_paths(agent).is_some() || agent == AgentId::Omp {
                Some(agent)
            } else {
                None
            }
        }
    }
}

/// Walks up from `start_dir` looking for `format`'s default file; falls back to the default path
/// inside `start_dir` if none exists in any ancestor.
#[must_use]
pub fn find_default_file(format: Format, start_dir: &Path) -> PathBuf {
    let abs_start = std::path::absolute(start_dir).unwrap_or_else(|_| start_dir.to_path_buf());
    let mut cur = Some(abs_start.as_path());
    while let Some(dir) = cur {
        let candidate = native_config_path(dir, format);
        if candidate.exists() {
            return candidate;
        }
        cur = dir.parent();
    }
    abs_start.join(default_file_name(format))
}

/// Resolves Oh My Pi's agent directory from `PI_CODING_AGENT_DIR` or `$HOME/.omp/agent`.
#[must_use]
pub fn omp_agent_dir(env: &BTreeMap<String, String>, home_dir: &Path) -> PathBuf {
    if let Some(raw) = env.get("PI_CODING_AGENT_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    home_dir.join(".omp").join("agent")
}

/// Resolves Oh My Pi's user agent directory from process environment variables (`PI_CODING_AGENT_DIR`
/// / `HOME`).
#[must_use]
pub fn default_omp_agent_dir() -> PathBuf {
    if let Ok(raw) = std::env::var("PI_CODING_AGENT_DIR") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map_or_else(|| PathBuf::from("/"), PathBuf::from);
    home.join(".omp").join("agent")
}

/// Resolves Oh My Pi's global config path inside `agent_dir`, preferring `config.yml`.
#[must_use]
pub fn omp_global_config_path(agent_dir: &Path) -> PathBuf {
    let yml = agent_dir.join("config.yml");
    let yaml = agent_dir.join("config.yaml");
    if !yml.exists() && yaml.exists() {
        yaml
    } else {
        yml
    }
}

/// Parses strict JSON (stripping an optional UTF-8 BOM), including `source` in failure messages.
#[must_use]
pub fn parse_json(raw: &str, source: Option<&str>) -> ParseResult {
    match parse_strict_json(raw, source) {
        Ok(value) => ParseResult {
            ok: true,
            value: Some(value),
            error: None,
        },
        Err(error) => ParseResult {
            ok: false,
            value: None,
            error: Some(error),
        },
    }
}

/// Parses native JSON or JSONC, matching TS `parseNativeJson`.
#[must_use]
pub fn parse_native_json(raw: &str, source: &str, allow_jsonc: bool) -> ParseResult {
    match parse_native_json_inner(raw, source, allow_jsonc) {
        Ok(value) => ParseResult {
            ok: true,
            value: Some(value),
            error: None,
        },
        Err(error) => ParseResult {
            ok: false,
            value: None,
            error: Some(error),
        },
    }
}

/// Parses an agent's config file (`omp` or `.yml`/`.yaml` as YAML; `opencode`/`.jsonc` as JSONC;
/// others as strict JSON).
#[must_use]
pub fn parse_agent_file(format: Option<Format>, raw: &str, source: &str) -> ParseResult {
    let is_yaml = format == Some(Format::Agent(AgentId::Omp))
        || source.ends_with(".yml")
        || source.ends_with(".yaml");
    if is_yaml {
        return match yaml_edit::parse_yaml(raw) {
            Ok(value) => ParseResult {
                ok: true,
                value: Some(value),
                error: None,
            },
            Err(_) => ParseResult {
                ok: false,
                value: None,
                error: Some(format!("{source}: invalid YAML")),
            },
        };
    }

    let allow_jsonc = format.is_some_and(uses_jsonc) || source.ends_with(".jsonc");
    if allow_jsonc {
        parse_native_json(raw, source, true)
    } else {
        parse_json(raw, Some(source))
    }
}

/// Serializes an encoded native or canonical config value to text (YAML for `omp`, JSON otherwise).
#[must_use]
pub fn stringify_agent_file(format: Format, value: &Value, compact: bool) -> String {
    if format == Format::Agent(AgentId::Omp) {
        return yaml_edit::render_yaml(value);
    }
    let mut rendered = if compact {
        serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned())
    } else {
        serde_json::to_string_pretty(value).unwrap_or_else(|_| "{}".to_owned())
    };
    rendered.push('\n');
    rendered
}

/// Validates parsed JSON against the canonical policy schema.
#[must_use]
pub fn validate_policy_value(value: &Value) -> PolicyValidation {
    validate_policy(value)
}

/// Returns the full native modelled paths including wrapper (`permissions` / `permission`) where
/// applicable, matching TS `AGENT_FILES[agent].modelled`.
#[must_use]
pub fn wrapped_modelled_paths(agent: AgentId) -> Option<Vec<Vec<&'static str>>> {
    let base = modelled_paths(agent)?;
    let wrapper = payload_key(agent);
    Some(
        base.iter()
            .map(|p| {
                let mut v = Vec::with_capacity(p.len() + usize::from(wrapper.is_some()));
                if let Some(w) = wrapper {
                    v.push(w);
                }
                v.extend_from_slice(p);
                v
            })
            .collect(),
    )
}

enum LookupVal<'a> {
    Missing,
    Found(&'a Value),
    Blocked { depth: usize, value: &'a Value },
}

fn lookup_raw<'a>(root: &'a Value, path: &[&str]) -> LookupVal<'a> {
    let mut current = root;
    for (depth, &key) in path.iter().enumerate() {
        let Some(obj) = current.as_object() else {
            return LookupVal::Blocked {
                depth,
                value: current,
            };
        };
        let Some(next) = obj.get(key) else {
            return LookupVal::Missing;
        };
        current = next;
    }
    LookupVal::Found(current)
}

fn set_at_path(target: &mut Map<String, Value>, path: &[&str], val: Value) {
    let Some((&last, parents)) = path.split_last() else {
        return;
    };
    let mut node = target;
    for &key in parents {
        let entry = node
            .entry(key.to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        let Some(child) = entry.as_object_mut() else {
            return;
        };
        node = child;
    }
    node.insert(last.to_owned(), val);
}

fn get_at_path<'a>(root: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut cur = root;
    for &key in path {
        cur = cur.as_object()?.get(key)?;
    }
    Some(cur)
}

/// Returns a copy of `raw` containing only `paths` (keeping blocking non-object prefixes and empty
/// container objects like `{ "permissions": {} }`).
#[must_use]
pub fn pick_modelled(raw: &Value, paths: &[Vec<&str>]) -> Option<Value> {
    if !raw.is_object() {
        return None;
    }
    let mut picked = Map::new();
    let mut root_val_view = Value::Object(Map::new());
    for path in paths {
        match lookup_raw(raw, path) {
            LookupVal::Blocked { depth, value } => {
                set_at_path(&mut picked, &path[..depth], value.clone());
                root_val_view = Value::Object(picked.clone());
            }
            LookupVal::Found(val) => {
                if path.len() > 1 {
                    let container = &path[..path.len() - 1];
                    if get_at_path(&root_val_view, container).is_none()
                        && matches!(lookup_raw(raw, container), LookupVal::Found(v) if v.is_object())
                    {
                        set_at_path(&mut picked, container, Value::Object(Map::new()));
                    }
                }
                set_at_path(&mut picked, path, val.clone());
                root_val_view = Value::Object(picked.clone());
            }
            LookupVal::Missing => {
                if path.len() > 1 {
                    let container = &path[..path.len() - 1];
                    if get_at_path(&root_val_view, container).is_none()
                        && matches!(lookup_raw(raw, container), LookupVal::Found(v) if v.is_object())
                    {
                        set_at_path(&mut picked, container, Value::Object(Map::new()));
                        root_val_view = Value::Object(picked.clone());
                    }
                }
            }
        }
    }
    Some(Value::Object(picked))
}

/// Extracts the permissions payload of a parsed native config using only its modelled paths.
#[must_use]
pub fn native_payload(agent: AgentId, raw: &Value) -> Option<Value> {
    if !has_extractor(Format::Agent(agent)) {
        return None;
    }
    let subject_owned = wrapped_modelled_paths(agent).and_then(|paths| pick_modelled(raw, &paths));
    let subject = subject_owned.as_ref().unwrap_or(raw);
    let obj = subject.as_object()?;
    match agent {
        AgentId::ClaudeCode => obj.get("permissions").cloned(),
        AgentId::Opencode => obj.get("permission").cloned(),
        AgentId::Kiro | AgentId::Omp => Some(subject.clone()),
        AgentId::Codex | AgentId::Crush => None,
    }
}

/// Extracts, decodes, and validates a native agent configuration object into canonical form.
#[must_use]
pub fn decode_native(agent: AgentId, raw: &Value) -> DecodeNativeResult {
    if !has_extractor(Format::Agent(agent)) {
        return DecodeNativeResult {
            ok: false,
            value: None,
            error: Some(format!("{agent}: no extract defined for this format")),
            errors: Vec::new(),
        };
    }

    let Some(payload) = native_payload(agent, raw) else {
        return DecodeNativeResult {
            ok: false,
            value: None,
            error: Some(format!("{agent}: no permissions payload found in config")),
            errors: Vec::new(),
        };
    };
    if payload.is_null() {
        return DecodeNativeResult {
            ok: false,
            value: None,
            error: Some(format!("{agent}: no permissions payload found in config")),
            errors: Vec::new(),
        };
    }

    let decoded = match decode_for_agent(agent, &payload) {
        Ok(d) => d,
        Err(err) => {
            let prefix = payload_key(agent).map_or_else(String::new, |k| format!("{k}."));
            let detail = match &err {
                CodecError::SchemaValidation(msg) | CodecError::InvalidNativeInput(msg) => {
                    if prefix.is_empty() || msg.starts_with(&prefix) {
                        msg.clone()
                    } else {
                        format!("{prefix}{msg}")
                    }
                }
                other => other.to_string(),
            };
            return DecodeNativeResult {
                ok: false,
                value: None,
                error: Some(format!("{agent} decode failed: {detail}")),
                errors: Vec::new(),
            };
        }
    };

    let Ok(serialized) = serde_json::to_value(&decoded) else {
        return DecodeNativeResult {
            ok: false,
            value: None,
            error: Some("serialization failed".to_owned()),
            errors: Vec::new(),
        };
    };

    match validate_policy(&serialized) {
        PolicyValidation::Ok(policy) => DecodeNativeResult {
            ok: true,
            value: Some(*policy),
            error: None,
            errors: Vec::new(),
        },
        PolicyValidation::Err { error, errors } => DecodeNativeResult {
            ok: false,
            value: None,
            error: Some(error),
            errors,
        },
    }
}

/// Renders a native config file after encoding `encoded` (wrapping and editing in place where
/// modelled, or pretty-printing whole when unmodelled).
///
/// # Errors
///
/// Returns [`SyncRefusedError`] when existing JSON/YAML is invalid or has duplicate modelled keys.
pub fn render_native_config(
    format: Format,
    current: Option<&str>,
    encoded: &Value,
    source: &str,
) -> Result<String, SyncRefusedError> {
    if format == Format::Agent(AgentId::Omp) {
        let cur_nonblank = current.filter(|s| !is_blank(s));
        return yaml_edit::edit_omp_config(cur_nonblank, encoded).map_err(|err| {
            let reason = if err.contains("mapping") {
                SyncRefusalReason::NotAnObject
            } else {
                SyncRefusalReason::InvalidFormat
            };
            SyncRefusedError::new(source, reason, err)
        });
    }

    let wrapped = match format {
        Format::Agent(AgentId::ClaudeCode) => {
            let mut m = Map::new();
            m.insert("permissions".to_owned(), encoded.clone());
            Value::Object(m)
        }
        Format::Agent(AgentId::Opencode) => {
            let mut m = Map::new();
            m.insert("permission".to_owned(), encoded.clone());
            Value::Object(m)
        }
        _ => encoded.clone(),
    };

    let modelled_owned = match format {
        Format::Agent(agent) => wrapped_modelled_paths(agent),
        Format::Canonical => None,
    };

    let Some(paths) = modelled_owned else {
        let mut rendered = serde_json::to_string_pretty(&wrapped).map_err(|err| {
            SyncRefusedError::new(source, SyncRefusalReason::InvalidFormat, err.to_string())
        })?;
        rendered.push('\n');
        return Ok(rendered);
    };

    let slice_paths: Vec<&[&str]> = paths.iter().map(Vec::as_slice).collect();
    jsonc::edit_json_config(current, &wrapped, &slice_paths, uses_jsonc(format), source)
}

/// Reads a file's bytes strictly as UTF-8, preserving any leading BOM. Missing files return `Ok(None)`.
///
/// # Errors
///
/// Returns [`SyncRefusedError`] with [`SyncRefusalReason::Unreadable`] or
/// [`SyncRefusalReason::NotUtf8`].
pub fn read_if_present(path: &Path) -> Result<Option<String>, SyncRefusedError> {
    let path_str = path.to_string_lossy().into_owned();
    let bytes = match fs::read(path) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(SyncRefusedError::new(
                path_str,
                SyncRefusalReason::Unreadable,
                format!("cannot be read ({err})"),
            ));
        }
    };

    String::from_utf8(bytes).map(Some).map_err(|err| {
        SyncRefusedError::new(
            path_str,
            SyncRefusalReason::NotUtf8,
            "is not valid UTF-8, so it was not read and is left as it is",
        )
        .with_cause(err.to_string())
    })
}

/// Resolves the final target path following symlinks cleanly; rejects dangling symlinks with
/// [`SyncRefusalReason::DanglingLink`].
///
/// # Errors
///
/// Returns [`SyncRefusedError`] for dangling symlinks or filesystem stat errors.
pub fn write_target(path: &Path) -> Result<PathBuf, SyncRefusedError> {
    let path_str = path.to_string_lossy().into_owned();
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(path.to_path_buf()),
        Err(err) => {
            return Err(SyncRefusedError::new(
                path_str,
                SyncRefusalReason::Unreadable,
                format!("cannot be inspected ({err})"),
            ));
        }
    };
    if !meta.file_type().is_symlink() {
        return Ok(path.to_path_buf());
    }
    fs::canonicalize(path).map_err(|err| {
        if err.kind() == std::io::ErrorKind::NotFound {
            SyncRefusedError::new(
                path_str,
                SyncRefusalReason::DanglingLink,
                "is a symbolic link to a file that does not exist, so it was not written",
            )
            .with_cause(err.to_string())
        } else {
            SyncRefusedError::new(
                path_str,
                SyncRefusalReason::Unreadable,
                format!("symlink target cannot be resolved ({err})"),
            )
            .with_cause(err.to_string())
        }
    })
}

/// Stops unless `path` still holds `expected` (`None` = file must be absent).
///
/// # Errors
///
/// Returns [`SyncRefusedError`] with [`SyncRefusalReason::Changed`] on mismatch.
pub fn assert_unchanged(path: &Path, expected: Option<&str>) -> Result<(), SyncRefusedError> {
    let resolved = write_target(path)?;
    let actual = read_if_present(&resolved)?;
    if actual.as_deref() != expected {
        return Err(SyncRefusedError::new(
            path.to_string_lossy().into_owned(),
            SyncRefusalReason::Changed,
            "changed since it was read, so it was not written; run the command again",
        ));
    }
    Ok(())
}

/// Returns the effective UID of the current process on Unix without unsafe syscalls.
#[must_use]
pub fn current_euid() -> Option<u32> {
    #[cfg(unix)]
    {
        if let Ok(status) = fs::read_to_string("/proc/self/status") {
            for line in status.lines() {
                if let Some(rest) = line.strip_prefix("Uid:")
                    && let Some(euid_str) = rest.split_whitespace().nth(1)
                    && let Ok(uid) = euid_str.parse::<u32>()
                {
                    return Some(uid);
                }
            }
        }
        if let Ok(out) = std::process::Command::new("id").arg("-u").output()
            && out.status.success()
            && let Ok(s) = std::str::from_utf8(&out.stdout)
            && let Ok(uid) = s.trim().parse::<u32>()
        {
            return Some(uid);
        }
        None
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn fs_reason(err: &std::io::Error) -> String {
    if let Some(code) = err.raw_os_error() {
        let name = match code {
            1 => Some("EPERM"),
            2 => Some("ENOENT"),
            5 => Some("EIO"),
            13 => Some("EACCES"),
            16 => Some("EBUSY"),
            18 => Some("EXDEV"),
            20 => Some("ENOTDIR"),
            21 => Some("EISDIR"),
            28 => Some("ENOSPC"),
            30 => Some("EROFS"),
            _ => None,
        };
        if let Some(n) = name {
            return format!("{n}: {err}");
        }
        format!("os error {code}: {err}")
    } else {
        err.to_string()
    }
}

fn is_ebusy_or_exdev(err: &std::io::Error) -> bool {
    let msg = err.to_string();
    matches!(
        err.kind(),
        std::io::ErrorKind::ResourceBusy | std::io::ErrorKind::CrossesDevices
    ) || matches!(err.raw_os_error(), Some(16 | 18))
        || msg.starts_with("EBUSY")
        || msg.starts_with("EXDEV")
}

/// Atomically writes `content` to `path` via a temp file and rename, preserving mode and ownership,
/// verifying expected content before writing and immediately before rename.
///
/// # Errors
///
/// Returns [`WriteAtomicError::Refused`] for typed refusals (`Changed`, `DanglingLink`, `Owner`,
/// etc.) or [`WriteAtomicError::Io`] on any other failure.
pub fn write_file_atomic(
    path: &Path,
    content: &str,
    expected: Option<Option<&str>>,
    opts: &mut WriteFileOptions<'_>,
) -> Result<(), WriteAtomicError> {
    replace_file(path, content, expected, opts)
}

fn replace_file(
    path: &Path,
    content: &str,
    expected: Option<Option<&str>>,
    opts: &mut WriteFileOptions<'_>,
) -> Result<(), WriteAtomicError> {
    let path_str = path.to_string_lossy().into_owned();
    let target = write_target(path)?;
    if let Some(exp) = expected {
        assert_unchanged(path, exp)?;
    }

    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|err| {
        WriteAtomicError::Io(format!(
            "{path_str}: could not be written ({})",
            fs_reason(&err)
        ))
    })?;

    let existing = match fs::metadata(&target) {
        Ok(m) => Some(m),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => {
            return Err(WriteAtomicError::Io(format!(
                "{path_str}: could not be written ({})",
                fs_reason(&err)
            )));
        }
    };

    #[cfg(unix)]
    let mode: Option<u32> = {
        use std::os::unix::fs::MetadataExt;
        opts.mode
            .or_else(|| existing.as_ref().map(|m| m.mode() & 0o7777))
    };
    #[cfg(not(unix))]
    let mode: Option<u32> = opts.mode;

    // Hard-linked files must be written in place to keep links intact.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if existing.as_ref().is_some_and(|m| m.nlink() > 1) {
            if let Some(exp) = expected {
                assert_unchanged(path, exp)?;
            }
            return fs::write(&target, content).map_err(|err| {
                WriteAtomicError::Io(format!(
                    "{path_str}: could not be written ({})",
                    fs_reason(&err)
                ))
            });
        }
    }

    let base_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("config");
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(".{base_name}.{pid}.{seq}.tmp"));

    let res = (|| -> Result<(), WriteAtomicError> {
        let mut open_opts = OpenOptions::new();
        open_opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            open_opts.mode(mode.unwrap_or(0o666));
        }

        let mut tmp_file = open_opts.open(&temp_path).map_err(|err| {
            WriteAtomicError::Io(format!(
                "{path_str}: could not be written ({})",
                fs_reason(&err)
            ))
        })?;
        tmp_file.write_all(content.as_bytes()).map_err(|err| {
            WriteAtomicError::Io(format!(
                "{path_str}: could not be written ({})",
                fs_reason(&err)
            ))
        })?;
        tmp_file.sync_all().map_err(|err| {
            WriteAtomicError::Io(format!(
                "{path_str}: could not be written ({})",
                fs_reason(&err)
            ))
        })?;
        drop(tmp_file);

        #[cfg(unix)]
        if let Some(m) = mode {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&temp_path, fs::Permissions::from_mode(m)).map_err(|err| {
                WriteAtomicError::Io(format!(
                    "{path_str}: could not be written ({})",
                    fs_reason(&err)
                ))
            })?;
        }

        #[cfg(unix)]
        if let Some(ref ex) = existing {
            use std::os::unix::fs::MetadataExt;
            let ex_uid = ex.uid();
            let ex_gid = ex.gid();
            let proc_uid = opts.uid.or_else(current_euid);
            if proc_uid.is_some_and(|u| ex_uid != u) {
                let chown_res = if let Some(ref mut hook) = opts.chown_file {
                    hook(&temp_path, ex_uid, ex_gid)
                } else {
                    std::os::unix::fs::chown(&temp_path, Some(ex_uid), Some(ex_gid))
                };
                if let Err(err) = chown_res {
                    return Err(SyncRefusedError::new(
                        &path_str,
                        SyncRefusalReason::Owner,
                        format!(
                            "is owned by another user and sync cannot keep that owner ({err}), so it was not written"
                        ),
                    )
                    .into());
                }
            }
        }

        if let Some(ref mut hook) = opts.after_temporary_written {
            hook().map_err(|err| {
                WriteAtomicError::Io(format!(
                    "{path_str}: could not be written ({})",
                    fs_reason(&err)
                ))
            })?;
        }

        if let Some(exp) = expected {
            assert_unchanged(path, exp)?;
        }

        let rename_res = if let Some(ref mut hook) = opts.rename_file {
            hook(&temp_path, &target)
        } else {
            fs::rename(&temp_path, &target)
        };
        if rename_res.is_err() {
            let _ = fs::remove_file(&temp_path);
        }

        match rename_res {
            Ok(()) => Ok(()),
            Err(err) if is_ebusy_or_exdev(&err) => {
                if let Some(exp) = expected {
                    assert_unchanged(path, exp)?;
                }
                fs::write(&target, content).map_err(|werr| {
                    WriteAtomicError::Io(format!(
                        "{path_str}: could not be written ({})",
                        fs_reason(&werr)
                    ))
                })
            }
            Err(err) => Err(WriteAtomicError::Io(format!(
                "{path_str}: could not be written ({})",
                fs_reason(&err)
            ))),
        }
    })();

    if res.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    res
}

/// Writes an exact backup copy of `original` next to `path` at `<path>.bak` preserving mode.
///
/// # Errors
///
/// Returns [`WriteAtomicError`] on inspect or atomic write failure.
pub fn write_backup(path: &Path, original: &str) -> Result<PathBuf, WriteAtomicError> {
    let target = write_target(path)?;
    #[cfg(unix)]
    let mode: Option<u32> = {
        use std::os::unix::fs::MetadataExt;
        Some(
            fs::metadata(&target)
                .map_err(|err| {
                    WriteAtomicError::Io(format!(
                        "{}: could not inspect for backup ({})",
                        path.display(),
                        fs_reason(&err)
                    ))
                })?
                .mode()
                & 0o7777,
        )
    };
    #[cfg(not(unix))]
    let mode: Option<u32> = None;

    let mut os = path.as_os_str().to_os_string();
    os.push(".bak");
    let backup_path = PathBuf::from(os);
    let mut opts = WriteFileOptions {
        mode,
        ..WriteFileOptions::default()
    };
    write_file_atomic(&backup_path, original, None, &mut opts)?;
    Ok(backup_path)
}

/// Writes `encoded` into `path` merging into existing modelled paths via [`render_native_config`]
/// and checking that the file did not change meanwhile.
///
/// # Errors
///
/// Returns [`WriteAtomicError`] on refusal or write error.
pub fn write_native_config(
    format: Format,
    path: &Path,
    encoded: &Value,
) -> Result<(), WriteAtomicError> {
    let path_str = path.to_string_lossy().into_owned();
    let current = read_if_present(path)?;
    let content = render_native_config(format, current.as_deref(), encoded, &path_str)?;
    if current.as_deref() != Some(content.as_str()) {
        let mut opts = WriteFileOptions::default();
        write_file_atomic(path, &content, Some(current.as_deref()), &mut opts)?;
    }
    Ok(())
}

/// Writes text to `path`, creating parent directories as needed (matching TS `writeJsonFile`).
///
/// # Errors
///
/// Returns an `io::Error` if creating parent directories or writing fails.
pub fn write_json_file(path: &Path, content: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)
}
