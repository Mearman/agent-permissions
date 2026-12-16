//! BOM-aware strict JSON / JSONC parser, duplicate-key detector, and formatting/comment-preserving
//! JSON splicer matching `src/agent-files.ts`.

use serde_json::{Map, Number, Value};

use crate::sync_error::{SyncRefusalReason, SyncRefusedError};

/// UTF-8 byte order mark prefix.
pub const BYTE_ORDER_MARK: &str = "\u{FEFF}";

/// Returns `true` when `text` contains only whitespace and an optional UTF-8 BOM.
#[must_use]
pub fn is_blank(text: &str) -> bool {
    strip_bom(text).trim().is_empty()
}

/// Strips a leading UTF-8 BOM if present.
#[must_use]
pub fn strip_bom(text: &str) -> &str {
    text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text)
}

/// Parses strict JSON, stripping a leading UTF-8 BOM when present.
///
/// # Errors
///
/// Returns `"{source}: invalid JSON"` (or `"invalid JSON"` if `source` is `None`) on syntax error
/// or comments/trailing commas.
pub fn parse_json(text: &str, source: Option<&str>) -> Result<Value, String> {
    let clean = strip_bom(text);
    serde_json::from_str(clean).map_err(|_| match source {
        Some(s) if !s.is_empty() => format!("{s}: invalid JSON"),
        _ => "invalid JSON".to_owned(),
    })
}

/// Parses a native config file as JSONC when `allow_jsonc` is true or strict JSON otherwise.
///
/// # Errors
///
/// Returns a message beginning with `"{source}: "` describing strict comment/trailing-comma
/// rejections or invalid JSON syntax.
pub fn parse_native_json(text: &str, source: &str, allow_jsonc: bool) -> Result<Value, String> {
    let clean = strip_bom(text);
    if allow_jsonc {
        return parse_jsonc(clean)
            .map(|p| p.value)
            .map_err(|_| format!("{source}: invalid JSON"));
    }

    if let Ok(v) = serde_json::from_str::<Value>(clean) {
        return Ok(v);
    }

    if parse_jsonc(clean).is_ok() {
        return Err(format!(
            "{source}: comments and trailing commas are not valid here, because the agent reads this file as strict JSON"
        ));
    }

    Err(format!("{source}: invalid JSON"))
}

/// One property entry recorded inside a JSONC object CST node.
#[derive(Clone, Debug)]
pub struct JsonProperty {
    /// Decoded property name.
    pub key: String,
    /// Byte offset of the opening quote of `key`.
    pub key_start: usize,
    /// Exclusive end byte offset of this `key: value` pair (`value.end`).
    pub prop_end: usize,
    /// 1-based line of the property key.
    pub key_line: usize,
    /// 1-based UTF-8 column of the property key.
    pub key_col: usize,
    /// Value CST node.
    pub value: JsonNode,
}

/// Kind of CST node parsed from a JSONC document.
#[derive(Clone, Debug)]
pub enum JsonKind {
    /// `null`
    Null,
    /// Boolean literal.
    Bool(bool),
    /// Numeric literal.
    Number(Number),
    /// Decoded string literal.
    String(String),
    /// JSON array elements.
    Array(Vec<JsonNode>),
    /// JSON object properties in source order (preserving duplicate keys).
    Object {
        /// Parsed properties in document order.
        properties: Vec<JsonProperty>,
        /// Byte offset of `{`.
        lbrace: usize,
        /// Exclusive end byte offset past `}`.
        rbrace: usize,
    },
}

/// Concrete syntax tree node with original byte spans.
#[derive(Clone, Debug)]
pub struct JsonNode {
    /// Start byte offset in `text`.
    pub start: usize,
    /// Exclusive end byte offset in `text`.
    pub end: usize,
    /// Typed node payload.
    pub kind: JsonKind,
    /// Semantic [`serde_json::Value`] corresponding to this node.
    pub value: Value,
}

/// Parsed JSONC document containing CST and decoded [`Value`].
#[derive(Clone, Debug)]
pub struct ParsedJsonc {
    /// Root CST node.
    pub root: JsonNode,
    /// Semantic [`Value`] (`serde_json` representation).
    pub value: Value,
}

