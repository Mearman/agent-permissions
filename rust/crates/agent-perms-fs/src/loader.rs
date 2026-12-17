//! Permission policy loader — walk-up discovery, layered ceiling merge, and filesystem watch
//! matching `src/loader.ts`.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use agent_perms_core::api::Format;
use agent_perms_core::compat::AgentId;
use agent_perms_core::evaluate::{
    PermissionPolicy, PolicyLayerInput, map_mode, merge_layer_policies,
};
use agent_perms_core::schema::{AgentPermissionPolicy, CompatAgentId, UpLimit};
use serde_json::{Map, Value};

use crate::agent_files::{
    decode_native, has_extractor, local_file_name, native_file_names, parse_agent_file, parse_json,
    parse_native_json, uses_jsonc, validate_policy_value,
};
use crate::jsonc::is_blank;
use crate::sync_error::SyncRefusalReason;

const RELOAD_DEBOUNCE: Duration = Duration::from_millis(50);
const POLL_INTERVAL: Duration = Duration::from_millis(20);

/// Options passed to [`load_policy`] and [`watch_policy`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyLoadOptions {
    /// Starting directory for walk-up layer discovery.
    pub cwd: PathBuf,
}

/// Error raised by [`load_policy`] (and passed to [`watch_policy`] error callback) when a layer
/// file exists on disk but cannot be read, parsed, or validated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PolicyLoadError {
    /// Diagnostic messages for every unusable layer file found.
    pub failures: Vec<String>,
}

impl PolicyLoadError {
    /// Constructs a [`PolicyLoadError`] from collected failure messages.
    #[must_use]
    pub fn new(failures: Vec<String>) -> Self {
        Self { failures }
    }

    /// Error class name matching TS `PolicyLoadError`.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        "PolicyLoadError"
    }
}

impl fmt::Display for PolicyLoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "policy files could not be used:\n  {}",
            self.failures.join("\n  ")
        )
    }
}

impl std::error::Error for PolicyLoadError {}

#[derive(Clone, Debug)]
struct DiscoveredFile {
    format: Format,
    path: PathBuf,
}

#[derive(Clone, Debug)]
struct DecodedLayer {
    file: DiscoveredFile,
    policy: AgentPermissionPolicy,
}

fn compat_agent_str(c: CompatAgentId) -> &'static str {
    match c {
        CompatAgentId::ClaudeCode => "claude-code",
        CompatAgentId::Codex => "codex",
        CompatAgentId::Kiro => "kiro",
        CompatAgentId::Opencode => "opencode",
        CompatAgentId::Crush => "crush",
    }
}

const DISCOVERY_FORMATS: [Format; 7] = [
    Format::Canonical,
    Format::Agent(AgentId::ClaudeCode),
    Format::Agent(AgentId::Codex),
    Format::Agent(AgentId::Opencode),
    Format::Agent(AgentId::Crush),
    Format::Agent(AgentId::Omp),
    Format::Agent(AgentId::Kiro),
];

fn format_key(fmt: Format) -> &'static str {
    fmt.as_str()
}

fn resolve_discovery_config(
    canonical_layers: &[DecodedLayer],
) -> (Option<usize>, BTreeSet<String>) {
    let mut up: Option<usize> = None;
    let mut with_agents = BTreeSet::new();
    let mut without_agents = BTreeSet::new();

    for layer in canonical_layers {
        if let Some(u) = layer.policy.up
            && up.is_none()
        {
            up = match u {
                UpLimit::All => None,
                UpLimit::Depth(n) => Some(usize::try_from(n).unwrap_or(usize::MAX)),
            };
        }
        if let Some(ref w) = layer.policy.with {
            for a in w {
                with_agents.insert(compat_agent_str(*a).to_owned());
            }
        }
        if let Some(ref wo) = layer.policy.without {
            for a in wo {
                without_agents.insert(compat_agent_str(*a).to_owned());
            }
        }
    }

    let mut filter = BTreeSet::new();
    let all_agents: Vec<&'static str> = AgentId::ALL.iter().map(|a| a.as_str()).collect();
    if !with_agents.is_empty() && !without_agents.is_empty() {
        filter.insert("canonical".to_owned());
        filter.extend(with_agents.iter().cloned());
        for a in &all_agents {
            if !without_agents.contains(*a) {
                filter.insert((*a).to_owned());
            }
        }
    } else if !with_agents.is_empty() {
        filter.insert("canonical".to_owned());
        filter.extend(with_agents);
    } else if !without_agents.is_empty() {
        filter.insert("canonical".to_owned());
        for a in &all_agents {
            if !without_agents.contains(*a) {
                filter.insert((*a).to_owned());
            }
        }
    } else {
        filter.insert("canonical".to_owned());
    }

    (up, filter)
}

