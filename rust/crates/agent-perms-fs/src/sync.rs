//! Permission policy sync — walk-up detection, merge, conflict/refusal checks, and atomic
//! multi-file write-back matching `src/sync.ts`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use agent_perms_core::CANONICAL_SCHEMA_URL;
use agent_perms_core::api::Format;
use agent_perms_core::compat::{AgentId, CodecError, UnsupportedCapabilityError, encode_for_agent};
use agent_perms_core::evaluate::{collect_rules, deduplicate_rules, most_restrictive_mode};
use agent_perms_core::schema::{
    AgentPermissionPolicy, Delegation, Network, OrderedMap, PermissionTiers, RoleTiers, Rule,
    Sandbox,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::agent_files::{
    CANONICAL_OWNED_KEYS, WriteAtomicError, WriteFileOptions, assert_unchanged, decode_native,
    has_extractor, native_config_path, native_file_names, native_payload, omp_global_config_path,
    parse_agent_file, parse_json, parse_native_json, read_if_present, render_native_config,
    uses_jsonc, validate_policy_value, write_backup, write_file_atomic,
};
use crate::jsonc::{edit_json_config, is_blank};
use crate::sync_error::{SyncRefusalReason, SyncRefusedError, SyncWriteError};

/// Top-level keys of the canonical file that `sync` owns; all other user keys are preserved.
pub const SYNC_OWNED_KEYS: &[&str] = CANONICAL_OWNED_KEYS;

/// Kind of filesystem change planned by [`sync`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeKind {
    /// Target file does not yet exist on disk.
    Create,
    /// Existing target file will be updated in place (via temp file + atomic rename).
    Update,
}

/// Planned modification to a single permission configuration file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileChange {
    /// Absolute path to the target file.
    pub path: PathBuf,
    /// Agent format (or `"canonical"`) owning `path`.
    pub agent: Format,
    /// `"create"` or `"update"`.
    pub kind: ChangeKind,
    /// Current file contents before sync (`None` when creating a new file).
    pub current: Option<String>,
    /// Proposed new file contents.
    pub proposed: String,
}

/// Options controlling [`sync`].
#[derive(Clone, Debug)]
pub struct SyncOptions {
    /// Starting working directory.
    pub cwd: PathBuf,
    /// Number of parent directories to ascend (`None` walks all the way to filesystem root).
    pub up: Option<usize>,
    /// Agents to include exclusively alongside `"canonical"`.
    pub with: Vec<AgentId>,
    /// Agents to exclude from discovery and write-back.
    pub without: Vec<AgentId>,
    /// Apply changes without interactive confirmation.
    pub yes: bool,
    /// Print diff preview without modifying any files on disk.
    pub dry_run: bool,
    /// Create missing native configuration files at `cwd`.
    pub create: bool,
    /// Emit discovered files and rule counts to stderr.
    pub verbose: bool,
    /// Write `.bak` backups before overwriting existing files (OMP always backs up).
    pub backup: bool,
    /// Directory containing Oh My Pi's global `config.yml`.
    pub omp_agent_dir: PathBuf,
    /// Whether to write Oh My Pi's global config when present or `--create` is set.
    pub omp_global: bool,
    /// Deduplication memory shared across daemon runs so unchanged warnings log once.
    pub warned: Option<Arc<Mutex<BTreeMap<String, String>>>>,
}

fn serialize_refused<S>(
    refused: &[UnsupportedCapabilityError],
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    let items: Vec<Value> = refused
        .iter()
        .map(|err| {
            let mut val = serde_json::to_value(err).map_err(serde::ser::Error::custom)?;
            if let Some(obj) = val.as_object_mut() {
                obj.insert(
                    "name".to_owned(),
                    Value::String("UnsupportedCapabilityError".to_owned()),
                );
                if !obj.contains_key("message") {
                    obj.insert("message".to_owned(), Value::String(err.to_string()));
                }
            }
            Ok(val)
        })
        .collect::<Result<Vec<_>, _>>()?;
    items.serialize(serializer)
}

/// Outcome returned by [`sync`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyncResult {
    /// Planned changes to canonical and native configs.
    pub changes: Vec<FileChange>,
    /// Whether changes were applied (also `true` when already in sync).
    pub applied: bool,
    /// Native agents whose codecs refused to lower the merged policy.
    #[serde(serialize_with = "serialize_refused")]
    pub refused: Vec<UnsupportedCapabilityError>,
    /// Whether changes were declined at the interactive confirmation prompt.
    pub aborted: bool,
}