/// Parses JSON with optional `//` and `/* ... */` comments, trailing commas, and leading UTF-8 BOM.
///
/// # Errors
///
/// Returns an error description when syntax is malformed or trailing non-comment text appears.
pub fn parse_jsonc(text: &str) -> Result<ParsedJsonc, String> {
    let start_pos = if text.starts_with(BYTE_ORDER_MARK) {
        BYTE_ORDER_MARK.len()
    } else {
        0
    };
    let mut parser = Parser {
        src: text,
        pos: start_pos,
    };
    parser.skip_ws_and_comments()?;
    let root = parser.parse_value()?;
    parser.skip_ws_and_comments()?;
    if parser.pos < text.len() {
        let (line, col) = line_col(text, parser.pos);
        return Err(format!("unexpected trailing character at {line}:{col}"));
    }
    let value = root.value.clone();
    Ok(ParsedJsonc { root, value })
}

/// Refuses editing `path` when any key along `path` occurs more than once inside its parent
/// object, reporting every occurrence as `line:col`.
///
/// # Errors
///
/// Returns [`SyncRefusedError`] with [`SyncRefusalReason::DuplicateKey`].
pub fn refuse_duplicates(text: &str, path: &[&str], source: &str) -> Result<(), SyncRefusedError> {
    let Ok(parsed) = parse_jsonc(text) else {
        return Ok(());
    };
    let mut cur = &parsed.root;
    for &key in path {
        let JsonKind::Object { properties, .. } = &cur.kind else {
            return Ok(());
        };
        let matching: Vec<&JsonProperty> = properties.iter().filter(|p| p.key == key).collect();
        if matching.len() > 1 {
            let where_str = matching
                .iter()
                .map(|p| format!("{}:{}", p.key_line, p.key_col))
                .collect::<Vec<_>>()
                .join(" and ");
            return Err(SyncRefusedError::new(
                source,
                SyncRefusalReason::DuplicateKey,
                format!(
                    "holds the key \"{key}\" more than once (at {where_str}), so the value the agent reads cannot be edited safely; remove the duplicate"
                ),
            ));
        }
        let Some(first) = matching.first() else {
            return Ok(());
        };
        cur = &first.value;
    }
    Ok(())
}

/// Formatting characteristics detected from the original JSON/JSONC file.
#[derive(Clone, Debug)]
struct Layout {
    unit: String,
    eol: String,
    multiline: bool,
}

fn layout_of(text: &str) -> Layout {
    let eol = if text.contains("\r\n") {
        "\r\n".to_owned()
    } else {
        "\n".to_owned()
    };
    let multiline = text.contains('\n');
    let unit = text
        .lines()
        .find_map(|line| {
            let trimmed = line.trim_start_matches([' ', '\t']);
            if trimmed.is_empty() {
                return None;
            }
            let prefix_len = line.len() - trimmed.len();
            if prefix_len > 0 {
                let indent = &line[..prefix_len];
                if indent.starts_with('\t') {
                    Some("\t".to_owned())
                } else {
                    Some(indent.to_owned())
                }
            } else {
                None
            }
        })
        .unwrap_or_else(|| "  ".to_owned());

    Layout {
        unit,
        eol,
        multiline,
    }
}

fn line_indent(text: &str, offset: usize) -> &str {
    let start = text[..offset.min(text.len())]
        .rfind('\n')
        .map_or(0, |i| i + 1);
    let rest = &text[start..];
    let len = rest
        .bytes()
        .take_while(|b| *b == b' ' || *b == b'\t')
        .count();
    &rest[..len]
}

fn print_value(value: &Value, layout: &Layout, base: &str) -> String {
    if !layout.multiline {
        return serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned());
    }
    let formatter = serde_json::ser::PrettyFormatter::with_indent(layout.unit.as_bytes());
    let mut buf = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut buf, formatter);
    let pretty = if serde::Serialize::serialize(value, &mut ser).is_ok() {
        String::from_utf8(buf).unwrap_or_else(|_| "null".to_owned())
    } else {
        serde_json::to_string_pretty(value).unwrap_or_else(|_| "null".to_owned())
    };
    let joined = pretty
        .split('\n')
        .collect::<Vec<_>>()
        .join(&format!("\n{base}"));
    if layout.eol == "\n" {
        joined
    } else {
        joined.replace('\n', &layout.eol)
    }
}

enum Lookup<'a> {
    Found(&'a Value),
    Missing,
    Blocked { depth: usize },
}