fn discover_files(
    cwd: &Path,
    up: Option<usize>,
    agent_filter: Option<&BTreeSet<String>>,
) -> Vec<DiscoveredFile> {
    let mut dir_buckets: Vec<Vec<DiscoveredFile>> = Vec::new();
    let abs_cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut current: Option<&Path> = Some(abs_cwd.as_path());
    let mut remaining = up.map_or(usize::MAX, |n| n.saturating_add(1));

    while remaining > 0
        && let Some(dir) = current
    {
        let mut bucket = Vec::new();
        for fmt in DISCOVERY_FORMATS {
            if let Some(filter) = agent_filter
                && !filter.contains(format_key(fmt))
            {
                continue;
            }
            if fmt != Format::Canonical && !has_extractor(fmt) {
                continue;
            }
            for name in native_file_names(fmt) {
                let main = dir.join(name);
                if main.exists() {
                    bucket.push(DiscoveredFile {
                        format: fmt,
                        path: main,
                    });
                }
            }
            if let Some(local_name) = local_file_name(fmt) {
                let local = dir.join(local_name);
                if local.exists() {
                    bucket.push(DiscoveredFile {
                        format: fmt,
                        path: local,
                    });
                }
            }
        }
        dir_buckets.push(bucket);
        remaining -= 1;
        current = dir.parent();
    }

    dir_buckets.reverse();
    dir_buckets.into_iter().flatten().collect()
}

enum ReadResult {
    Layer(Box<DecodedLayer>),
    Absent,
    Failure(String),
}

fn read_layer(file: &DiscoveredFile) -> ReadResult {
    let path_str = file.path.to_string_lossy().into_owned();
    let bytes = match fs::read(&file.path) {
        Ok(b) => b,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return ReadResult::Absent,
        Err(_) => {
            return if file.path.exists() {
                ReadResult::Failure(format!("{path_str} could not be read"))
            } else {
                ReadResult::Absent
            };
        }
    };
    let Ok(content) = String::from_utf8(bytes) else {
        return ReadResult::Failure(format!(
            "{path_str} is not valid UTF-8 ({})",
            SyncRefusalReason::NotUtf8
        ));
    };

    if is_blank(&content) {
        return ReadResult::Layer(Box::new(DecodedLayer {
            file: file.clone(),
            policy: AgentPermissionPolicy::default(),
        }));
    }

    match file.format {
        Format::Canonical => {
            let parsed = parse_json(&content, Some(&path_str));
            let Some(val) = parsed.value else {
                return ReadResult::Failure(
                    parsed
                        .error
                        .unwrap_or_else(|| format!("{path_str}: invalid JSON")),
                );
            };
            match validate_policy_value(&val) {
                agent_perms_core::schema::PolicyValidation::Ok(policy) => {
                    ReadResult::Layer(Box::new(DecodedLayer {
                        file: file.clone(),
                        policy: *policy,
                    }))
                }
                agent_perms_core::schema::PolicyValidation::Err { .. } => {
                    ReadResult::Failure(format!("{path_str} is not a valid canonical policy"))
                }
            }
        }
        Format::Agent(agent) => {
            let parsed = if agent == AgentId::Omp {
                let json_try = parse_native_json(&content, &path_str, false);
                if json_try.ok {
                    json_try
                } else {
                    parse_agent_file(Some(Format::Agent(AgentId::Omp)), &content, &path_str)
                }
            } else {
                parse_native_json(&content, &path_str, uses_jsonc(file.format))
            };
            let Some(val) = parsed.value else {
                return ReadResult::Failure(
                    parsed
                        .error
                        .unwrap_or_else(|| format!("{path_str}: invalid JSON")),
                );
            };
            let decoded = decode_native(agent, &val);
            let Some(policy) = decoded.value else {
                return ReadResult::Failure(format!("{path_str} is not a valid {agent} policy"));
            };
            ReadResult::Layer(Box::new(DecodedLayer {
                file: file.clone(),
                policy,
            }))
        }
    }
}

