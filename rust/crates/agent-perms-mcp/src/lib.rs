//! Stdio JSON-RPC 2.0 MCP permission-prompt server and background sync daemon matching
//! `src/mcp.ts`.

#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![deny(missing_docs)]

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use agent_perms_core::evaluate::EvaluationContext;
use agent_perms_core::prompt_tool::{
    PermissionPromptRequest, PromptResolution, default_deny_for_ask, evaluate_permission_prompt,
    prompt_tool_content,
};
use agent_perms_core::schema::{AgentPermissionPolicy, SyncMode};
use agent_perms_fs::{
    PolicyLoadOptions, SyncOptions, default_omp_agent_dir, load_policy, parse_json,
    validate_policy_value,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Resolved `sync` configuration read from `.agents/permissions.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncConfig {
    /// Configured sync mode (`Sync`, `Watch`, or `Disabled`).
    pub mode: SyncMode,
    /// Whether `.bak` backups are created before overwriting existing native files.
    pub backup: bool,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            mode: SyncMode::Disabled,
            backup: false,
        }
    }
}

/// Options accepted by [`start_mcp_server`] and [`serve_stdio`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct McpServerOptions {
    /// Expose the `permission_prompt` tool when `true`.
    pub permission_prompt: bool,
}

/// Incoming JSON-RPC 2.0 request/notification message.
#[derive(Clone, Debug, Deserialize)]
struct JsonRpcMessage {
    #[allow(dead_code)]
    jsonrpc: Option<String>,
    id: Option<Value>,
    method: Option<String>,
    params: Option<Value>,
}

/// JSON-RPC 2.0 response payload serialized on a single stdout line.
#[derive(Clone, Debug, Serialize)]
struct JsonRpcResponse {
    jsonrpc: &'static str,
    id: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<JsonRpcErrorObj>,
}

#[derive(Clone, Debug, Serialize)]
struct JsonRpcErrorObj {
    code: i64,
    message: String,
}

fn resolve_sync_config(policy: Option<&AgentPermissionPolicy>) -> SyncConfig {
    let Some(p) = policy else {
        return SyncConfig::default();
    };
    let Some(ref s) = p.sync else {
        return SyncConfig::default();
    };
    SyncConfig {
        mode: s.mode.unwrap_or(SyncMode::Disabled),
        backup: s.backup.unwrap_or(false),
    }
}

fn load_root_policy(root_dir: &Path) -> Option<AgentPermissionPolicy> {
    let file_path = root_dir.join(".agents").join("permissions.json");
    let content = fs::read_to_string(&file_path).ok()?;
    let parsed = parse_json(&content, Some(&file_path.to_string_lossy()));
    let val = parsed.value?;
    match validate_policy_value(&val) {
        agent_perms_core::schema::PolicyValidation::Ok(policy) => Some(*policy),
        agent_perms_core::schema::PolicyValidation::Err { .. } => None,
    }
}

struct SharedStderrWriter(Arc<Mutex<Box<dyn Write + Send>>>);

impl Write for SharedStderrWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut w = self
            .0
            .lock()
            .map_err(|_| std::io::Error::other("stderr mutex poisoned"))?;
        w.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        let mut w = self
            .0
            .lock()
            .map_err(|_| std::io::Error::other("stderr mutex poisoned"))?;
        w.flush()
    }
}

fn perform_sync(
    cwd: &Path,
    config: SyncConfig,
    warned: &Arc<Mutex<BTreeMap<String, String>>>,
    stderr: &Arc<Mutex<Box<dyn Write + Send>>>,
) -> Result<(), String> {
    if config.mode == SyncMode::Disabled {
        return Ok(());
    }
    let opts = SyncOptions {
        cwd: cwd.to_path_buf(),
        up: None,
        with: Vec::new(),
        without: Vec::new(),
        yes: true,
        dry_run: false,
        create: true,
        verbose: false,
        backup: config.backup,
        omp_agent_dir: default_omp_agent_dir(),
        omp_global: false,
        warned: Some(Arc::clone(warned)),
    };
    let mut err_writer = SharedStderrWriter(Arc::clone(stderr));
    let mut no_confirm = String::new;
    agent_perms_fs::sync::sync_with_io(&opts, &mut err_writer, &mut no_confirm)
        .map(|_| ())
        .map_err(|err| err.to_string())
}

/// Serialized background sync runner ensuring at most one sync runs in flight per root and
/// coalescing concurrent triggers into a single follow-up pass.
struct BackgroundSyncRunner {
    inner: Arc<(Mutex<RunnerState>, Condvar)>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct RunnerState {
    config: SyncConfig,
    pending: bool,
    stopped: bool,
}

impl BackgroundSyncRunner {
    fn new(
        cwd: PathBuf,
        initial_config: SyncConfig,
        warned: Arc<Mutex<BTreeMap<String, String>>>,
        stderr: Arc<Mutex<Box<dyn Write + Send>>>,
    ) -> Self {
        let inner = Arc::new((
            Mutex::new(RunnerState {
                config: initial_config,
                pending: false,
                stopped: false,
            }),
            Condvar::new(),
        ));
        let bg = Arc::clone(&inner);
        let handle = thread::spawn(move || {
            let (lock, cvar) = &*bg;
            loop {
                let config = {
                    let mut state = match lock.lock() {
                        Ok(g) => g,
                        Err(p) => p.into_inner(),
                    };
                    while !state.pending && !state.stopped {
                        state = match cvar.wait(state) {
                            Ok(g) => g,
                            Err(p) => p.into_inner(),
                        };
                    }
                    if state.stopped && !state.pending {
                        break;
                    }
                    state.pending = false;
                    state.config
                };
                if let Err(err) = perform_sync(&cwd, config, &warned, &stderr)
                    && let Ok(mut w) = stderr.lock()
                {
                    let _ = writeln!(w, "[agent-perms-mcp] Sync stopped: {err}");
                    let _ = w.flush();
                }
            }
        });
        Self {
            inner,
            worker: Mutex::new(Some(handle)),
        }
    }

    fn request(&self, config: SyncConfig) {
        let (lock, cvar) = &*self.inner;
        let mut state = match lock.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        };
        state.config = config;
        state.pending = true;
        cvar.notify_one();
    }

    fn stop(&self) {
        let (lock, cvar) = &*self.inner;
        {
            let mut state = match lock.lock() {
                Ok(g) => g,
                Err(p) => p.into_inner(),
            };
            state.stopped = true;
            state.pending = false;
            cvar.notify_all();
        }
        if let Ok(mut guard) = self.worker.lock()
            && let Some(h) = guard.take()
        {
            let _ = h.join();
        }
    }
}

const RELEVANT_WATCH_FILES: &[&str] = &[
    "permissions.json",
    "permissions.local.json",
    "settings.json",
    "settings.local.json",
    "opencode.json",
    "opencode.jsonc",
    ".crush.json",
    "codex.toml",
];

fn mcp_watch_snapshot(cwd: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut map = BTreeMap::new();
    let watch_dirs = [cwd.join(".agents"), cwd.join(".claude"), cwd.to_path_buf()];
    let mut extra_files: BTreeSet<PathBuf> = BTreeSet::new();
    for dir in watch_dirs {
        for &name in RELEVANT_WATCH_FILES {
            extra_files.insert(dir.join(name));
        }
    }
    extra_files.insert(cwd.join(".kiro").join("permissions.json"));
    extra_files.insert(cwd.join(".omp").join("config.yml"));
    extra_files.insert(cwd.join(".omp").join("config.yaml"));

    for path in extra_files {
        map.insert(path.clone(), fs::read(&path).ok());
    }
    map
}

fn spawn_mcp_watcher(
    cwd: PathBuf,
    config: SyncConfig,
    runner: Arc<BackgroundSyncRunner>,
    stop_flag: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut prev = mcp_watch_snapshot(&cwd);
        while !stop_flag.load(Ordering::SeqCst) {
            thread::sleep(Duration::from_millis(25));
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            let cur = mcp_watch_snapshot(&cwd);
            if cur != prev {
                prev = cur;
                runner.request(config);
            }
        }
    })
}

fn handle_request(root: &Path, permission_prompt: bool, msg: &JsonRpcMessage) -> Option<Value> {
    let id = msg.id.as_ref()?.clone();
    let method = msg.method.as_deref().unwrap_or("");

    let resp = match method {
        "initialize" => {
            let proto = msg
                .params
                .as_ref()
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .unwrap_or("2025-06-18");
            let capabilities = if permission_prompt {
                json!({ "tools": { "listChanged": true } })
            } else {
                json!({})
            };
            JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({
                    "protocolVersion": proto,
                    "capabilities": capabilities,
                    "serverInfo": {
                        "name": "agent-perms",
                        "version": "0.1.0",
                    },
                    "instructions": "agent-perms sync daemon. Keeps native agent config files bidirectionally synced with .agents/permissions.json. Configured via sync.mode in .agents/permissions.json.",
                })),
                error: None,
            }
        }
        "ping" => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(json!({})),
            error: None,
        },
        "tools/list" => {
            let tools = if permission_prompt {
                vec![json!({
                    "name": "permission_prompt",
                    "description": "Answers a permission prompt from the agent-perms policy: allow or deny the tool call described by tool_name and input.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "tool_name": { "type": "string" },
                            "input": { "type": "object" },
                            "tool_use_id": { "type": "string" },
                        },
                        "required": ["tool_name", "input"],
                        "additionalProperties": false,
                    }
                })]
            } else {
                Vec::new()
            };
            JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({ "tools": tools })),
                error: None,
            }
        }
        "tools/call" => {
            if !permission_prompt {
                JsonRpcResponse {
                    jsonrpc: "2.0",
                    id,
                    result: None,
                    error: Some(JsonRpcErrorObj {
                        code: -32601,
                        message: "Method not found: permission_prompt is disabled".to_owned(),
                    }),
                }
            } else {
                handle_permission_prompt_call(root, id, msg.params.as_ref())
            }
        }
        other => JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: None,
            error: Some(JsonRpcErrorObj {
                code: -32601,
                message: format!("Method not found: {other}"),
            }),
        },
    };

    serde_json::to_value(resp).ok()
}

fn handle_permission_prompt_call(
    root: &Path,
    id: Value,
    params: Option<&Value>,
) -> JsonRpcResponse {
    let tool_name = params
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if tool_name != "permission_prompt" {
        return JsonRpcResponse {
            jsonrpc: "2.0",
            id,
            result: Some(json!({
                "content": [{ "type": "text", "text": format!("Tool {tool_name} not found") }],
                "isError": true,
            })),
            error: None,
        };
    }

    let args = params
        .and_then(|p| p.get("arguments"))
        .cloned()
        .unwrap_or(Value::Null);
    let request: PermissionPromptRequest = match serde_json::from_value(args) {
        Ok(req) => req,
        Err(err) => {
            return JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({
                    "content": [{ "type": "text", "text": format!("Invalid arguments for permission_prompt: {err}") }],
                    "isError": true,
                })),
                error: None,
            };
        }
    };

    let policy = match load_policy(&PolicyLoadOptions {
        cwd: root.to_path_buf(),
    }) {
        Ok(p) => p,
        Err(err) => {
            return JsonRpcResponse {
                jsonrpc: "2.0",
                id,
                result: Some(json!({
                    "content": [{ "type": "text", "text": err.to_string() }],
                    "isError": true,
                })),
                error: None,
            };
        }
    };

    let root_str = root.to_string_lossy();
    let ctx = EvaluationContext::default();
    let resolved = match evaluate_permission_prompt(&policy, &request, &root_str, &ctx) {
        PromptResolution::Immediate(res) => res,
        PromptResolution::Ask { explanation, .. } => {
            default_deny_for_ask(&request.tool_name, &explanation)
        }
    };

    let content = prompt_tool_content(&resolved);
    JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: serde_json::to_value(content).ok(),
        error: None,
    }
}

/// Runs the stdio JSON-RPC 2.0 MCP server in the given project directory, serving lines from
/// `stdin` onto `stdout` and writing daemon diagnostics to `stderr`.
///
/// # Errors
///
/// Returns an `io::Error` if writing to `stdout` fails.
pub fn serve_stdio(
    project_root: &Path,
    options: &McpServerOptions,
    mut stdin: impl BufRead,
    mut stdout: impl Write,
    stderr_writer: Box<dyn Write + Send>,
) -> std::io::Result<()> {
    let abs_root = std::path::absolute(project_root).unwrap_or_else(|_| project_root.to_path_buf());
    let stderr = Arc::new(Mutex::new(stderr_writer));
    let warned = Arc::new(Mutex::new(BTreeMap::new()));

    if let Ok(mut w) = stderr.lock() {
        let _ = writeln!(
            w,
            "[agent-perms-mcp] Started (root: {}, permission prompt: {})",
            abs_root.display(),
            if options.permission_prompt {
                "on"
            } else {
                "off"
            }
        );
    }

    let policy = load_root_policy(&abs_root);
    let config = resolve_sync_config(policy.as_ref());

    if let Ok(mut w) = stderr.lock() {
        let mode_label = match config.mode {
            SyncMode::Sync => "sync",
            SyncMode::Watch => "watch",
            SyncMode::Disabled => "false",
        };
        let _ = writeln!(
            w,
            "[agent-perms-mcp] Config: mode={mode_label}, backup={}",
            config.backup
        );
    }

    let runner = Arc::new(BackgroundSyncRunner::new(
        abs_root.clone(),
        config,
        warned,
        Arc::clone(&stderr),
    ));

    if config.mode != SyncMode::Disabled {
        runner.request(config);
    }

    let watch_stop = Arc::new(AtomicBool::new(false));
    let watch_handle = if config.mode == SyncMode::Watch {
        if let Ok(mut w) = stderr.lock() {
            let _ = writeln!(
                w,
                "[agent-perms-mcp] Watching {} for config changes (mode: watch)",
                abs_root.display()
            );
        }
        Some(spawn_mcp_watcher(
            abs_root.clone(),
            config,
            Arc::clone(&runner),
            Arc::clone(&watch_stop),
        ))
    } else {
        None
    };

    let mut line = String::new();
    loop {
        line.clear();
        let bytes = stdin.read_line(&mut line)?;
        if bytes == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let msg: JsonRpcMessage = match serde_json::from_str(trimmed) {
            Ok(m) => m,
            Err(err) => {
                let err_resp = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {err}") }
                });
                writeln!(stdout, "{err_resp}")?;
                stdout.flush()?;
                continue;
            }
        };

        if let Some(resp_val) = handle_request(&abs_root, options.permission_prompt, &msg) {
            writeln!(stdout, "{resp_val}")?;
            stdout.flush()?;
        }
    }

    watch_stop.store(true, Ordering::SeqCst);
    if let Some(h) = watch_handle {
        let _ = h.join();
    }
    runner.stop();
    Ok(())
}

/// Starts the MCP server on process stdin/stdout/stderr using the current working directory.
///
/// # Errors
///
/// Returns an `io::Error` if current working directory inspection or stdio fails.
pub fn start_mcp_server(options: &McpServerOptions) -> std::io::Result<()> {
    let cwd = std::env::current_dir()?;
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    serve_stdio(
        &cwd,
        options,
        stdin.lock(),
        stdout.lock(),
        Box::new(std::io::stderr()),
    )
}
