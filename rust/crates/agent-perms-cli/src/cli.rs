//! Pure-Rust CLI argument parser and command dispatcher matching `src/cli.ts`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};

use agent_perms_core::api::{
    ApiError, Format, SuggestOptions, check, convert, replay, resolve_format, suggest, validate,
};
use agent_perms_core::compat::AgentId;
use agent_perms_core::confine::{ConfineOptions, OutsideBehaviour, confine};
use agent_perms_core::evaluate::{
    DecisionStep, EvaluationContext, PermissionDecision, StepReason, rule_to_string, step_source,
};
use agent_perms_core::replay::RecordedOutcome;
use agent_perms_core::schema::ValidationError;
use agent_perms_fs::{
    SyncOptions, WriteFileOptions, config_format_of_path, default_file_name, default_omp_agent_dir,
    find_default_file, native_config_path, native_format_of_path, parse_agent_file, parse_json,
    stringify_agent_file, write_file_atomic, write_json_file, write_native_config,
};
use agent_perms_mcp::{McpServerOptions, serve_stdio};
use serde_json::Value;

/// Command execution error carrying CLI exit code (`1` general error, `2` validation/schema error).
struct CliExit {
    code: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FlagKind {
    Bool,
    Str,
    MultiStr,
}

struct FlagDef {
    long: &'static str,
    short: Option<char>,
    kind: FlagKind,
}

struct ParsedFlags {
    bools: BTreeSet<&'static str>,
    strs: BTreeMap<&'static str, String>,
    multis: BTreeMap<&'static str, Vec<String>>,
}

impl ParsedFlags {
    fn get_bool(&self, name: &str) -> bool {
        self.bools.contains(name)
    }

    fn get_str(&self, name: &str) -> Option<&str> {
        self.strs.get(name).map(String::as_str)
    }

    fn get_multi(&self, name: &str) -> Option<&[String]> {
        self.multis.get(name).map(Vec::as_slice)
    }
}

fn parse_flags(args: &[String], defs: &[FlagDef]) -> Result<ParsedFlags, String> {
    let mut bools = BTreeSet::new();
    let mut strs = BTreeMap::new();
    let mut multis: BTreeMap<&'static str, Vec<String>> = BTreeMap::new();

    let mut i = 0usize;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            if i + 1 < args.len() {
                return Err(format!("Unexpected argument '{}'", args[i + 1]));
            }
            break;
        }
        if let Some(long_part) = arg.strip_prefix("--") {
            let (name, inline_val) = match long_part.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (long_part, None),
            };
            let Some(def) = defs.iter().find(|d| d.long == name) else {
                return Err(format!("Unknown option '--{name}'"));
            };
            match def.kind {
                FlagKind::Bool => {
                    if inline_val.is_some() {
                        return Err(format!("Option '--{name}' does not take an argument"));
                    }
                    bools.insert(def.long);
                }
                FlagKind::Str => {
                    let val = if let Some(v) = inline_val {
                        v.to_owned()
                    } else {
                        i += 1;
                        args.get(i)
                            .ok_or_else(|| format!("Option '--{name} <value>' argument missing"))?
                            .clone()
                    };
                    strs.insert(def.long, val);
                }
                FlagKind::MultiStr => {
                    let val = if let Some(v) = inline_val {
                        v.to_owned()
                    } else {
                        i += 1;
                        args.get(i)
                            .ok_or_else(|| format!("Option '--{name} <value>' argument missing"))?
                            .clone()
                    };
                    multis.entry(def.long).or_default().push(val);
                }
            }
        } else if let Some(short_part) = arg.strip_prefix('-')
            && !short_part.is_empty()
        {
            let chars: Vec<char> = short_part.chars().collect();
            for (c_idx, &ch) in chars.iter().enumerate() {
                let Some(def) = defs.iter().find(|d| d.short == Some(ch)) else {
                    return Err(format!("Unknown option '-{ch}'"));
                };
                match def.kind {
                    FlagKind::Bool => {
                        bools.insert(def.long);
                    }
                    FlagKind::Str => {
                        let rest: String = chars[c_idx + 1..].iter().collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            args.get(i)
                                .ok_or_else(|| format!("Option '-{ch} <value>' argument missing"))?
                                .clone()
                        };
                        strs.insert(def.long, val);
                        break;
                    }
                    FlagKind::MultiStr => {
                        let rest: String = chars[c_idx + 1..].iter().collect();
                        let val = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            args.get(i)
                                .ok_or_else(|| format!("Option '-{ch} <value>' argument missing"))?
                                .clone()
                        };
                        multis.entry(def.long).or_default().push(val);
                        break;
                    }
                }
            }
        } else {
            return Err(format!("Unexpected positional argument '{arg}'"));
        }
        i += 1;
    }

    Ok(ParsedFlags {
        bools,
        strs,
        multis,
    })
}