fn load_layers(cwd: &Path) -> (Vec<DecodedLayer>, Vec<String>) {
    let mut failures: Vec<String> = Vec::new();
    let mut seen_failures: BTreeSet<String> = BTreeSet::new();

    let mut read_all = |files: Vec<DiscoveredFile>| -> Vec<DecodedLayer> {
        let mut layers = Vec::new();
        for file in files {
            match read_layer(&file) {
                ReadResult::Layer(l) => layers.push(*l),
                ReadResult::Absent => {}
                ReadResult::Failure(msg) => {
                    if seen_failures.insert(msg.clone()) {
                        failures.push(msg);
                    }
                }
            }
        }
        layers
    };

    let mut canonical_only = BTreeSet::new();
    canonical_only.insert("canonical".to_owned());
    let canonical_layers = read_all(discover_files(cwd, None, Some(&canonical_only)));
    if canonical_layers.is_empty() {
        return (Vec::new(), failures);
    }

    let (up, agent_filter) = resolve_discovery_config(&canonical_layers);
    let layers = read_all(discover_files(cwd, up, Some(&agent_filter)));
    (layers, failures)
}

fn merge_decoded_layers(layers: &[DecodedLayer]) -> PermissionPolicy {
    let inputs: Vec<PolicyLayerInput> = layers
        .iter()
        .map(|l| PolicyLayerInput {
            source: l.file.path.to_string_lossy().into_owned(),
            policy: l.policy.clone(),
            ceiling: l.policy.ceiling,
        })
        .collect();
    merge_layer_policies(&inputs)
}

/// Converts a merged [`PermissionPolicy`] into the JSON object shape expected by JS/conformance
/// (`rules`/`layers` omitted when empty; `defaultMode` mapped to effective `EvalMode` name).
#[must_use]
pub fn permission_policy_to_value(policy: &PermissionPolicy) -> Value {
    let mut out = Map::new();
    let mode_str = match map_mode(policy.default_mode) {
        agent_perms_core::evaluate::EvalMode::Autonomous => "autonomous",
        agent_perms_core::evaluate::EvalMode::Standard => "standard",
        agent_perms_core::evaluate::EvalMode::Restricted => "restricted",
        agent_perms_core::evaluate::EvalMode::Readonly => "readonly",
    };
    out.insert("defaultMode".to_owned(), Value::String(mode_str.to_owned()));

    if !policy.rules.is_empty()
        && let Ok(v) = serde_json::to_value(&policy.rules)
    {
        out.insert("rules".to_owned(), v);
    }
    if !policy.layers.is_empty()
        && let Ok(v) = serde_json::to_value(&policy.layers)
    {
        out.insert("layers".to_owned(), v);
    }
    if let Some(ref del) = policy.delegation
        && let Ok(v) = serde_json::to_value(del)
    {
        out.insert("delegation".to_owned(), v);
    }
    Value::Object(out)
}

/// Two-pass layered policy discovery and merge starting from `options.cwd`.
///
/// # Errors
///
/// Returns [`PolicyLoadError`] if any discovered layer file exists on disk but cannot be read,
/// parsed, or validated.
pub fn load_policy(options: &PolicyLoadOptions) -> Result<PermissionPolicy, PolicyLoadError> {
    let (layers, failures) = load_layers(&options.cwd);
    if !failures.is_empty() {
        return Err(PolicyLoadError::new(failures));
    }
    Ok(merge_decoded_layers(&layers))
}