fn lookup_value<'a>(root: &'a Value, path: &[&str]) -> Lookup<'a> {
    let mut current = root;
    for (depth, &key) in path.iter().enumerate() {
        let Some(obj) = current.as_object() else {
            return Lookup::Blocked { depth };
        };
        let Some(next) = obj.get(key) else {
            return Lookup::Missing;
        };
        current = next;
    }
    Lookup::Found(current)
}

/// Result of `find_node_at_location` in the CST.
fn find_node<'a>(node: &'a JsonNode, path: &[&str]) -> Option<&'a JsonNode> {
    let mut current = node;
    for &key in path {
        let JsonKind::Object { properties, .. } = &current.kind else {
            return None;
        };
        let prop = properties.iter().find(|p| p.key == key)?;
        current = &prop.value;
    }
    Some(current)
}

/// Replaces or removes every path in `modelled` within `current`, leaving every other byte of the
/// document (comments, formatting, key order, BOM) untouched.
///
/// # Errors
///
/// Returns [`SyncRefusedError`] on invalid JSON/JSONC syntax, non-object root, or duplicate keys.
pub fn edit_json_config(
    current: Option<&str>,
    wrapped: &Value,
    modelled: &[&[&str]],
    allow_jsonc: bool,
    source: &str,
) -> Result<String, SyncRefusedError> {
    let Some(raw) = current.filter(|s| !is_blank(s)) else {
        let mut rendered = serde_json::to_string_pretty(wrapped).map_err(|err| {
            SyncRefusedError::new(source, SyncRefusalReason::InvalidFormat, err.to_string())
        })?;
        rendered.push('\n');
        return Ok(rendered);
    };

    let bom = if raw.starts_with(BYTE_ORDER_MARK) {
        BYTE_ORDER_MARK
    } else {
        ""
    };
    let mut text = raw[bom.len()..].to_owned();
    let layout = layout_of(&text);

    for &path in modelled {
        let parsed_val = parse_native_json(&text, source, allow_jsonc).map_err(|err| {
            let detail = err
                .strip_prefix(&format!("{source}: "))
                .unwrap_or(&err)
                .to_owned();
            SyncRefusedError::new(source, SyncRefusalReason::InvalidFormat, detail)
        })?;
        if !parsed_val.is_object() {
            return Err(SyncRefusedError::new(
                source,
                SyncRefusalReason::NotAnObject,
                "the top level must be a JSON object",
            ));
        }

        let target: &[&str] = match lookup_value(&parsed_val, path) {
            Lookup::Blocked { depth } => &path[..depth],
            Lookup::Missing => {
                let mut missing_idx = 0usize;
                for depth in 0..path.len() {
                    if matches!(lookup_value(&parsed_val, &path[..=depth]), Lookup::Missing) {
                        missing_idx = depth;
                        break;
                    }
                }
                &path[..=missing_idx]
            }
            Lookup::Found(_) => path,
        };

        let previous = match lookup_value(&parsed_val, target) {
            Lookup::Found(v) => Some(v),
            _ => None,
        };
        let next = match lookup_value(wrapped, target) {
            Lookup::Found(v) => Some(v),
            _ => None,
        };

        refuse_duplicates(&text, path, source)?;

        if previous == next {
            continue;
        }

        text = apply_path_splice(&text, target, next, &layout)
            .map_err(|msg| SyncRefusedError::new(source, SyncRefusalReason::InvalidFormat, msg))?;
    }

    Ok(format!("{bom}{text}"))
}

