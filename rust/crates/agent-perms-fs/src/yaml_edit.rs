//! Pure-Rust YAML 1.2 parser (via `saphyr-parser`) and comment-preserving OMP `config.yml` editor.

use saphyr_parser::{Event, Parser, ScalarStyle, Tag};
use serde_json::{Map, Number, Value};

use crate::jsonc::strip_bom;

/// Parses a YAML 1.2 string into a [`serde_json::Value`].
///
/// Empty or comment-only YAML documents resolve to an empty [`Value::Object`].
///
/// # Errors
///
/// Returns an error message containing `"YAML"` when parsing fails, duplicate mapping keys exist,
/// or unsupported YAML constructs (aliases, non-string keys, multiple documents) appear.
pub fn parse_yaml(text: &str) -> Result<Value, String> {
    let clean = strip_bom(text);
    let parser = Parser::new_from_str(clean);
    let mut frames: Vec<Frame> = Vec::new();
    let mut doc_count = 0usize;
    let mut root: Option<Value> = None;

    for item in parser {
        let (event, _span) = item.map_err(|err| format!("invalid YAML: {err}"))?;
        match event {
            Event::StreamStart | Event::StreamEnd | Event::Nothing => {}
            Event::DocumentStart(_) => {
                doc_count += 1;
                if doc_count > 1 {
                    return Err(
                        "invalid YAML: multiple YAML documents are not supported".to_owned()
                    );
                }
            }
            Event::DocumentEnd => {}
            Event::Alias(_) => {
                return Err("invalid YAML: aliases are not supported".to_owned());
            }
            Event::Scalar(text_val, style, anchor, tag) => {
                if anchor != 0 {
                    return Err("invalid YAML: anchors are not supported".to_owned());
                }
                let val = parse_yaml_scalar(&text_val, style, tag.as_deref());
                push_value(&mut frames, &mut root, val)?;
            }
            Event::SequenceStart(anchor, _tag) => {
                if anchor != 0 {
                    return Err("invalid YAML: anchors are not supported".to_owned());
                }
                frames.push(Frame::Sequence(Vec::new()));
            }
            Event::SequenceEnd => {
                let Some(Frame::Sequence(items)) = frames.pop() else {
                    return Err("invalid YAML: mismatched sequence end".to_owned());
                };
                push_value(&mut frames, &mut root, Value::Array(items))?;
            }
            Event::MappingStart(anchor, _tag) => {
                if anchor != 0 {
                    return Err("invalid YAML: anchors are not supported".to_owned());
                }
                frames.push(Frame::Mapping {
                    map: Map::new(),
                    pending_key: None,
                });
            }
            Event::MappingEnd => {
                let Some(Frame::Mapping { map, pending_key }) = frames.pop() else {
                    return Err("invalid YAML: mismatched mapping end".to_owned());
                };
                if pending_key.is_some() {
                    return Err("invalid YAML: incomplete mapping entry".to_owned());
                }
                push_value(&mut frames, &mut root, Value::Object(map))?;
            }
        }
    }

    match root {
        None | Some(Value::Null) => Ok(Value::Object(Map::new())),
        Some(other) => Ok(other),
    }
}

enum Frame {
    Sequence(Vec<Value>),
    Mapping {
        map: Map<String, Value>,
        pending_key: Option<String>,
    },
}

fn push_value(frames: &mut [Frame], root: &mut Option<Value>, val: Value) -> Result<(), String> {
    let Some(top) = frames.last_mut() else {
        *root = Some(val);
        return Ok(());
    };
    match top {
        Frame::Sequence(items) => {
            items.push(val);
            Ok(())
        }
        Frame::Mapping { map, pending_key } => {
            if let Some(key) = pending_key.take() {
                if map.contains_key(&key) {
                    return Err(format!("invalid YAML: duplicate key '{key}'"));
                }
                map.insert(key, val);
                Ok(())
            } else {
                let key_str = match val {
                    Value::String(s) => s,
                    Value::Bool(b) => b.to_string(),
                    Value::Number(n) => n.to_string(),
                    Value::Null => "null".to_owned(),
                    _ => {
                        return Err(
                            "invalid YAML: non-scalar mapping keys are not supported".to_owned()
                        );
                    }
                };
                *pending_key = Some(key_str);
                Ok(())
            }
        }
    }
}