/// Environment context passed to [`run_cli_with_io`].
pub struct CliIo<'a> {
    /// Working directory (`process.cwd()`).
    pub cwd: PathBuf,
    /// Environment map (`HOME`, `PI_CODING_AGENT_DIR`, etc.).
    pub env: BTreeMap<String, String>,
    /// Input stream (`stdin`).
    pub stdin: &'a mut dyn BufRead,
    /// Output stream (`stdout`).
    pub stdout: &'a mut dyn Write,
    /// Error/diagnostic stream (`stderr`).
    pub stderr: &'a mut dyn Write,
}

fn fail_msg(stderr: &mut dyn Write, message: &str) -> CliExit {
    let _ = writeln!(stderr, "error: {message}");
    CliExit { code: 1 }
}

fn print_validation_errors(
    stderr: &mut dyn Write,
    prefix_error: &str,
    errors: &[ValidationError],
) -> CliExit {
    let _ = writeln!(stderr, "error: {prefix_error}");
    for err in errors {
        let _ = writeln!(stderr, "  {}: {}", err.path, err.message);
    }
    CliExit { code: 2 }
}

fn report_api_error(stderr: &mut dyn Write, err: ApiError) -> CliExit {
    match err {
        ApiError::Validation { message, errors } => {
            print_validation_errors(stderr, &message, &errors)
        }
        other => fail_msg(stderr, &other.to_string()),
    }
}

fn first_str<'a>(flags: &'a ParsedFlags, names: &[&str]) -> Option<&'a str> {
    names.iter().find_map(|n| flags.get_str(n))
}

fn all_strs(flags: &ParsedFlags, names: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    for n in names {
        if let Some(vals) = flags.get_multi(n) {
            out.extend(vals.iter().cloned());
        }
    }
    out
}

fn is_format_name(spec: &str) -> bool {
    spec == "canonical" || spec.parse::<AgentId>().is_ok()
}

fn resolve_abs(cwd: &Path, spec: &str) -> PathBuf {
    let p = Path::new(spec);
    let combined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        cwd.join(p)
    };
    normalize_lexically(&combined)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push(comp);
                }
            }
            c => out.push(c),
        }
    }
    out
}

fn resolve_input_spec(cwd: &Path, spec: Option<&str>) -> Option<PathBuf> {
    let s = spec?;
    if s == "-" {
        return None;
    }
    if is_format_name(s)
        && let Ok(fmt) = s.parse::<Format>()
    {
        return Some(find_default_file(fmt, cwd));
    }
    Some(resolve_abs(cwd, s))
}

fn resolve_output_spec(cwd: &Path, spec: Option<&str>) -> Option<PathBuf> {
    let s = spec?;
    if s == "-" {
        return None;
    }
    if is_format_name(s)
        && let Ok(fmt) = s.parse::<Format>()
    {
        return Some(native_config_path(cwd, fmt));
    }
    Some(resolve_abs(cwd, s))
}

fn is_omp_global_config(env: &BTreeMap<String, String>, path: &Path) -> bool {
    let home = env
        .get("HOME")
        .or_else(|| env.get("USERPROFILE"))
        .map_or_else(|| PathBuf::from("/"), PathBuf::from);
    let dir = agent_perms_fs::omp_agent_dir(env, &home);
    let resolved = normalize_lexically(path);
    ["config.yml", "config.yaml"]
        .iter()
        .any(|name| normalize_lexically(&dir.join(name)) == resolved)
}

fn config_format_of_output(env: &BTreeMap<String, String>, path: &Path) -> Option<Format> {
    config_format_of_path(path)
        .or_else(|| is_omp_global_config(env, path).then_some(Format::Agent(AgentId::Omp)))
}

fn native_format_of_output(env: &BTreeMap<String, String>, path: &Path) -> Option<AgentId> {
    native_format_of_path(path).or_else(|| is_omp_global_config(env, path).then_some(AgentId::Omp))
}

fn read_input(
    path: Option<&Path>,
    stdin: &mut dyn Read,
    stderr: &mut dyn Write,
) -> Result<String, CliExit> {
    match path {
        None => {
            let mut buf = String::new();
            stdin
                .read_to_string(&mut buf)
                .map_err(|err| fail_msg(stderr, &err.to_string()))?;
            Ok(buf)
        }
        Some(p) => fs::read_to_string(p)
            .map_err(|err| fail_msg(stderr, &format!("{}: {err}", p.display()))),
    }
}