fn policy_key(policy: &PermissionPolicy) -> String {
    let rules_with_prov: Vec<(Value, Option<&String>)> = policy
        .rules
        .iter()
        .enumerate()
        .map(|(i, r)| {
            (
                serde_json::to_value(r).unwrap_or(Value::Null),
                policy.provenance.get(&i),
            )
        })
        .collect();
    serde_json::json!({
        "defaultMode": policy.default_mode,
        "rules": rules_with_prov,
        "layers": policy.layers,
        "delegation": policy.delegation,
    })
    .to_string()
}

type Snapshot = Vec<(PathBuf, Result<Vec<u8>, std::io::ErrorKind>)>;

fn collect_snapshot(cwd: &Path) -> Snapshot {
    let abs_cwd = std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_path_buf());
    let mut entries = Vec::new();
    let mut cur: Option<&Path> = Some(abs_cwd.as_path());
    while let Some(dir) = cur {
        for fmt in DISCOVERY_FORMATS {
            for name in native_file_names(fmt) {
                let p = dir.join(name);
                entries.push((p.clone(), fs::read(&p).map_err(|e| e.kind())));
            }
            if let Some(local) = local_file_name(fmt) {
                let p = dir.join(local);
                entries.push((p.clone(), fs::read(&p).map_err(|e| e.kind())));
            }
        }
        cur = dir.parent();
    }
    entries
}

/// Active policy directory watcher handle returned by [`watch_policy`].
pub struct PolicyWatcher {
    closed: Arc<AtomicBool>,
    handle: Mutex<Option<JoinHandle<()>>>,
}

impl PolicyWatcher {
    /// Stops watching and waits for the background worker to finish cleanly so no callbacks run
    /// after `close()` returns.
    pub fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if let Ok(mut guard) = self.handle.lock()
            && let Some(h) = guard.take()
            && h.thread().id() != thread::current().id()
        {
            let _ = h.join();
        }
    }
}

impl Drop for PolicyWatcher {
    fn drop(&mut self) {
        self.close();
    }
}

/// Watches all layer files walking up from `options.cwd`, immediately emitting the initial
/// policy (or error) and debouncing subsequent filesystem changes cleanly.
pub fn watch_policy<C, E>(
    options: &PolicyLoadOptions,
    mut on_change: C,
    mut on_error: E,
) -> PolicyWatcher
where
    C: FnMut(PermissionPolicy) + Send + 'static,
    E: FnMut(PolicyLoadError) + Send + 'static,
{
    let cwd = options.cwd.clone();
    let closed = Arc::new(AtomicBool::new(false));
    let closed_bg = Arc::clone(&closed);

    let handle = thread::spawn(move || {
        let mut last_key: Option<String> = None;
        let mut reload = |last: &mut Option<String>| {
            if closed_bg.load(Ordering::SeqCst) {
                return;
            }
            let (layers, failures) = load_layers(&cwd);
            if closed_bg.load(Ordering::SeqCst) {
                return;
            }
            if !failures.is_empty() {
                on_error(PolicyLoadError::new(failures));
                return;
            }
            let policy = merge_decoded_layers(&layers);
            let key = policy_key(&policy);
            if last.as_deref() == Some(key.as_str()) {
                return;
            }
            *last = Some(key);
            on_change(policy);
        };

        let mut last_snap = collect_snapshot(&cwd);
        reload(&mut last_key);

        while !closed_bg.load(Ordering::SeqCst) {
            thread::sleep(POLL_INTERVAL);
            if closed_bg.load(Ordering::SeqCst) {
                break;
            }
            let snap = collect_snapshot(&cwd);
            if snap != last_snap {
                // Coalesce burst edits during `RELOAD_DEBOUNCE`.
                let deadline = std::time::Instant::now() + RELOAD_DEBOUNCE;
                let mut settled = snap;
                while std::time::Instant::now() < deadline && !closed_bg.load(Ordering::SeqCst) {
                    thread::sleep(Duration::from_millis(10));
                    let next = collect_snapshot(&cwd);
                    if next != settled {
                        settled = next;
                    }
                }
                last_snap = settled;
                reload(&mut last_key);
            }
        }
    });

    PolicyWatcher {
        closed,
        handle: Mutex::new(Some(handle)),
    }
}
