//! Git remote normalisation so `when.remote` compares the same repository across URL spellings.

/// Reduces a git remote to `host/path` in lower case without scheme, credentials, port,
/// trailing slash, or `.git` suffix.
///
/// Local paths keep their structure intact. Returns an empty string when a network remote cannot
/// be interpreted unambiguously without risking credential leakage or host look-alikes.
#[must_use]
pub fn normalise_remote(remote: &str) -> String {
    let Some(interpreted) = interpret(remote) else {
        return String::new();
    };
    let lower = interpreted.to_lowercase();
    let trimmed = lower.trim_end_matches('/');
    let stripped = trimmed.strip_suffix(".git").unwrap_or(trimmed);
    stripped.trim_end_matches('/').to_owned()
}

fn interpret(remote: &str) -> Option<String> {
    let edge = remote.chars().next().is_some_and(char::is_whitespace)
        || remote.chars().next_back().is_some_and(char::is_whitespace);

    if let Some((scheme, rest)) = parse_scheme_prefix(remote) {
        return from_url(&scheme.to_ascii_lowercase(), rest, edge);
    }

    if is_windows_drive_path(remote) {
        return Some(remote.to_owned());
    }

    let head = match remote.find('/') {
        Some(slash) => &remote[..slash],
        None => remote,
    };
    if !head.contains(':') {
        return Some(remote.to_owned());
    }

    match head.rfind('@') {
        None => from_scp(remote, false, edge),
        Some(at) => from_scp(&remote[at + 1..], head[..at].contains(':'), edge),
    }
}

fn parse_scheme_prefix(remote: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = remote.split_once("://")?;
    let mut chars = scheme.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
        return None;
    }
    Some((scheme, rest))
}

fn is_windows_drive_path(remote: &str) -> bool {
    let bytes = remote.as_bytes();
    bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
}

fn from_url(scheme: &str, rest: &str, edge: bool) -> Option<String> {
    let end = rest.find(['/', '?', '#']);
    let (authority, tail) = match end {
        Some(idx) => (&rest[..idx], without_query_and_fragment(&rest[idx..])),
        None => (rest, ""),
    };
    if authority.contains('\\') {
        return None;
    }

    if authority.is_empty() {
        return (scheme == "file").then(|| tail.to_owned());
    }
    if edge {
        return None;
    }

    let host_port = match authority.rfind('@') {
        Some(at) => &authority[at + 1..],
        None => authority,
    };
    let bare_host = strip_optional_port(host_port)?;
    let name = clean_host(Some(bare_host))?;
    let path = checked_path(tail.strip_prefix('/').unwrap_or(tail), true)?;
    if path.is_empty() {
        Some(name)
    } else {
        Some(format!("{name}/{path}"))
    }
}

fn strip_optional_port(host_port: &str) -> Option<&str> {
    if host_port.starts_with('[') {
        let close = host_port.find(']')?;
        let host = &host_port[..=close];
        let rest = &host_port[close + 1..];
        if rest.is_empty() {
            return Some(host);
        }
        let port = rest.strip_prefix(':')?;
        return port.bytes().all(|b| b.is_ascii_digit()).then_some(host);
    }

    match host_port.split_once(':') {
        Some((host, port)) => {
            if host.contains('[') || host.contains(']') || !port.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            Some(host)
        }
        None => (!host_port.contains('[') && !host_port.contains(']')).then_some(host_port),
    }
}

fn from_scp(rest: &str, strict: bool, edge: bool) -> Option<String> {
    let split = if rest.starts_with('[') {
        rest.find(']').and_then(|close| {
            rest.get(close + 1..)
                .and_then(|r| r.strip_prefix(':'))
                .map(|path| (&rest[..=close], path))
        })
    } else {
        None
    }
    .or_else(|| {
        let (host, path) = rest.split_once(':')?;
        (!host.contains('/')).then_some((host, path))
    });

    let Some((host, path)) = split else {
        return (!strict).then(|| rest.to_owned());
    };
    if host.encode_utf16().count() < 2 {
        return (!strict).then(|| rest.to_owned());
    }
    if edge {
        return None;
    }
    let name = clean_host(Some(host))?;
    let trimmed = path.strip_prefix('/').unwrap_or(path);
    let checked = checked_path(without_query_and_fragment(trimmed), false)?;
    if checked.is_empty() {
        Some(name)
    } else {
        Some(format!("{name}/{checked}"))
    }
}