fn write_config_output(
    io: &mut CliIo<'_>,
    path: &Path,
    format: Option<Format>,
    encode: impl FnOnce() -> Result<Value, ApiError>,
    whole: &str,
) -> Result<(), CliExit> {
    let path_str = path.to_string_lossy().into_owned();
    let path_format = config_format_of_output(&io.env, path);
    let info = fs::symlink_metadata(path).ok();
    if info.as_ref().is_some_and(|m| m.is_dir()) {
        return Err(fail_msg(io.stderr, &format!("{path_str} is a directory")));
    }

    if path_format.is_none() {
        write_json_file(path, whole).map_err(|err| fail_msg(io.stderr, &err.to_string()))?;
        return Ok(());
    }

    if let (Some(out_fmt), Some(pf)) = (format, path_format)
        && pf != out_fmt
    {
        return Err(fail_msg(
            io.stderr,
            &format!(
                "{path_str} is {pf}'s config file, and the output is {out_fmt}; writing it would replace {pf}'s settings with {out_fmt}'s"
            ),
        ));
    }

    if info.is_some() {
        return Err(fail_msg(
            io.stderr,
            &format!(
                "{path_str} already exists: convert and confine create files and do not overwrite an existing policy or agent config file; use sync to update existing files"
            ),
        ));
    }

    if let Some(wrapped) = native_format_of_output(&io.env, path) {
        let encoded = encode().map_err(|err| report_api_error(io.stderr, err))?;
        write_native_config(Format::Agent(wrapped), path, &encoded)
            .map_err(|err| fail_msg(io.stderr, &err.to_string()))?;
    } else {
        let mut opts = WriteFileOptions::default();
        write_file_atomic(path, whole, Some(None), &mut opts)
            .map_err(|err| fail_msg(io.stderr, &err.to_string()))?;
    }
    Ok(())
}

fn cmd_convert(io: &mut CliIo<'_>, args: &[String]) -> Result<(), CliExit> {
    let defs = [
        FlagDef {
            long: "from",
            short: Some('f'),
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "to",
            short: Some('t'),
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "input",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "in",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "output",
            short: Some('o'),
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "out",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "compact",
            short: Some('c'),
            kind: FlagKind::Bool,
        },
        FlagDef {
            long: "verbose",
            short: Some('v'),
            kind: FlagKind::Bool,
        },
    ];
    let flags = parse_flags(args, &defs).map_err(|e| fail_msg(io.stderr, &e))?;

    let from_spec = first_str(&flags, &["from", "input", "in"]);
    let to_spec = flags
        .get_str("to")
        .ok_or_else(|| fail_msg(io.stderr, "--to is required"))?;
    let output_spec = first_str(&flags, &["output", "out"]);

    let input_path = resolve_input_spec(&io.cwd, from_spec);
    let mut from_format: Option<Format> = None;
    if let Some(fs) = from_spec
        && fs != "-"
    {
        from_format = resolve_format(fs);
        if from_format.is_none() && input_path.as_ref().is_some_and(|p| !p.exists()) {
            return Err(fail_msg(
                io.stderr,
                &format!(
                    "unknown --from format: {fs}. Use an agent name, a config file path, or \"-\" for stdin"
                ),
            ));
        }
    }

    let to_format = resolve_format(to_spec).ok_or_else(|| {
        fail_msg(
            io.stderr,
            &format!(
                "unknown --to format: {to_spec}. Use an agent name (claude-code, codex, kiro, opencode, crush, omp, canonical), a config file path, or \"-\" for stdout"
            ),
        )
    })?;

    let output_path = if output_spec.is_some() {
        resolve_output_spec(&io.cwd, output_spec)
    } else {
        resolve_output_spec(&io.cwd, Some(to_spec))
    };

    let source_label = input_path
        .as_ref()
        .map_or_else(|| "stdin".to_owned(), |p| p.to_string_lossy().into_owned());
    let raw = read_input(input_path.as_deref(), io.stdin, io.stderr)?;
    let parsed = parse_agent_file(from_format, &raw, &source_label);
    let Some(json) = parsed.value else {
        return Err(fail_msg(
            io.stderr,
            parsed.error.as_deref().unwrap_or("invalid input"),
        ));
    };

    let res =
        convert(from_format, to_format, &json).map_err(|err| report_api_error(io.stderr, err))?;
    let json_str = stringify_agent_file(to_format, &res.output, flags.get_bool("compact"));

    if let Some(ref out_path) = output_path {
        let out_cloned = res.output.clone();
        write_config_output(io, out_path, Some(to_format), || Ok(out_cloned), &json_str)?;
        if let Some(parent) = out_path.parent() {
            for comp in &res.companions {
                write_json_file(&parent.join(&comp.path), &comp.content)
                    .map_err(|err| fail_msg(io.stderr, &err.to_string()))?;
            }
        }
    } else if !res.companions.is_empty() {
        let paths: Vec<&str> = res.companions.iter().map(|c| c.path.as_str()).collect();
        return Err(fail_msg(
            io.stderr,
            &format!(
                "{to_format} also needs {} beside its config, which stdout cannot carry; pass --output",
                paths.join(", ")
            ),
        ));
    } else {
        let _ = write!(io.stdout, "{json_str}");
    }

    if flags.get_bool("verbose") {
        let dest = output_path
            .as_ref()
            .map_or_else(|| "stdout".to_owned(), |p| p.to_string_lossy().into_owned());
        let _ = writeln!(
            io.stderr,
            "Decoded {} → canonical ({} rules), encoded → {to_format}, wrote {dest}",
            res.from, res.rule_count
        );
    }

    Ok(())
}