/// Top-level error returned by [`sync`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncError {
    /// Sync refused to read or write a specific file before touching anything.
    Refused(SyncRefusedError),
    /// Atomic write failed partway through updating multiple targets.
    Write(SyncWriteError),
    /// Unexpected internal error.
    Other(String),
}

impl SyncError {
    /// Error class name matching TS error classes (`SyncRefusedError`, `SyncWriteError`, `Error`).
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Refused(err) => err.name(),
            Self::Write(err) => err.name(),
            Self::Other(_) => "Error",
        }
    }
}

impl fmt::Display for SyncError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused(err) => err.fmt(f),
            Self::Write(err) => err.fmt(f),
            Self::Other(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for SyncError {}

impl From<SyncRefusedError> for SyncError {
    fn from(value: SyncRefusedError) -> Self {
        Self::Refused(value)
    }
}

impl From<SyncWriteError> for SyncError {
    fn from(value: SyncWriteError) -> Self {
        Self::Write(value)
    }
}

impl From<WriteAtomicError> for SyncError {
    fn from(value: WriteAtomicError) -> Self {
        match value {
            WriteAtomicError::Refused(err) => Self::Refused(err),
            WriteAtomicError::Io(msg) => Self::Other(msg),
        }
    }
}

#[derive(Clone, Debug)]
struct AgentFile {
    agent: Format,
    path: PathBuf,
    local: bool,
}

/// Decoded policy paired with its discovered source file descriptor.
#[derive(Clone, Debug)]
struct DecodedSource {
    file: AgentFile,
    policy: AgentPermissionPolicy,
}

const SYNC_FORMATS: [Format; 7] = [
    Format::Canonical,
    Format::Agent(AgentId::ClaudeCode),
    Format::Agent(AgentId::Codex),
    Format::Agent(AgentId::Opencode),
    Format::Agent(AgentId::Crush),
    Format::Agent(AgentId::Omp),
    Format::Agent(AgentId::Kiro),
];

fn detect_files(dir: &Path) -> Vec<AgentFile> {
    let mut found = Vec::new();
    for fmt in SYNC_FORMATS {
        for name in native_file_names(fmt) {
            let main = dir.join(name);
            if main.exists() {
                found.push(AgentFile {
                    agent: fmt,
                    path: main,
                    local: false,
                });
            }
        }
        if let Some(local_name) = crate::agent_files::local_file_name(fmt) {
            let local = dir.join(local_name);
            if local.exists() {
                found.push(AgentFile {
                    agent: fmt,
                    path: local,
                    local: true,
                });
            }
        }
    }
    found
}

fn collect_files(cwd: &Path, up: Option<usize>) -> Vec<AgentFile> {
    let mut files = Vec::new();
    let abs_cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut current: Option<&Path> = Some(abs_cwd.as_path());
    let mut remaining = up.map_or(usize::MAX, |n| n.saturating_add(1));

    while remaining > 0
        && let Some(dir) = current
    {
        files.extend(detect_files(dir));
        remaining -= 1;
        current = dir.parent();
    }
    files
}

fn make_note(
    warned: Option<&Arc<Mutex<BTreeMap<String, String>>>>,
    path: &str,
    reason: &str,
    content: Option<&str>,
    stderr: &mut dyn Write,
) {
    let text = if reason.starts_with(path) {
        reason.to_owned()
    } else {
        format!("{path}: {reason}")
    };
    let digest = match content {
        Some(c) => format!("{:x}", Sha256::digest(c.as_bytes())),
        None => String::new(),
    };
    let key = format!("{text}\0{digest}");
    if let Some(mem) = warned
        && let Ok(mut map) = mem.lock()
    {
        if map.get(path).is_some_and(|prev| prev == &key) {
            return;
        }
        map.insert(path.to_owned(), key);
    }
    let _ = writeln!(stderr, "warning: {text}");
}

fn read_file_required(path: &Path) -> Result<String, SyncRefusedError> {
    match read_if_present(path)? {
        Some(c) => Ok(c),
        None => Err(SyncRefusedError::new(
            path.to_string_lossy().into_owned(),
            SyncRefusalReason::Unreadable,
            "vanished while it was being read",
        )),
    }
}

fn read_and_decode(
    file: &AgentFile,
    agent_filter: Option<&BTreeSet<String>>,
    write_paths: &BTreeSet<PathBuf>,
    warned: Option<&Arc<Mutex<BTreeMap<String, String>>>>,
    stderr: &mut dyn Write,
) -> Result<Option<DecodedSource>, SyncRefusedError> {
    if let Some(filter) = agent_filter
        && !filter.contains(file.agent.as_str())
        && file.agent != Format::Canonical
    {
        return Ok(None);
    }

    if file.agent != Format::Canonical && !has_extractor(file.agent) {
        return Ok(None);
    }

    let path_str = file.path.to_string_lossy().into_owned();
    let writes = !file.local && write_paths.contains(&file.path);

    let unusable = |reason_code: SyncRefusalReason,
                    reason: &str,
                    content: Option<&str>,
                    stderr: &mut dyn Write|
     -> Result<Option<DecodedSource>, SyncRefusedError> {
        if writes {
            let detail = reason
                .strip_prefix(&format!("{path_str}: "))
                .unwrap_or(reason);
            return Err(SyncRefusedError::new(&path_str, reason_code, detail));
        }
        make_note(
            warned,
            &path_str,
            &format!("{reason} (left out of the merge)"),
            content,
            stderr,
        );
        Ok(None)
    };

    let content = match read_file_required(&file.path) {
        Ok(c) => c,
        Err(err) => {
            if writes {
                return Err(err);
            }
            make_note(
                warned,
                &path_str,
                &format!("{err} (left out of the merge)"),
                None,
                stderr,
            );
            return Ok(None);
        }
    };

    if is_blank(&content) {
        return Ok(None);
    }

    match file.agent {
        Format::Agent(AgentId::Omp) => {
            let parsed = parse_agent_file(Some(Format::Agent(AgentId::Omp)), &content, &path_str);
            let Some(val) = parsed.value else {
                return unusable(
                    SyncRefusalReason::InvalidFormat,
                    parsed.error.as_deref().unwrap_or("invalid YAML"),
                    Some(&content),
                    stderr,
                );
            };
            let decoded = decode_native(AgentId::Omp, &val);
            let Some(policy) = decoded.value else {
                return unusable(
                    SyncRefusalReason::Undecodable,
                    decoded.error.as_deref().unwrap_or("undecodable OMP config"),
                    Some(&content),
                    stderr,
                );
            };
            Ok(Some(DecodedSource {
                file: file.clone(),
                policy,
            }))
        }
        Format::Canonical => {
            let parsed = parse_json(&content, Some(&path_str));
            let Some(val) = parsed.value else {
                return unusable(
                    SyncRefusalReason::InvalidFormat,
                    parsed.error.as_deref().unwrap_or("invalid JSON"),
                    Some(&content),
                    stderr,
                );
            };
            match validate_policy_value(&val) {
                agent_perms_core::schema::PolicyValidation::Ok(policy) => Ok(Some(DecodedSource {
                    file: file.clone(),
                    policy: *policy,
                })),
                agent_perms_core::schema::PolicyValidation::Err { error, .. } => unusable(
                    SyncRefusalReason::Undecodable,
                    &error,
                    Some(&content),
                    stderr,
                ),
            }
        }
        Format::Agent(agent) => {
            let parsed = parse_native_json(&content, &path_str, uses_jsonc(file.agent));
            let Some(val) = parsed.value else {
                make_note(
                    warned,
                    &path_str,
                    &format!(
                        "{} (left out of the merge)",
                        parsed.error.as_deref().unwrap_or("invalid JSON")
                    ),
                    Some(&content),
                    stderr,
                );
                return Ok(None);
            };
            if native_payload(agent, &val).is_none() {
                return Ok(None);
            }
            let decoded = decode_native(agent, &val);
            let Some(policy) = decoded.value else {
                return unusable(
                    SyncRefusalReason::Undecodable,
                    decoded
                        .error
                        .as_deref()
                        .unwrap_or("undecodable native config"),
                    Some(&content),
                    stderr,
                );
            };
            Ok(Some(DecodedSource {
                file: file.clone(),
                policy,
            }))
        }
    }
}

fn push_unique(vec: &mut Vec<String>, item: String) {
    if !vec.contains(&item) {
        vec.push(item);
    }
}

fn merge_delegation(a: Option<&Delegation>, b: &Delegation) -> Delegation {
    let mut merged = a.cloned().unwrap_or_default();
    if b.bubble_up.is_some() {
        merged.bubble_up = b.bubble_up;
    }
    if let Some(ref b_agents) = b.agents {
        let map = merged.agents.get_or_insert_with(BTreeMap::new);
        for (k, v) in b_agents {
            map.insert(k.clone(), v.clone());
        }
    }

    merged.max_depth = match (a.and_then(|x| x.max_depth), b.max_depth) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    };

    let mut barred: Vec<String> = Vec::new();
    if let Some(prev) = a.and_then(|x| x.non_delegable.as_ref()) {
        for item in prev {
            push_unique(&mut barred, item.clone());
        }
    }
    if let Some(next) = b.non_delegable.as_ref() {
        for item in next {
            push_unique(&mut barred, item.clone());
        }
    }
    if !barred.is_empty() {
        merged.non_delegable = Some(barred);
    }

    merged
}