fn apply_path_splice(
    text: &str,
    path: &[&str],
    next: Option<&Value>,
    layout: &Layout,
) -> Result<String, String> {
    let parsed = parse_jsonc(text)?;

    if next.is_none() {
        let Some((&key, parent_path)) = path.split_last() else {
            return Err("cannot remove root node".to_owned());
        };
        let Some(parent_node) = find_node(&parsed.root, parent_path) else {
            return Ok(text.to_owned());
        };
        let JsonKind::Object { properties, .. } = &parent_node.kind else {
            return Ok(text.to_owned());
        };
        let Some(idx) = properties.iter().position(|p| p.key == key) else {
            return Ok(text.to_owned());
        };
        let prop = &properties[idx];
        let (rm_start, rm_end) = compute_removal_span(text, properties, idx, prop);
        let mut out = String::with_capacity(text.len());
        out.push_str(&text[..rm_start]);
        out.push_str(&text[rm_end..]);
        return Ok(out);
    }

    let Some(new_val) = next else {
        return Ok(text.to_owned());
    };

    if let Some(existing_val_node) = find_node(&parsed.root, path) {
        let base = line_indent(text, existing_val_node.start);
        let replacement = print_value(new_val, layout, base);
        let mut out = String::with_capacity(text.len() + replacement.len());
        out.push_str(&text[..existing_val_node.start]);
        out.push_str(&replacement);
        out.push_str(&text[existing_val_node.end..]);
        return Ok(out);
    }

    let Some((&key, parent_path)) = path.split_last() else {
        return Err("empty path for insertion".to_owned());
    };
    let Some(parent_node) = find_node(&parsed.root, parent_path) else {
        return Err("the document has no object to insert into".to_owned());
    };
    let JsonKind::Object {
        properties, lbrace, ..
    } = &parent_node.kind
    else {
        return Err("the document has no object to insert into".to_owned());
    };

    let key_text = serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""));
    let (insert_at, insertion) = if let Some(last) = properties.last() {
        let block = text[parent_node.start..last.key_start].contains('\n');
        let indent = line_indent(text, last.key_start);
        let last_slice = &text[last.key_start..last.value.start];
        let spaced = has_space_after_colon(last_slice);
        let content = if block {
            format!(
                ",{}{}{}: {}",
                layout.eol,
                indent,
                key_text,
                print_value(new_val, layout, indent)
            )
        } else {
            let compact_layout = Layout {
                unit: layout.unit.clone(),
                eol: layout.eol.clone(),
                multiline: false,
            };
            let sp = if spaced { " " } else { "" };
            format!(
                ",{sp}{key_text}:{sp}{}",
                print_value(new_val, &compact_layout, "")
            )
        };
        (last.prop_end, content)
    } else {
        let outer = line_indent(text, parent_node.start);
        let inner = format!("{outer}{}", layout.unit);
        let content = if layout.multiline {
            format!(
                "{}{}{}: {}{}{}",
                layout.eol,
                inner,
                key_text,
                print_value(new_val, layout, &inner),
                layout.eol,
                outer
            )
        } else {
            format!("{key_text}:{}", print_value(new_val, layout, ""))
        };
        (lbrace + 1, content)
    };

    let mut out = String::with_capacity(text.len() + insertion.len());
    out.push_str(&text[..insert_at]);
    out.push_str(&insertion);
    out.push_str(&text[insert_at..]);
    Ok(out)
}

fn has_space_after_colon(between_key_and_val: &str) -> bool {
    between_key_and_val.find(':').is_some_and(|c| {
        between_key_and_val[c + 1..].starts_with(|ch: char| ch.is_ascii_whitespace())
    })
}

fn compute_removal_span(
    text: &str,
    properties: &[JsonProperty],
    idx: usize,
    prop: &JsonProperty,
) -> (usize, usize) {
    if idx + 1 < properties.len() {
        let next = &properties[idx + 1];
        let cur_line_start = text[..prop.key_start].rfind('\n').map_or(0, |p| p + 1);
        let cur_prefix_ws = text[cur_line_start..prop.key_start]
            .chars()
            .all(|c| c == ' ' || c == '\t');
        let start = if cur_prefix_ws && cur_line_start > 0 {
            cur_line_start
        } else {
            prop.key_start
        };
        let next_line_start = text[..next.key_start].rfind('\n').map_or(0, |p| p + 1);
        let next_prefix_ws = text[next_line_start..next.key_start]
            .chars()
            .all(|c| c == ' ' || c == '\t');
        let end = if next_line_start > prop.prop_end && next_prefix_ws {
            next_line_start
        } else {
            next.key_start
        };
        (start, end)
    } else if idx > 0 {
        let prev = &properties[idx - 1];
        let between = &text[prev.prop_end..prop.key_start];
        let start = between
            .find(',')
            .map_or(prev.prop_end, |c| prev.prop_end + c);
        let after = &text[prop.prop_end..];
        let trailing_comma = after
            .find(|c: char| !c.is_ascii_whitespace())
            .filter(|i| after.as_bytes()[*i] == b',')
            .map_or(0, |i| i + 1);
        (start, prop.prop_end + trailing_comma)
    } else {
        // Sole property in the object.
        let after = &text[prop.prop_end..];
        let trailing_comma = after
            .find(|c: char| !c.is_ascii_whitespace())
            .filter(|i| after.as_bytes()[*i] == b',')
            .map_or(0, |i| i + 1);
        let cur_line_start = text[..prop.key_start].rfind('\n').map_or(0, |p| p + 1);
        let start = if text[cur_line_start..prop.key_start]
            .chars()
            .all(|c| c == ' ' || c == '\t')
            && cur_line_start > 0
        {
            // Remove starting right before newline preceding this line so empty `{}` isn't left with stale indent line.
            if cur_line_start >= 2 && text.as_bytes()[cur_line_start - 2] == b'\r' {
                cur_line_start - 2
            } else {
                cur_line_start - 1
            }
        } else {
            prop.key_start
        };
        (start, prop.prop_end + trailing_comma)
    }
}