fn cmd_validate(io: &mut CliIo<'_>, args: &[String]) -> Result<(), CliExit> {
    let defs = [
        FlagDef {
            long: "input",
            short: Some('i'),
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "in",
            short: None,
            kind: FlagKind::Str,
        },
    ];
    let flags = parse_flags(args, &defs).map_err(|e| fail_msg(io.stderr, &e))?;
    let input_spec = first_str(&flags, &["input", "in"]);
    let input_path = resolve_input_spec(&io.cwd, input_spec);
    let source = input_path
        .as_ref()
        .map_or_else(|| "stdin".to_owned(), |p| p.to_string_lossy().into_owned());
    let raw = read_input(input_path.as_deref(), io.stdin, io.stderr)?;
    let parsed = parse_json(&raw, Some(&source));
    let Some(json) = parsed.value else {
        return Err(fail_msg(
            io.stderr,
            parsed.error.as_deref().unwrap_or("invalid JSON"),
        ));
    };

    let res = validate(&json);
    if res.valid {
        let _ = writeln!(io.stdout, "valid");
        return Ok(());
    }

    let _ = writeln!(io.stderr, "validation errors:");
    for err in res.errors {
        let _ = writeln!(io.stderr, "  {}: {}", err.path, err.message);
    }
    Err(CliExit { code: 2 })
}

fn parse_env_flags(
    flags: &[String],
    stderr: &mut dyn Write,
) -> Result<BTreeMap<String, Option<String>>, CliExit> {
    let mut map = BTreeMap::new();
    for flag in flags {
        let Some((k, v)) = flag.split_once('=') else {
            return Err(fail_msg(
                stderr,
                &format!("--env expects NAME=VALUE, got \"{flag}\""),
            ));
        };
        if k.is_empty() {
            return Err(fail_msg(
                stderr,
                &format!("--env expects NAME=VALUE, got \"{flag}\""),
            ));
        }
        map.insert(k.to_owned(), Some(v.to_owned()));
    }
    Ok(map)
}

fn parse_depth_flag(flag: &str, stderr: &mut dyn Write) -> Result<u64, CliExit> {
    flag.parse::<u64>().map_err(|_| {
        fail_msg(
            stderr,
            &format!("--depth expects a whole number of 0 or more, got \"{flag}\""),
        )
    })
}

fn format_step(step: &DecisionStep) -> String {
    let by = step_source(step);
    let note = if step.reason == StepReason::Unsplittable {
        " (line not fully parsed, so asks)"
    } else {
        ""
    };
    let hidden = if step.hidden == Some(true) {
        " (hidden)"
    } else {
        ""
    };
    format!(
        "{}\t{}\t{by}{hidden}{note}",
        step.decision.as_str(),
        step.command
    )
}

fn cmd_check(io: &mut CliIo<'_>, args: &[String]) -> Result<(), CliExit> {
    let defs = [
        FlagDef {
            long: "tool",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "input",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "policy-file",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "cwd",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "branch",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "remote",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "env",
            short: None,
            kind: FlagKind::MultiStr,
        },
        FlagDef {
            long: "depth",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "actor",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "role",
            short: None,
            kind: FlagKind::MultiStr,
        },
        FlagDef {
            long: "explain",
            short: None,
            kind: FlagKind::Bool,
        },
    ];
    let flags = parse_flags(args, &defs).map_err(|e| fail_msg(io.stderr, &e))?;
    let tool = flags
        .get_str("tool")
        .filter(|s| !s.is_empty())
        .ok_or_else(|| fail_msg(io.stderr, "--tool is required"))?;
    let input = flags
        .get_str("input")
        .ok_or_else(|| fail_msg(io.stderr, "--input is required"))?;

    let input_path = resolve_input_spec(&io.cwd, flags.get_str("policy-file"));
    let source = input_path
        .as_ref()
        .map_or_else(|| "stdin".to_owned(), |p| p.to_string_lossy().into_owned());
    let raw = read_input(input_path.as_deref(), io.stdin, io.stderr)?;
    let parsed = parse_json(&raw, Some(&source));
    let Some(json) = parsed.value else {
        return Err(fail_msg(
            io.stderr,
            parsed.error.as_deref().unwrap_or("invalid JSON"),
        ));
    };

    let mut ctx = EvaluationContext::default();
    if let Some(c) = flags.get_str("cwd") {
        ctx.cwd = Some(c.to_owned());
    }
    if let Some(b) = flags.get_str("branch") {
        ctx.branch = Some(b.to_owned());
    }
    if let Some(r) = flags.get_str("remote") {
        ctx.remote = Some(r.to_owned());
    }
    if let Some(envs) = flags.get_multi("env") {
        ctx.env = Some(parse_env_flags(envs, io.stderr)?);
    }
    if let Some(d) = flags.get_str("depth") {
        ctx.depth = Some(parse_depth_flag(d, io.stderr)?);
    }
    if let Some(a) = flags.get_str("actor") {
        ctx.actor = Some(a.to_owned());
    }
    if let Some(roles) = flags.get_multi("role") {
        ctx.roles = Some(roles.to_vec());
    }

    let res =
        check(tool, input, &json, Some(&ctx)).map_err(|err| report_api_error(io.stderr, err))?;
    let _ = writeln!(io.stdout, "{}", res.decision.as_str());
    if flags.get_bool("explain") {
        for step in &res.steps {
            let _ = writeln!(io.stderr, "{}", format_step(step));
        }
    }
    if res.decision == PermissionDecision::Deny {
        return Err(CliExit { code: 1 });
    }
    Ok(())
}