fn merge_sandbox(a: Option<&Sandbox>, b: &Sandbox) -> Sandbox {
    let mut merged = a.cloned().unwrap_or_default();
    if b.mode.is_some() {
        merged.mode = b.mode;
    }
    if b.writable_roots.is_some() {
        merged.writable_roots = b.writable_roots.clone();
    }
    if b.network_access.is_some() {
        merged.network_access = b.network_access;
    }
    merged
}

fn merge_network(a: Option<&Network>, b: &Network) -> Network {
    let mut merged = a.cloned().unwrap_or_default();
    if b.enabled.is_some() {
        merged.enabled = b.enabled;
    }
    if let Some(ref b_doms) = b.domains {
        let target = merged.domains.get_or_insert_with(OrderedMap::new);
        for (k, v) in b_doms.iter() {
            target.insert(k.to_owned(), *v);
        }
    }
    merged
}

fn merge_role_tiers(acc: &mut RoleTiers, add: &RoleTiers) {
    if let Some(ref d) = add.deny {
        let dst = acc.deny.get_or_insert_with(Vec::new);
        for s in d {
            push_unique(dst, s.clone());
        }
    }
    if let Some(ref a) = add.ask {
        let dst = acc.ask.get_or_insert_with(Vec::new);
        for s in a {
            push_unique(dst, s.clone());
        }
    }
    if let Some(ref a) = add.allow {
        let dst = acc.allow.get_or_insert_with(Vec::new);
        for s in a {
            push_unique(dst, s.clone());
        }
    }
}