fn parse_yaml_scalar(s: &str, style: ScalarStyle, tag: Option<&Tag>) -> Value {
    if style != ScalarStyle::Plain {
        return Value::String(s.to_owned());
    }
    if let Some(t) = tag
        && t.is_yaml_core_schema()
    {
        return match t.suffix.as_str() {
            "str" => Value::String(s.to_owned()),
            "null" => Value::Null,
            "bool" => Value::Bool(matches!(s, "true" | "True" | "TRUE")),
            _ => Value::String(s.to_owned()),
        };
    }

    match s {
        "" | "null" | "Null" | "NULL" | "~" => Value::Null,
        "true" | "True" | "TRUE" => Value::Bool(true),
        "false" | "False" | "FALSE" => Value::Bool(false),
        _ => {
            if let Some(n) = parse_yaml_number(s) {
                Value::Number(n)
            } else {
                Value::String(s.to_owned())
            }
        }
    }
}

fn parse_yaml_number(s: &str) -> Option<Number> {
    // Int: optional sign + digits (no leading whitespace, not matching empty)
    if let Ok(i) = s.parse::<i64>() {
        return Some(Number::from(i));
    }
    if let Some(hex) = s.strip_prefix("0x")
        && let Ok(i) = i64::from_str_radix(hex, 16)
    {
        return Some(Number::from(i));
    }
    if (s.contains('.') || s.contains('e') || s.contains('E'))
        && let Ok(f) = s.parse::<f64>()
        && f.is_finite()
    {
        return Number::from_f64(f);
    }
    None
}

/// Edits an existing (or absent) OMP YAML configuration, updating only `bash.patterns` and
/// `tools.approvalMode` while preserving comments and sibling keys verbatim.
///
/// # Errors
///
/// Returns an error containing `"YAML"` when existing text cannot be parsed as YAML, or `"mapping"`
/// when a non-empty existing config is not a YAML mapping.
pub fn edit_omp_config(existing: Option<&str>, encoded: &Value) -> Result<String, String> {
    let clean_existing = existing.map(strip_bom).unwrap_or("");
    if !clean_existing.trim().is_empty() {
        let parsed = parse_yaml(clean_existing)?;
        if !parsed.is_object() {
            return Err("OMP config must be a YAML mapping".to_owned());
        }
    }

    let enc_obj = encoded.as_object();
    let desired_patterns = enc_obj
        .and_then(|m| m.get("bash"))
        .and_then(Value::as_object)
        .and_then(|b| b.get("patterns"))
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty());
    let desired_approval_mode = enc_obj
        .and_then(|m| m.get("tools"))
        .and_then(Value::as_object)
        .and_then(|t| t.get("approvalMode"))
        .and_then(Value::as_str);

    let mut lines: Vec<String> = if clean_existing.is_empty() {
        Vec::new()
    } else {
        clean_existing.split('\n').map(str::to_owned).collect()
    };
    if lines.last().is_some_and(String::is_empty) {
        lines.pop();
    }

    // Check top-level `bash:` and subkey `patterns:`.
    edit_section(
        &mut lines,
        "bash",
        "patterns",
        desired_patterns.map(|v| render_patterns_lines(v)),
    )?;
    // Check top-level `tools:` and subkey `approvalMode:`. Only update when encoded sets
    // `tools.approvalMode`; leave any existing `approvalMode` intact when policy specifies none.
    if let Some(mode) = desired_approval_mode {
        edit_section(
            &mut lines,
            "tools",
            "approvalMode",
            Some(vec![format!(
                "  approvalMode: {}",
                format_yaml_scalar(mode)
            )]),
        )?;
    }

    if lines.is_empty() {
        return Ok("{}\n".to_owned());
    }
    let mut result = lines.join("\n");
    result.push('\n');
    Ok(result)
}