fn outcome_str(o: Option<RecordedOutcome>) -> &'static str {
    match o {
        Some(RecordedOutcome::Ran) => "ran",
        Some(RecordedOutcome::Denied) => "denied",
        Some(RecordedOutcome::Rejected) => "rejected",
        None => "",
    }
}

fn read_policy_json(io: &mut CliIo<'_>, spec: Option<&str>) -> Result<Value, CliExit> {
    let input_path = resolve_input_spec(&io.cwd, spec);
    let source = input_path
        .as_ref()
        .map_or_else(|| "stdin".to_owned(), |p| p.to_string_lossy().into_owned());
    let raw = read_input(input_path.as_deref(), io.stdin, io.stderr)?;
    let parsed = parse_json(&raw, Some(&source));
    parsed
        .value
        .ok_or_else(|| fail_msg(io.stderr, parsed.error.as_deref().unwrap_or("invalid JSON")))
}

fn cmd_replay(io: &mut CliIo<'_>, args: &[String]) -> Result<(), CliExit> {
    let defs = [
        FlagDef {
            long: "policy-file",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "transcript",
            short: None,
            kind: FlagKind::Str,
        },
    ];
    let flags = parse_flags(args, &defs).map_err(|e| fail_msg(io.stderr, &e))?;
    let transcript_spec = flags
        .get_str("transcript")
        .ok_or_else(|| fail_msg(io.stderr, "--transcript is required"))?;
    let policy_spec = flags.get_str("policy-file");
    if transcript_spec == "-" && (policy_spec.is_none() || policy_spec == Some("-")) {
        return Err(fail_msg(
            io.stderr,
            "--transcript and --policy-file cannot both be read from stdin",
        ));
    }

    let policy = read_policy_json(io, policy_spec)?;
    let t_path = if transcript_spec == "-" {
        None
    } else {
        Some(resolve_abs(&io.cwd, transcript_spec))
    };
    let transcript = read_input(t_path.as_deref(), io.stdin, io.stderr)?;
    let report = replay(&policy, &transcript).map_err(|err| report_api_error(io.stderr, err))?;

    let _ = writeln!(io.stdout, "allow\t{}", report.counts.allow);
    let _ = writeln!(io.stdout, "ask\t{}", report.counts.ask);
    let _ = writeln!(io.stdout, "deny\t{}", report.counts.deny);
    if !report.differing.is_empty() {
        let _ = writeln!(io.stdout, "\ndiffers from the transcript:");
        for item in &report.differing {
            let _ = writeln!(
                io.stdout,
                "{}\t{}\t{}\t{}",
                item.decision.as_str(),
                outcome_str(item.call.outcome),
                item.call.tool,
                item.call.subject.as_deref().unwrap_or("")
            );
        }
    }
    Ok(())
}

fn cmd_suggest(io: &mut CliIo<'_>, args: &[String]) -> Result<(), CliExit> {
    let defs = [
        FlagDef {
            long: "transcript",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "policy-file",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "min-count",
            short: None,
            kind: FlagKind::Str,
        },
    ];
    let flags = parse_flags(args, &defs).map_err(|e| fail_msg(io.stderr, &e))?;
    let transcript_spec = flags
        .get_str("transcript")
        .ok_or_else(|| fail_msg(io.stderr, "--transcript is required"))?;
    let min_str = flags.get_str("min-count").unwrap_or("2");
    let min_count: usize = min_str
        .parse()
        .ok()
        .filter(|&n| n >= 1)
        .ok_or_else(|| fail_msg(io.stderr, "--min-count must be a positive integer"))?;
    let policy_spec = flags.get_str("policy-file");
    if transcript_spec == "-" && policy_spec == Some("-") {
        return Err(fail_msg(
            io.stderr,
            "--transcript and --policy-file cannot both be read from stdin",
        ));
    }

    let policy = match policy_spec {
        Some(spec) => Some(read_policy_json(io, Some(spec))?),
        None => None,
    };
    let t_path = if transcript_spec == "-" {
        None
    } else {
        Some(resolve_abs(&io.cwd, transcript_spec))
    };
    let transcript = read_input(t_path.as_deref(), io.stdin, io.stderr)?;

    let suggestions = suggest(&transcript, &SuggestOptions { min_count, policy })
        .map_err(|err| report_api_error(io.stderr, err))?;

    let rules: Vec<_> = suggestions.iter().map(|s| &s.rule).collect();
    let rendered = serde_json::to_string_pretty(&serde_json::json!({ "rules": rules }))
        .map_err(|err| fail_msg(io.stderr, &err.to_string()))?;
    let _ = writeln!(io.stdout, "{rendered}");
    for item in &suggestions {
        let _ = writeln!(io.stderr, "{}\t{}", item.count, rule_to_string(&item.rule));
    }
    Ok(())
}