fn merge_policies(sources: &[DecodedSource]) -> AgentPermissionPolicy {
    if sources.is_empty() {
        return AgentPermissionPolicy::default();
    }

    let mut default_mode = None;
    let mut all_rules: Vec<Rule> = Vec::new();
    let mut additional_directories: Vec<String> = Vec::new();
    let mut sandbox: Option<Sandbox> = None;
    let mut network: Option<Network> = None;
    let mut profiles: Option<BTreeMap<String, _>> = None;
    let mut active_profile: Option<String> = None;
    let mut delegation: Option<Delegation> = None;
    let mut env: Option<BTreeMap<String, String>> = None;
    let mut roles_entries: Vec<(String, RoleTiers)> = Vec::new();

    for source in sources {
        let policy = &source.policy;
        default_mode = most_restrictive_mode(default_mode, policy.default_mode);

        let rules_only_policy = AgentPermissionPolicy {
            rules: policy.rules.clone(),
            permissions: policy.permissions.clone(),
            ..AgentPermissionPolicy::default()
        };
        all_rules.extend(collect_rules(&rules_only_policy));

        if let Some(ref policy_roles) = policy.roles {
            for (role, tiers) in policy_roles.iter() {
                if let Some((_, existing)) = roles_entries.iter_mut().find(|(k, _)| k == role) {
                    merge_role_tiers(existing, tiers);
                } else {
                    let mut initial = RoleTiers::default();
                    merge_role_tiers(&mut initial, tiers);
                    roles_entries.push((role.to_owned(), initial));
                }
            }
        }

        if let Some(dirs) = policy
            .permissions
            .as_ref()
            .and_then(|p| p.additional_directories.as_ref())
        {
            for dir in dirs {
                push_unique(&mut additional_directories, dir.clone());
            }
        }

        if let Some(ref sb) = policy.sandbox {
            sandbox = Some(merge_sandbox(sandbox.as_ref(), sb));
        }
        if let Some(ref net) = policy.network {
            network = Some(merge_network(network.as_ref(), net));
        }
        if let Some(ref profs) = policy.profiles {
            let map = profiles.get_or_insert_with(BTreeMap::new);
            for (k, v) in profs {
                map.insert(k.clone(), v.clone());
            }
        }
        if let Some(ref ap) = policy.active_profile {
            active_profile = Some(ap.clone());
        }
        if let Some(ref del) = policy.delegation {
            delegation = Some(merge_delegation(delegation.as_ref(), del));
        }
        if let Some(ref e) = policy.env {
            let map = env.get_or_insert_with(BTreeMap::new);
            for (k, v) in e {
                map.insert(k.clone(), v.clone());
            }
        }
    }

    let deduped_rules = deduplicate_rules(&all_rules);
    let mut out = AgentPermissionPolicy {
        default_mode,
        sandbox,
        network,
        active_profile,
        delegation,
        ..AgentPermissionPolicy::default()
    };
    if !deduped_rules.is_empty() {
        out.rules = Some(deduped_rules);
    }
    if !additional_directories.is_empty() {
        out.permissions = Some(PermissionTiers {
            additional_directories: Some(additional_directories),
            ..PermissionTiers::default()
        });
    }
    if profiles.as_ref().is_some_and(|p| !p.is_empty()) {
        out.profiles = profiles;
    }
    if !roles_entries.is_empty() {
        out.roles = Some(roles_entries.into_iter().collect());
    }
    if env.as_ref().is_some_and(|e| !e.is_empty()) {
        out.env = env;
    }
    out
}