fn clean_host(host: Option<&str>) -> Option<String> {
    let host = host.filter(|h| !h.is_empty())?;
    if host.starts_with('[') {
        let inner = host.get(1..host.len().saturating_sub(1))?;
        return is_canonical_ipv6(inner).then(|| host.to_owned());
    }
    let lower = host.to_ascii_lowercase();
    let name = lower.strip_suffix('.').unwrap_or(&lower);
    if !host.is_ascii() || !is_valid_dns_labels(name) {
        return None;
    }
    let last = match name.rfind('.') {
        Some(idx) => &name[idx + 1..],
        None => name,
    };
    if (!last.is_empty() && last.bytes().all(|b| b.is_ascii_digit())) || last.starts_with("0x") {
        return is_canonical_ipv4(name).then(|| name.to_owned());
    }
    Some(name.to_owned())
}

fn is_valid_dns_labels(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    name.split('.').all(|label| {
        !label.is_empty()
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

fn is_canonical_ipv4(text: &str) -> bool {
    let mut count = 0usize;
    for octet in text.split('.') {
        count += 1;
        if octet.is_empty() || octet.len() > 3 || !octet.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        if octet.len() > 1 && octet.starts_with('0') {
            return false;
        }
        if octet.parse::<u16>().ok().is_none_or(|v| v > 255) {
            return false;
        }
    }
    count == 4
}

fn is_canonical_ipv6(text: &str) -> bool {
    let halves: Vec<&str> = text.split("::").collect();
    if halves.len() > 2 {
        return false;
    }
    fn parse_groups(part: &str) -> Option<Vec<&str>> {
        if part.is_empty() {
            return Some(Vec::new());
        }
        let found: Vec<&str> = part.split(':').collect();
        found
            .iter()
            .all(|g| {
                !g.is_empty()
                    && g.len() <= 4
                    && g.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
            .then_some(found)
    }
    let Some(left) = parse_groups(halves[0]) else {
        return false;
    };
    let right = if halves.len() == 2 {
        let Some(groups) = parse_groups(halves[1]) else {
            return false;
        };
        groups
    } else {
        Vec::new()
    };

    let all: Vec<&str> = if halves.len() == 1 {
        left
    } else {
        let sum = left.len() + right.len();
        if sum >= 8 {
            return false;
        }
        let missing = 8 - sum;
        let mut combined = Vec::with_capacity(8);
        combined.extend(left);
        combined.extend(std::iter::repeat_n("0", missing));
        combined.extend(right);
        combined
    };

    if all.len() != 8 {
        return false;
    }

    let plain: Vec<String> = all
        .iter()
        .filter_map(|g| u16::from_str_radix(g, 16).ok().map(|v| format!("{v:x}")))
        .collect();
    if plain.len() != 8 {
        return false;
    }

    let mut best_start: Option<usize> = None;
    let mut best_length: usize = 1;
    for start in 0..8 {
        let mut length = 0;
        while start + length < 8 && plain[start + length] == "0" {
            length += 1;
        }
        if length > best_length {
            best_start = Some(start);
            best_length = length;
        }
    }

    let canonical = match best_start {
        None => plain.join(":"),
        Some(start) => {
            let left_str = plain[..start].join(":");
            let right_str = plain[start + best_length..].join(":");
            format!("{left_str}::{right_str}")
        }
    };
    canonical == text
}

fn checked_path(path: &str, decoded: bool) -> Option<String> {
    let mut body = path.trim_end_matches('/').to_owned();
    if body.is_empty() {
        return Some(String::new());
    }
    if body.contains(['\\', '@']) || has_control(&body) || has_non_ascii(&body) {
        return None;
    }
    if decoded {
        body = body.replace(' ', "%20");
        if body.replace("%20", "").contains('%') {
            return None;
        }
    } else if body.contains(['%', ' ']) {
        return None;
    }

    let segments: Vec<&str> = body.split('/').collect();
    for segment in &segments {
        if segment.is_empty() || *segment == "." || *segment == ".." {
            return None;
        }
    }
    if segments
        .last()
        .is_some_and(|last| last.eq_ignore_ascii_case(".git"))
    {
        return None;
    }
    Some(body)
}

fn without_query_and_fragment(text: &str) -> &str {
    match text.find(['?', '#']) {
        Some(idx) => &text[..idx],
        None => text,
    }
}

fn has_control(text: &str) -> bool {
    text.bytes().any(|b| b < 0x20 || b == 0x7f)
}

fn has_non_ascii(text: &str) -> bool {
    !text.is_ascii()
}