fn cmd_confine(io: &mut CliIo<'_>, args: &[String]) -> Result<(), CliExit> {
    let defs = [
        FlagDef {
            long: "root",
            short: Some('r'),
            kind: FlagKind::MultiStr,
        },
        FlagDef {
            long: "outside",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "output",
            short: Some('o'),
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "out",
            short: None,
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "compact",
            short: Some('c'),
            kind: FlagKind::Bool,
        },
    ];
    let flags = parse_flags(args, &defs).map_err(|e| fail_msg(io.stderr, &e))?;
    let roots = all_strs(&flags, &["root"]);
    if roots.is_empty() {
        return Err(fail_msg(io.stderr, "--root is required"));
    }
    let outside_str = flags.get_str("outside").unwrap_or("ask");
    let outside = match outside_str {
        "ask" => OutsideBehaviour::Ask,
        "deny" => OutsideBehaviour::Deny,
        other => {
            return Err(fail_msg(
                io.stderr,
                &format!("--outside must be \"ask\" or \"deny\", got: {other}"),
            ));
        }
    };

    let policy = confine(&ConfineOptions {
        roots,
        cwd: io.cwd.to_string_lossy().into_owned(),
        outside,
    })
    .map_err(|err| fail_msg(io.stderr, &err))?;

    let policy_val =
        serde_json::to_value(&policy).map_err(|err| fail_msg(io.stderr, &err.to_string()))?;
    let json_str = if flags.get_bool("compact") {
        format!(
            "{}\n",
            serde_json::to_string(&policy_val)
                .map_err(|err| fail_msg(io.stderr, &err.to_string()))?
        )
    } else {
        format!(
            "{}\n",
            serde_json::to_string_pretty(&policy_val)
                .map_err(|err| fail_msg(io.stderr, &err.to_string()))?
        )
    };

    let output_spec = first_str(&flags, &["output", "out"]);
    let output_path = resolve_output_spec(&io.cwd, output_spec);
    if let Some(ref out_path) = output_path {
        let native_fmt = native_format_of_output(&io.env, out_path);
        let p_val = policy_val;
        write_config_output(
            io,
            out_path,
            None,
            || match native_fmt {
                None => Ok(p_val),
                Some(agent) => {
                    convert(Some(Format::Canonical), Format::Agent(agent), &p_val).map(|c| c.output)
                }
            },
            &json_str,
        )?;
    } else {
        let _ = write!(io.stdout, "{json_str}");
    }

    Ok(())
}