fn rule_keys(rules: &[Rule]) -> Vec<String> {
    let mut keys: Vec<String> = rules
        .iter()
        .filter_map(|r| serde_json::to_string(r).ok())
        .collect();
    keys.sort();
    keys
}

/// Renders the canonical `.agents/permissions.json` contents after a merge.
///
/// # Errors
///
/// Returns [`SyncRefusedError`] when an existing file cannot be parsed or contains duplicate owned
/// keys.
pub fn render_canonical(
    current: Option<&str>,
    merged: &AgentPermissionPolicy,
    own: Option<&AgentPermissionPolicy>,
    path: &str,
) -> Result<String, SyncRefusedError> {
    let merged_val = serde_json::to_value(merged).map_err(|err| {
        SyncRefusedError::new(path, SyncRefusalReason::InvalidFormat, err.to_string())
    })?;

    if current.is_none_or(is_blank) {
        let mut obj = Map::new();
        obj.insert(
            "$schema".to_owned(),
            Value::String(CANONICAL_SCHEMA_URL.to_owned()),
        );
        if let Value::Object(map) = merged_val {
            for (k, v) in map {
                obj.insert(k, v);
            }
        }
        let mut rendered = serde_json::to_string_pretty(&Value::Object(obj)).map_err(|err| {
            SyncRefusedError::new(path, SyncRefusalReason::InvalidFormat, err.to_string())
        })?;
        rendered.push('\n');
        return Ok(rendered);
    }

    let rules_unchanged = own.is_some_and(|o| {
        let own_policy = AgentPermissionPolicy {
            rules: o.rules.clone(),
            permissions: o.permissions.clone(),
            ..AgentPermissionPolicy::default()
        };
        let own_deduped = deduplicate_rules(&collect_rules(&own_policy));
        let merged_rules = merged.rules.as_deref().unwrap_or(&[]);
        rule_keys(&own_deduped) == rule_keys(merged_rules)
    });

    let mut owned_paths: Vec<Vec<&str>> = Vec::new();
    for &key in SYNC_OWNED_KEYS {
        if key == "rules" {
            if !rules_unchanged {
                owned_paths.push(vec![key]);
            }
        } else if key == "permissions" {
            if rules_unchanged {
                owned_paths.push(vec![key, "additionalDirectories"]);
            } else {
                owned_paths.push(vec![key]);
            }
        } else {
            owned_paths.push(vec![key]);
        }
    }
    let slice_paths: Vec<&[&str]> = owned_paths.iter().map(Vec::as_slice).collect();
    edit_json_config(current, &merged_val, &slice_paths, false, path)
}

struct WriteTarget {
    agent: Format,
    path: PathBuf,
    encoded: Option<Value>,
    own: Option<AgentPermissionPolicy>,
    exists: bool,
}

impl WriteTarget {
    fn render(
        &self,
        current: Option<&str>,
        merged: &AgentPermissionPolicy,
    ) -> Result<String, SyncRefusedError> {
        let path_str = self.path.to_string_lossy().into_owned();
        match self.agent {
            Format::Canonical => render_canonical(current, merged, self.own.as_ref(), &path_str),
            Format::Agent(_) => {
                let Some(ref encoded) = self.encoded else {
                    return Err(SyncRefusedError::new(
                        path_str,
                        SyncRefusalReason::InvalidFormat,
                        "missing encoded native payload",
                    ));
                };
                render_native_config(self.agent, current, encoded, &path_str)
            }
        }
    }
}