// ---------------------------------------------------------------------------
// Recursive-descent JSONC parser
// ---------------------------------------------------------------------------

struct Parser<'a> {
    src: &'a str,
    pos: usize,
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.pos).copied()
    }

    fn err(&self, msg: &str) -> String {
        let (line, col) = line_col(self.src, self.pos);
        format!("{msg} at {line}:{col}")
    }

    fn skip_ws_and_comments(&mut self) -> Result<(), String> {
        loop {
            while let Some(b) = self.peek() {
                if matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                    self.pos += 1;
                } else {
                    break;
                }
            }
            if self.src[self.pos..].starts_with("//") {
                self.pos += 2;
                while let Some(b) = self.peek() {
                    if b == b'\n' {
                        break;
                    }
                    self.pos += 1;
                }
                continue;
            }
            if self.src[self.pos..].starts_with("/*") {
                self.pos += 2;
                let Some(rel_end) = self.src[self.pos..].find("*/") else {
                    return Err(self.err("unterminated block comment"));
                };
                self.pos += rel_end + 2;
                continue;
            }
            break;
        }
        Ok(())
    }

    fn parse_value(&mut self) -> Result<JsonNode, String> {
        self.skip_ws_and_comments()?;
        let Some(b) = self.peek() else {
            return Err(self.err("unexpected end of input"));
        };
        match b {
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b'"' => self.parse_string_node(),
            b't' => self.parse_keyword("true", JsonKind::Bool(true), Value::Bool(true)),
            b'f' => self.parse_keyword("false", JsonKind::Bool(false), Value::Bool(false)),
            b'n' => self.parse_keyword("null", JsonKind::Null, Value::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(self.err("unexpected token in JSON")),
        }
    }

    fn parse_keyword(
        &mut self,
        kw: &str,
        kind: JsonKind,
        value: Value,
    ) -> Result<JsonNode, String> {
        let start = self.pos;
        if self.src[self.pos..].starts_with(kw) {
            self.pos += kw.len();
            Ok(JsonNode {
                start,
                end: self.pos,
                kind,
                value,
            })
        } else {
            Err(self.err(&format!("expected '{kw}'")))
        }
    }

    fn parse_number(&mut self) -> Result<JsonNode, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(self.err("invalid number")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err("invalid fraction in number"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err("invalid exponent in number"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        let slice = &self.src[start..self.pos];
        let num: Number = serde_json::from_str(slice).map_err(|_| self.err("invalid number"))?;
        let value = Value::Number(num.clone());
        Ok(JsonNode {
            start,
            end: self.pos,
            kind: JsonKind::Number(num),
            value,
        })
    }

    fn parse_string_raw(&mut self) -> Result<(usize, usize, String), String> {
        let start = self.pos;
        if self.peek() != Some(b'"') {
            return Err(self.err("expected '\"'"));
        }
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.src.len() {
            let slice = &self.src[self.pos..];
            let Some(ch) = slice.chars().next() else {
                break;
            };
            match ch {
                '"' => {
                    self.pos += 1;
                    return Ok((start, self.pos, out));
                }
                '\\' => {
                    self.pos += 1;
                    let esc = self.src[self.pos..]
                        .chars()
                        .next()
                        .ok_or_else(|| self.err("unterminated escape sequence"))?;
                    self.pos += esc.len_utf8();
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let code1 = self.read_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code1) {
                                if self.src[self.pos..].starts_with("\\u") {
                                    self.pos += 2;
                                    let code2 = self.read_hex4()?;
                                    if (0xDC00..=0xDFFF).contains(&code2) {
                                        let combined = 0x10000
                                            + (((u32::from(code1) - 0xD800) << 10)
                                                | (u32::from(code2) - 0xDC00));
                                        let decoded =
                                            char::from_u32(combined).ok_or_else(|| {
                                                self.err("invalid unicode surrogate pair")
                                            })?;
                                        out.push(decoded);
                                        continue;
                                    }
                                }
                                return Err(self.err("unpaired UTF-16 surrogate"));
                            }
                            let decoded = char::from_u32(u32::from(code1))
                                .ok_or_else(|| self.err("invalid unicode scalar"))?;
                            out.push(decoded);
                        }
                        _ => return Err(self.err("invalid JSON string escape")),
                    }
                }
                c if c.is_control() && (c as u32) < 0x20 => {
                    return Err(self.err("unescaped control character in JSON string"));
                }
                c => {
                    self.pos += c.len_utf8();
                    out.push(c);
                }
            }
        }
        Err(self.err("unterminated JSON string"))
    }

    fn read_hex4(&mut self) -> Result<u16, String> {
        if self.pos + 4 > self.src.len() {
            return Err(self.err("incomplete \\uXXXX escape"));
        }
        let hex = &self.src[self.pos..self.pos + 4];
        let val = u16::from_str_radix(hex, 16).map_err(|_| self.err("invalid hex escape"))?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_string_node(&mut self) -> Result<JsonNode, String> {
        let (start, end, s) = self.parse_string_raw()?;
        Ok(JsonNode {
            start,
            end,
            kind: JsonKind::String(s.clone()),
            value: Value::String(s),
        })
    }

    fn parse_array(&mut self) -> Result<JsonNode, String> {
        let start = self.pos;
        self.pos += 1;
        let mut nodes = Vec::new();
        let mut values = Vec::new();
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(JsonNode {
                    start,
                    end: self.pos,
                    kind: JsonKind::Array(nodes),
                    value: Value::Array(values),
                });
            }
            let item = self.parse_value()?;
            values.push(item.value.clone());
            nodes.push(item);
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws_and_comments()?;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonNode {
                        start,
                        end: self.pos,
                        kind: JsonKind::Array(nodes),
                        value: Value::Array(values),
                    });
                }
                _ => return Err(self.err("expected ',' or ']' in JSON array")),
            }
        }
    }

    fn parse_object(&mut self) -> Result<JsonNode, String> {
        let lbrace = self.pos;
        self.pos += 1;
        let mut properties = Vec::new();
        let mut map = Map::new();
        loop {
            self.skip_ws_and_comments()?;
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(JsonNode {
                    start: lbrace,
                    end: self.pos,
                    kind: JsonKind::Object {
                        properties,
                        lbrace,
                        rbrace: self.pos,
                    },
                    value: Value::Object(map),
                });
            }
            let (key_start, _key_end, key) = self.parse_string_raw()?;
            let (key_line, key_col) = line_col(self.src, key_start);
            self.skip_ws_and_comments()?;
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':' after object key"));
            }
            self.pos += 1;
            let value = self.parse_value()?;
            let prop_end = value.end;
            map.insert(key.clone(), value.value.clone());
            properties.push(JsonProperty {
                key,
                key_start,
                prop_end,
                key_line,
                key_col,
                value,
            });
            self.skip_ws_and_comments()?;
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                    self.skip_ws_and_comments()?;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonNode {
                        start: lbrace,
                        end: self.pos,
                        kind: JsonKind::Object {
                            properties,
                            lbrace,
                            rbrace: self.pos,
                        },
                        value: Value::Object(map),
                    });
                }
                _ => return Err(self.err("expected ',' or '}' in JSON object")),
            }
        }
    }
}

fn line_col(src: &str, byte_pos: usize) -> (usize, usize) {
    let prefix = &src[..byte_pos.min(src.len())];
    let mut line = 1usize;
    let mut col = 1usize;
    for ch in prefix.chars() {
        if ch == '\n' {
            line += 1;
            col = 1;
        } else {
            col += 1;
        }
    }
    (line, col)
}