fn cmd_sync(io: &mut CliIo<'_>, args: &[String]) -> Result<(), CliExit> {
    let defs = [
        FlagDef {
            long: "working-dir",
            short: Some('d'),
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "up",
            short: Some('u'),
            kind: FlagKind::Str,
        },
        FlagDef {
            long: "with",
            short: Some('w'),
            kind: FlagKind::MultiStr,
        },
        FlagDef {
            long: "without",
            short: Some('x'),
            kind: FlagKind::MultiStr,
        },
        FlagDef {
            long: "include",
            short: None,
            kind: FlagKind::MultiStr,
        },
        FlagDef {
            long: "exclude",
            short: None,
            kind: FlagKind::MultiStr,
        },
        FlagDef {
            long: "yes",
            short: Some('y'),
            kind: FlagKind::Bool,
        },
        FlagDef {
            long: "dry-run",
            short: None,
            kind: FlagKind::Bool,
        },
        FlagDef {
            long: "create",
            short: Some('c'),
            kind: FlagKind::Bool,
        },
        FlagDef {
            long: "verbose",
            short: Some('v'),
            kind: FlagKind::Bool,
        },
        FlagDef {
            long: "backup",
            short: Some('b'),
            kind: FlagKind::Bool,
        },
        FlagDef {
            long: "omp-global",
            short: None,
            kind: FlagKind::Bool,
        },
    ];
    let flags = parse_flags(args, &defs).map_err(|e| fail_msg(io.stderr, &e))?;

    let up_str = flags.get_str("up").unwrap_or("all");
    let up = if up_str == "all" {
        None
    } else {
        Some(
            up_str
                .parse::<usize>()
                .map_err(|_| fail_msg(io.stderr, "--up must be a non-negative integer or 'all'"))?,
        )
    };

    let with_raw = all_strs(&flags, &["with", "include"]);
    let without_raw = all_strs(&flags, &["without", "exclude"]);
    if !with_raw.is_empty() && !without_raw.is_empty() {
        return Err(fail_msg(
            io.stderr,
            "--with and --without are mutually exclusive",
        ));
    }

    let valid_names: Vec<&str> = AgentId::ALL
        .iter()
        .map(|a| a.as_str())
        .chain(std::iter::once("canonical"))
        .collect();

    let mut with_agents = Vec::new();
    for w in &with_raw {
        if w == "canonical" {
            continue;
        }
        let agent = w.parse::<AgentId>().map_err(|_| {
            fail_msg(
                io.stderr,
                &format!("unknown agent: {w}. Valid: {}", valid_names.join(", ")),
            )
        })?;
        with_agents.push(agent);
    }

    let mut without_agents = Vec::new();
    for w in &without_raw {
        if w == "canonical" {
            continue;
        }
        let agent = w.parse::<AgentId>().map_err(|_| {
            fail_msg(
                io.stderr,
                &format!("unknown agent: {w}. Valid: {}", valid_names.join(", ")),
            )
        })?;
        without_agents.push(agent);
    }

    let cwd = match flags.get_str("working-dir") {
        Some(d) => resolve_abs(&io.cwd, d),
        None => io.cwd.clone(),
    };
    let home = io
        .env
        .get("HOME")
        .or_else(|| io.env.get("USERPROFILE"))
        .map_or_else(|| PathBuf::from("/"), PathBuf::from);
    let omp_agent_dir = if let Ok(from_proc) = std::env::var("PI_CODING_AGENT_DIR")
        && !io.env.contains_key("PI_CODING_AGENT_DIR")
    {
        let _ = from_proc;
        agent_perms_fs::omp_agent_dir(&io.env, &home)
    } else if io.env.is_empty() {
        default_omp_agent_dir()
    } else {
        agent_perms_fs::omp_agent_dir(&io.env, &home)
    };

    let opts = SyncOptions {
        cwd,
        up,
        with: with_agents,
        without: without_agents,
        yes: flags.get_bool("yes"),
        dry_run: flags.get_bool("dry-run"),
        create: flags.get_bool("create"),
        verbose: flags.get_bool("verbose"),
        backup: flags.get_bool("backup"),
        omp_agent_dir,
        omp_global: flags.get_bool("omp-global"),
        warned: None,
    };

    let stdin_ref = &mut *io.stdin;
    let mut confirm = || -> String {
        let mut line = String::new();
        let _ = stdin_ref.read_line(&mut line);
        line.trim().to_owned()
    };
    let res = agent_perms_fs::sync::sync_with_io(&opts, io.stderr, &mut confirm)
        .map_err(|err| fail_msg(io.stderr, &err.to_string()))?;

    if !res.refused.is_empty() || res.aborted {
        return Err(CliExit { code: 1 });
    }
    Ok(())
}

fn cmd_mcp(io: &mut CliIo<'_>, args: &[String]) -> Result<(), CliExit> {
    let defs = [FlagDef {
        long: "permission-prompt",
        short: None,
        kind: FlagKind::Bool,
    }];
    let flags = parse_flags(args, &defs).map_err(|e| fail_msg(io.stderr, &e))?;
    let opts = McpServerOptions {
        permission_prompt: flags.get_bool("permission-prompt"),
    };
    serve_stdio(
        &io.cwd,
        &opts,
        &mut *io.stdin,
        &mut *io.stdout,
        Box::new(std::io::stderr()),
    )
    .map_err(|err| fail_msg(io.stderr, &err.to_string()))
}