fn compute_write_targets(
    abs_cwd: &Path,
    merged: &AgentPermissionPolicy,
    sources: &[DecodedSource],
    agent_filter: Option<&BTreeSet<String>>,
    create: bool,
    omp_global_path: Option<&Path>,
) -> Result<(Vec<WriteTarget>, Vec<UnsupportedCapabilityError>), SyncError> {
    let mut targets = Vec::new();
    let mut refused = Vec::new();

    let canonical_path = abs_cwd.join(".agents").join("permissions.json");
    if agent_filter.is_none_or(|f| f.contains("canonical")) {
        let own = sources
            .iter()
            .find(|s| {
                s.file.agent == Format::Canonical && !s.file.local && s.file.path == canonical_path
            })
            .map(|s| s.policy.clone());
        let exists = canonical_path.exists();
        targets.push(WriteTarget {
            agent: Format::Canonical,
            path: canonical_path,
            encoded: None,
            own,
            exists,
        });
    }

    for &agent in AgentId::ALL {
        if let Some(filter) = agent_filter
            && !filter.contains(agent.as_str())
        {
            continue;
        }
        if matches!(agent, AgentId::Codex | AgentId::Crush) {
            continue;
        }

        let fmt = Format::Agent(agent);
        let file_path = native_config_path(abs_cwd, fmt);
        let file_exists = file_path.exists();
        if !file_exists && !create {
            continue;
        }
        let has_source = sources.iter().any(|s| s.file.agent == fmt);
        if !has_source && !create {
            continue;
        }

        match encode_for_agent(agent, merged) {
            Ok(encoded) => targets.push(WriteTarget {
                agent: fmt,
                path: file_path,
                encoded: Some(encoded),
                own: None,
                exists: file_exists,
            }),
            Err(CodecError::UnsupportedCapability(err)) => refused.push(err),
            Err(err) => return Err(SyncError::Other(err.to_string())),
        }
    }

    if let Some(global_path) = omp_global_path
        && agent_filter.is_none_or(|f| f.contains("omp"))
        && (global_path.exists() || create)
        && !refused.iter().any(|r| r.agent == "omp")
    {
        match encode_for_agent(AgentId::Omp, merged) {
            Ok(encoded) => {
                let exists = global_path.exists();
                targets.push(WriteTarget {
                    agent: Format::Agent(AgentId::Omp),
                    path: global_path.to_path_buf(),
                    encoded: Some(encoded),
                    own: None,
                    exists,
                });
            }
            Err(CodecError::UnsupportedCapability(err)) => refused.push(err),
            Err(err) => return Err(SyncError::Other(err.to_string())),
        }
    }

    Ok((targets, refused))
}

fn same_data(agent: Format, current: &str, proposed: &str) -> bool {
    if agent == Format::Agent(AgentId::Omp) {
        let a = parse_agent_file(Some(Format::Agent(AgentId::Omp)), current, "current");
        let b = parse_agent_file(Some(Format::Agent(AgentId::Omp)), proposed, "proposed");
        if a.ok && b.ok {
            return serde_json::to_string(&a.value).ok() == serde_json::to_string(&b.value).ok();
        }
        return current == proposed;
    }
    let a = parse_native_json(current, "current", true);
    let b = parse_native_json(proposed, "proposed", true);
    if a.ok && b.ok {
        return serde_json::to_string(&a.value).ok() == serde_json::to_string(&b.value).ok();
    }
    current == proposed
}

fn format_change(change: &FileChange) -> String {
    let kind = match change.kind {
        ChangeKind::Create => "+",
        ChangeKind::Update => "~",
    };
    let mut output = format!("{kind} {}: {}\n", change.agent, change.path.display());

    if change.kind == ChangeKind::Create {
        output.push_str("  (new file)\n");
        let lines: Vec<&str> = change.proposed.split('\n').collect();
        for line in lines.iter().take(10) {
            output.push_str("  ");
            output.push_str(line);
            output.push('\n');
        }
        if lines.len() > 10 {
            output.push_str("  ...\n");
        }
    } else {
        let current_lines: Vec<&str> = change
            .current
            .as_deref()
            .unwrap_or("")
            .split('\n')
            .collect();
        let proposed_lines: Vec<&str> = change.proposed.split('\n').collect();

        let added: Vec<&str> = proposed_lines
            .iter()
            .copied()
            .filter(|l| !current_lines.contains(l))
            .collect();
        let removed: Vec<&str> = current_lines
            .iter()
            .copied()
            .filter(|l| !proposed_lines.contains(l))
            .collect();

        for line in removed.iter().take(20) {
            if !line.trim().is_empty() {
                output.push_str("  - ");
                output.push_str(line);
                output.push('\n');
            }
        }
        for line in added.iter().take(20) {
            if !line.trim().is_empty() {
                output.push_str("  + ");
                output.push_str(line);
                output.push('\n');
            }
        }
        if added.len() > 20 || removed.len() > 20 {
            output.push_str(&format!(
                "  ... ({} additions, {} removals)\n",
                added.len(),
                removed.len()
            ));
        }
    }
    output
}