/// Renders a JSON [`Value`] into YAML text ending with `\n`.
#[must_use]
pub fn render_yaml(value: &Value) -> String {
    let mut out = String::new();
    render_yaml_node(value, 0, &mut out);
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn render_yaml_node(value: &Value, indent: usize, out: &mut String) {
    let pad = " ".repeat(indent);
    match value {
        Value::Null => out.push_str("null\n"),
        Value::Bool(b) => out.push_str(&format!("{b}\n")),
        Value::Number(n) => out.push_str(&format!("{n}\n")),
        Value::String(s) => out.push_str(&format!("{}\n", format_yaml_scalar(s))),
        Value::Array(arr) => {
            if arr.is_empty() {
                out.push_str("[]\n");
                return;
            }
            for item in arr {
                out.push_str(&pad);
                match item {
                    Value::Object(map) if !map.is_empty() => {
                        let mut iter = map.iter();
                        if let Some((first_k, first_v)) = iter.next() {
                            out.push_str("- ");
                            out.push_str(&format_yaml_key(first_k));
                            out.push(':');
                            if is_inline_scalar(first_v) {
                                out.push(' ');
                                render_yaml_node(first_v, indent + 2, out);
                            } else {
                                out.push('\n');
                                render_yaml_node(first_v, indent + 4, out);
                            }
                            for (k, v) in iter {
                                out.push_str(&" ".repeat(indent + 2));
                                out.push_str(&format_yaml_key(k));
                                out.push(':');
                                if is_inline_scalar(v) {
                                    out.push(' ');
                                    render_yaml_node(v, indent + 2, out);
                                } else {
                                    out.push('\n');
                                    render_yaml_node(v, indent + 4, out);
                                }
                            }
                        }
                    }
                    Value::Array(inner) if !inner.is_empty() => {
                        out.push_str("-\n");
                        render_yaml_node(item, indent + 2, out);
                    }
                    _ => {
                        out.push_str("- ");
                        render_yaml_node(item, indent + 2, out);
                    }
                }
            }
        }
        Value::Object(map) => {
            if map.is_empty() {
                out.push_str("{}\n");
                return;
            }
            for (k, v) in map {
                out.push_str(&pad);
                out.push_str(&format_yaml_key(k));
                out.push(':');
                if is_inline_scalar(v) {
                    out.push(' ');
                    render_yaml_node(v, indent, out);
                } else {
                    out.push('\n');
                    render_yaml_node(v, indent + 2, out);
                }
            }
        }
    }
}

fn is_inline_scalar(v: &Value) -> bool {
    match v {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(m) => m.is_empty(),
    }
}

fn format_yaml_key(k: &str) -> String {
    format_yaml_scalar(k)
}

fn render_patterns_lines(patterns: &[Value]) -> Vec<String> {
    let mut out = vec!["  patterns:".to_owned()];
    for item in patterns {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let match_str = obj.get("match").and_then(Value::as_str).unwrap_or("");
        let approval_str = obj
            .get("approval")
            .and_then(Value::as_str)
            .unwrap_or("prompt");
        out.push(format!("    - match: {}", format_yaml_scalar(match_str)));
        out.push(format!(
            "      approval: {}",
            format_yaml_scalar(approval_str)
        ));
    }
    out
}

fn format_yaml_scalar(s: &str) -> String {
    let safe_plain = !s.is_empty()
        && !s.starts_with([
            '-', '?', ':', '@', '`', '&', '*', '!', '|', '>', '\'', '"', '%', '{', '[', '#',
        ])
        && !s.ends_with(':')
        && !s.contains(": ")
        && !s.contains(" #")
        && !s.contains(['\n', '\r'])
        && !matches!(
            s,
            "true" | "false" | "null" | "~" | "True" | "False" | "Null" | "TRUE" | "FALSE" | "NULL"
        )
        && s.trim() == s;
    if safe_plain && s.parse::<f64>().is_err() {
        s.to_owned()
    } else {
        serde_json::to_string(s).unwrap_or_else(|_| format!("\"{s}\""))
    }
}

/// Top-level line is at indent 0, not empty, not `#`, starting with `<key>:`.
fn find_top_key(lines: &[String], key: &str) -> Option<(usize, usize)> {
    let prefix = format!("{key}:");
    let mut idx = 0usize;
    while idx < lines.len() {
        let line = &lines[idx];
        let trimmed = line.trim();
        if !line.starts_with([' ', '\t'])
            && !trimmed.is_empty()
            && !trimmed.starts_with('#')
            && let Some(after) = line.strip_prefix(&prefix)
            && (after.is_empty()
                || after.starts_with(' ')
                || after.starts_with('\t')
                || after.starts_with('#'))
        {
            let start = idx;
            let mut end = idx + 1;
            while end < lines.len() {
                let l = &lines[end];
                let t = l.trim();
                if !l.starts_with([' ', '\t']) && !t.is_empty() && !t.starts_with('#') {
                    break;
                }
                end += 1;
            }
            // Exclude trailing blank/comment lines at end of section unless inside block.
            while end > start + 1 && lines[end - 1].trim().is_empty() {
                end -= 1;
            }
            return Some((start, end));
        }
        idx += 1;
    }
    None
}

fn find_child_key(
    lines: &[String],
    sec_start: usize,
    sec_end: usize,
    subkey: &str,
) -> Option<(usize, usize)> {
    // First determine child indentation inside section.
    let mut i = sec_start + 1;
    let sub_prefix = format!("{subkey}:");
    while i < sec_end {
        let line = &lines[i];
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        if indent > 0
            && !trimmed.starts_with('#')
            && let Some(after) = trimmed.strip_prefix(&sub_prefix)
            && (after.is_empty()
                || after.starts_with(' ')
                || after.starts_with('\t')
                || after.starts_with('#'))
        {
            let sub_start = i;
            let mut sub_end = i + 1;
            while sub_end < sec_end {
                let l = &lines[sub_end];
                let t = l.trim_start();
                let ind = l.len() - t.len();
                if t.is_empty() || t.starts_with('#') {
                    sub_end += 1;
                    continue;
                }
                if ind > indent || (ind == indent && t.starts_with("- ")) {
                    sub_end += 1;
                } else {
                    break;
                }
            }
            while sub_end > sub_start + 1 && lines[sub_end - 1].trim().is_empty() {
                sub_end -= 1;
            }
            return Some((sub_start, sub_end));
        }
        i += 1;
    }
    None
}

fn edit_section(
    lines: &mut Vec<String>,
    top_key: &str,
    sub_key: &str,
    desired_sub_lines: Option<Vec<String>>,
) -> Result<(), String> {
    match find_top_key(lines, top_key) {
        Some((sec_start, sec_end)) => {
            // Ensure section is not an inline scalar / flow mapping on `top_key: ...` if replacing.
            let header_rest = lines[sec_start]
                .strip_prefix(&format!("{top_key}:"))
                .unwrap_or("")
                .trim();
            let header_has_inline_val = !header_rest.is_empty() && !header_rest.starts_with('#');
            if header_has_inline_val && desired_sub_lines.is_some() {
                if header_rest == "{}" {
                    lines[sec_start] = format!("{top_key}:");
                } else {
                    return Err(format!("OMP {top_key} must be a YAML mapping"));
                }
            }

            match (
                find_child_key(lines, sec_start, sec_end, sub_key),
                desired_sub_lines,
            ) {
                (Some((sub_start, sub_end)), Some(new_lines)) => {
                    // Re-indent `new_lines` to match existing subkey indent if different.
                    let existing_indent_len =
                        lines[sub_start].len() - lines[sub_start].trim_start().len();
                    let adjusted = reindent_block(&new_lines, 2, existing_indent_len);
                    lines.splice(sub_start..sub_end, adjusted);
                }
                (Some((sub_start, sub_end)), None) => {
                    lines.splice(sub_start..sub_end, std::iter::empty());
                    // Re-check if section header now has no content lines at all.
                    if let Some((s, e)) = find_top_key(lines, top_key) {
                        let has_content = (s + 1..e).any(|idx| {
                            let t = lines[idx].trim();
                            !t.is_empty() && !t.starts_with('#')
                        });
                        if !has_content {
                            lines.splice(s..e, std::iter::empty());
                        }
                    }
                }
                (None, Some(new_lines)) => {
                    // Find indentation of existing child keys in this section, else default 2 spaces.
                    let child_indent = (sec_start + 1..sec_end)
                        .find_map(|idx| {
                            let t = lines[idx].trim_start();
                            (!t.is_empty() && !t.starts_with('#'))
                                .then_some(lines[idx].len() - t.len())
                        })
                        .unwrap_or(2);
                    let adjusted = reindent_block(&new_lines, 2, child_indent);
                    lines.splice(sec_end..sec_end, adjusted);
                }
                (None, None) => {}
            }
        }
        None => {
            if let Some(new_lines) = desired_sub_lines {
                lines.push(format!("{top_key}:"));
                lines.extend(new_lines);
            }
        }
    }
    Ok(())
}

fn reindent_block(block: &[String], from_base: usize, to_base: usize) -> Vec<String> {
    if from_base == to_base {
        return block.to_vec();
    }
    let pad = " ".repeat(to_base);
    block
        .iter()
        .map(|l| {
            let trimmed = l
                .strip_prefix(&" ".repeat(from_base))
                .unwrap_or(l.trim_start());
            format!("{pad}{trimmed}")
        })
        .collect()
}