fn write_usage(w: &mut dyn Write) {
    let _ = write!(
        w,
        "agent-perms — cross-agent permission policy tool

Usage:
  agent-perms convert [--from <spec>] --to <spec>
  agent-perms validate [--input <spec>]
  agent-perms check --tool <name> --input <cmd> [--policy-file <spec>]
  agent-perms replay --transcript <file> [--policy-file <spec>]
  agent-perms suggest --transcript <file> [--policy-file <spec>] [--min-count <n>]
  agent-perms confine --root <dir> [--root <dir>] [--output <file>]
  agent-perms sync

Specs: agent name, config file path, or \"-\" for stdin/stdout.

  Format names resolve to default config files:
    claude-code  →  {}
    canonical    →  {}
    opencode     →  {}
    kiro         →  {}
    codex        →  {}
    crush        →  {}

Commands:
  convert   Convert between agent formats
  validate  Validate a policy file
  check     Evaluate a tool call against a policy
  replay    Count what a policy decides for each call in a session transcript
  suggest   Propose allow rules for calls a session transcript approved repeatedly
  confine   Generate rules that confine Read, Edit and Write to directories
  sync      Detect, merge, and write agent configs (bidirectional)
  mcp       Serve the MCP sync daemon on stdio

Convert flags:
  -f, --from, --input, --in <spec>   Source (format, file, or \"-\" for stdin)
  -t, --to, --output, --out <spec>   Target (format, file, or \"-\" for stdout)
  -c, --compact                      Output compact JSON
  -v, --verbose                      Show decode/encode summary on stderr

Validate flags:
  -i, --input, --in <spec>           Policy file (format, file, or \"-\" for stdin)

Check flags:
  --tool <name>                      Tool name (required)
  --input <cmd>                      Tool input string (required)
  --policy-file <spec>               Policy file (format, file, or \"-\" for stdin)
  --cwd, --branch, --remote          Evaluation context
  --env NAME=VALUE                   Environment variable in the context (repeatable)
  --depth <n>                        Agents between the call and the top-level agent
  --actor <name>, --role <name>      Who is making the call and the roles they hold (--role repeats)
  --explain                          Print how each command was judged, to stderr

Replay flags:
  --transcript <file>                Session transcript, JSON Lines (or \"-\" for stdin)
  --policy-file <spec>               Policy file (format, file, or \"-\" for stdin)

Suggest flags:
  --transcript <file>                Session transcript, JSON Lines (or \"-\" for stdin)
  --policy-file <spec>               Policy whose rules exclude or already cover calls
  --min-count <n>                    Approvals a rule must cover (default: 2)
Confine flags:
  -r, --root <dir>                   Directory the file tools may reach (repeatable, required)
  --outside <ask|deny>               Outside the roots: prompt (default) or refuse
  -o, --output, --out <spec>         Write to a file instead of stdout
  -c, --compact                      Output compact JSON
  Confine is a convenience, not a sandbox: only Read, Edit and Write are constrained, and a Bash
  command can still reach outside the roots. Use the policy's sandbox field to enforce that. The
  default mode set for --outside applies to every tool with no rule of its own, not only file tools.

Sync flags:
  -d, --working-dir <path>           Starting directory (default: cwd)
  -u, --up <n|all>                   Ascend n parent directories (default: all)
  -w, --with <agent>                 Only sync these agents (repeatable)
  -x, --without <agent>              Sync all except these agents (repeatable)
  -y, --yes                          Apply without prompting
  --dry-run                          Show changes only, never write
  -c, --create                       Create config files that don't exist
  -v, --verbose                      Show rule provenance
  -b, --backup                       Write .bak files before overwriting
  --omp-global                       Also write Oh My Pi's global config (every OMP session reads it)

Mcp flags:
  --permission-prompt                Expose the permission_prompt tool

Examples:
  agent-perms convert --from claude-code --to canonical
  agent-perms convert --from .claude/settings.json --to crush
  agent-perms convert --from claude-code --to -
  cat settings.json | agent-perms convert --from - --to canonical --output -
  agent-perms validate --input canonical
  agent-perms validate --input .agents/permissions.json
  agent-perms check --tool Bash --input \"git status\" --policy-file canonical
  agent-perms replay --transcript session.jsonl --policy-file canonical
  agent-perms suggest --transcript session.jsonl --policy-file canonical
  agent-perms confine --root . --root ../shared --output .agents/permissions.json
  agent-perms sync
  agent-perms sync -y
  agent-perms sync --dry-run
  agent-perms sync -w claude-code -w opencode
  agent-perms sync -x codex
  agent-perms sync -w claude-code --create
  agent-perms mcp --permission-prompt
",
        default_file_name(Format::Agent(AgentId::ClaudeCode)),
        default_file_name(Format::Canonical),
        default_file_name(Format::Agent(AgentId::Opencode)),
        default_file_name(Format::Agent(AgentId::Kiro)),
        default_file_name(Format::Agent(AgentId::Codex)),
        default_file_name(Format::Agent(AgentId::Crush)),
    );
}

/// Dispatches `argv` (including `argv[0]` binary name for `agent-perms-mcp` auto-routing) using the
/// provided I/O handles and returns the Unix exit code (`0`, `1`, or `2`).
pub fn run_cli(argv: &[String], io: &mut CliIo<'_>) -> i32 {
    let bin_name = argv
        .first()
        .and_then(|p| Path::new(p).file_name())
        .and_then(|n| n.to_str())
        .unwrap_or("");
    if bin_name == "agent-perms-mcp" {
        return match cmd_mcp(io, argv.get(1..).unwrap_or(&[])) {
            Ok(()) => 0,
            Err(exit) => exit.code,
        };
    }

    let args = argv.get(1..).unwrap_or(&[]);
    let Some(cmd) = args.first().map(String::as_str) else {
        write_usage(io.stderr);
        return 1;
    };

    let sub_args = &args[1..];
    let res = match cmd {
        "convert" => cmd_convert(io, sub_args),
        "validate" => cmd_validate(io, sub_args),
        "check" => cmd_check(io, sub_args),
        "replay" => cmd_replay(io, sub_args),
        "suggest" => cmd_suggest(io, sub_args),
        "confine" => cmd_confine(io, sub_args),
        "sync" => cmd_sync(io, sub_args),
        "mcp" => cmd_mcp(io, sub_args),
        "--help" | "-h" => {
            write_usage(io.stdout);
            Ok(())
        }
        other => {
            let _ = writeln!(io.stderr, "unknown command: {other}\n");
            write_usage(io.stderr);
            Err(CliExit { code: 1 })
        }
    };

    match res {
        Ok(()) => 0,
        Err(exit) => exit.code,
    }
}