fn build_agent_filter(with: &[AgentId], without: &[AgentId]) -> Option<BTreeSet<String>> {
    if !with.is_empty() {
        let mut filter = BTreeSet::new();
        for &a in with {
            filter.insert(a.as_str().to_owned());
        }
        filter.insert("canonical".to_owned());
        return Some(filter);
    }
    if !without.is_empty() {
        let excluded: BTreeSet<&'static str> = without.iter().map(|a| a.as_str()).collect();
        let mut filter = BTreeSet::new();
        filter.insert("canonical".to_owned());
        for &a in AgentId::ALL {
            if !excluded.contains(a.as_str()) {
                filter.insert(a.as_str().to_owned());
            }
        }
        return Some(filter);
    }
    None
}

fn read_stdin_line() -> String {
    let stdin = std::io::stdin();
    let mut line = String::new();
    let _ = stdin.lock().read_line(&mut line);
    line.trim().to_owned()
}

/// Runs bidirectional multi-agent permission policy sync writing prompts and diagnostics to
/// process stderr and reading confirmation from stdin.
///
/// # Errors
///
/// Returns [`SyncError::Refused`] when any source or target file cannot be safely read/written, or
/// [`SyncError::Write`] when writing multiple targets fails partway through.
pub fn sync(options: &SyncOptions) -> Result<SyncResult, SyncError> {
    let mut stderr = std::io::stderr();
    sync_with_io(options, &mut stderr, &mut read_stdin_line)
}

/// Testable implementation of [`sync`] accepting injectable stderr writer and confirmation line
/// reader.
///
/// # Errors
///
/// Same errors as [`sync`].
pub fn sync_with_io(
    options: &SyncOptions,
    stderr: &mut dyn Write,
    confirm: &mut dyn FnMut() -> String,
) -> Result<SyncResult, SyncError> {
    let agent_filter = build_agent_filter(&options.with, &options.without);
    let abs_cwd = std::path::absolute(&options.cwd).unwrap_or_else(|_| options.cwd.clone());
    let mut files = collect_files(&abs_cwd, options.up);
    let omp_global_path = omp_global_config_path(&options.omp_agent_dir);

    if agent_filter.as_ref().is_none_or(|f| f.contains("omp"))
        && omp_global_path.exists()
        && !files.iter().any(|f| f.path == omp_global_path)
    {
        files.push(AgentFile {
            agent: Format::Agent(AgentId::Omp),
            path: omp_global_path.clone(),
            local: false,
        });
    }

    let mut write_paths = BTreeSet::new();
    write_paths.insert(abs_cwd.join(".agents").join("permissions.json"));
    for fmt in SYNC_FORMATS {
        if fmt != Format::Canonical && has_extractor(fmt) {
            for name in native_file_names(fmt) {
                write_paths.insert(abs_cwd.join(name));
            }
        }
    }
    if options.omp_global {
        write_paths.insert(omp_global_path.clone());
    }

    let warned = options.warned.as_ref();
    // Warn when multiple filenames for the same format exist in the same directory.
    let dirs: BTreeSet<PathBuf> = files
        .iter()
        .filter_map(|f| f.path.parent().map(Path::to_path_buf))
        .collect();
    for fmt in SYNC_FORMATS {
        let names = native_file_names(fmt);
        if names.len() < 2 {
            continue;
        }
        for dir in &dirs {
            let present: Vec<PathBuf> = names
                .iter()
                .map(|n| dir.join(n))
                .filter(|candidate| files.iter().any(|f| f.agent == fmt && &f.path == candidate))
                .collect();
            if present.len() > 1 {
                let first_str = present[0].to_string_lossy().into_owned();
                let joined = present
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join(" and ");
                make_note(
                    warned,
                    &first_str,
                    &format!(
                        "{joined} both exist; the first takes precedence and is the one sync edits, but the agent applies both"
                    ),
                    None,
                    stderr,
                );
            }
        }
    }

    if files.is_empty() {
        let _ = writeln!(
            stderr,
            "No permission configs found. Create .agents/permissions.json to get started."
        );
        return Ok(SyncResult {
            changes: Vec::new(),
            applied: false,
            refused: Vec::new(),
            aborted: false,
        });
    }

    if options.verbose {
        let _ = writeln!(stderr, "Detected config files:");
        for f in &files {
            let local_tag = if f.local { " (local, read-only)" } else { "" };
            let _ = writeln!(stderr, "  {}: {}{local_tag}", f.agent, f.path.display());
        }
        let _ = writeln!(stderr);
    }

    let mut sources = Vec::new();
    for file in &files {
        if let Some(decoded) =
            read_and_decode(file, agent_filter.as_ref(), &write_paths, warned, stderr)?
        {
            if options.verbose {
                let rules = collect_rules(&decoded.policy);
                let mode_str = decoded
                    .policy
                    .default_mode
                    .map_or("standard", |m| m.as_str());
                let _ = writeln!(
                    stderr,
                    "  {} ({}): {} rules, mode={mode_str}",
                    file.agent,
                    file.path.display(),
                    rules.len()
                );
            }
            sources.push(decoded);
        }
    }

    if sources.is_empty() {
        let _ = writeln!(stderr, "No readable permission configs found.");
        return Ok(SyncResult {
            changes: Vec::new(),
            applied: false,
            refused: Vec::new(),
            aborted: false,
        });
    }

    let merged = merge_policies(&sources);
    if options.verbose {
        let rules = collect_rules(&merged);
        let mode_str = merged.default_mode.map_or("standard", |m| m.as_str());
        let _ = writeln!(stderr, "\nMerged: {} rules, mode={mode_str}", rules.len());
    }

    let omp_global_opt = options.omp_global.then_some(omp_global_path.as_path());
    let (targets, refused) = compute_write_targets(
        &abs_cwd,
        &merged,
        &sources,
        agent_filter.as_ref(),
        options.create,
        omp_global_opt,
    )?;

    if !refused.is_empty() {
        for err in &refused {
            let _ = writeln!(stderr, "error: {}", err.message);
        }
        let _ = writeln!(
            stderr,
            "Nothing was written. Fix the rules above, or leave the agent out with --without."
        );
        return Ok(SyncResult {
            changes: Vec::new(),
            applied: false,
            refused,
            aborted: false,
        });
    }

    if targets.is_empty() {
        let _ = writeln!(stderr, "No write targets.");
        return Ok(SyncResult {
            changes: Vec::new(),
            applied: false,
            refused: Vec::new(),
            aborted: false,
        });
    }

    let mut changes = Vec::new();
    for target in targets {
        let current = if target.exists {
            read_if_present(&target.path)?
        } else {
            None
        };
        let proposed = target.render(current.as_deref(), &merged)?;
        if let Some(ref cur) = current {
            if same_data(target.agent, cur, &proposed) {
                continue;
            }
        } else if proposed.is_empty() {
            continue;
        }
        changes.push(FileChange {
            path: target.path,
            agent: target.agent,
            kind: if target.exists {
                ChangeKind::Update
            } else {
                ChangeKind::Create
            },
            current,
            proposed,
        });
    }

    if changes.is_empty() {
        let _ = writeln!(stderr, "Already in sync — no changes needed.");
        return Ok(SyncResult {
            changes: Vec::new(),
            applied: true,
            refused: Vec::new(),
            aborted: false,
        });
    }

    let _ = writeln!(stderr, "\nChanges:\n");
    for change in &changes {
        let _ = writeln!(stderr, "{}", format_change(change));
    }

    if options.dry_run {
        let _ = writeln!(stderr, "(dry run — no changes written)");
        return Ok(SyncResult {
            changes,
            applied: false,
            refused: Vec::new(),
            aborted: false,
        });
    }

    if !options.yes {
        let _ = write!(stderr, "Apply these changes? [y/N] ");
        let _ = stderr.flush();
        let answer = confirm().trim().to_ascii_lowercase();
        if answer != "y" && answer != "yes" {
            let _ = writeln!(stderr, "Aborted.");
            return Ok(SyncResult {
                changes,
                applied: false,
                refused: Vec::new(),
                aborted: true,
            });
        }
    }

    for change in &changes {
        assert_unchanged(&change.path, change.current.as_deref())?;
    }

    let mut written: Vec<String> = Vec::new();
    for (idx, change) in changes.iter().enumerate() {
        let write_attempt = (|| -> Result<(), WriteAtomicError> {
            if (options.backup || change.agent == Format::Agent(AgentId::Omp))
                && let Some(ref cur) = change.current
            {
                write_backup(&change.path, cur)?;
            }
            let mut write_opts = WriteFileOptions::default();
            write_file_atomic(
                &change.path,
                &change.proposed,
                Some(change.current.as_deref()),
                &mut write_opts,
            )
        })();

        if let Err(err) = write_attempt {
            let not_written: Vec<String> = changes[idx..]
                .iter()
                .map(|c| c.path.to_string_lossy().into_owned())
                .collect();
            return Err(SyncError::Write(SyncWriteError::new(
                err.to_string(),
                written,
                not_written,
            )));
        }
        written.push(change.path.to_string_lossy().into_owned());
    }

    let _ = writeln!(stderr, "Applied {} change(s).", changes.len());
    Ok(SyncResult {
        changes,
        applied: true,
        refused: Vec::new(),
        aborted: false,
    })
}
