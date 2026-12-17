//! Confinement policy generation keeping file tools (`Read`, `Edit`, `Write`) within roots.

use std::collections::HashSet;

use crate::schema::{AgentPermissionPolicy, PermissionMode, PermissionTiers, Rule, RuleTier};

/// Behaviour for file tool calls outside the confined roots.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OutsideBehaviour {
    /// Prompt interactively (maps to `restricted`).
    #[default]
    Ask,
    /// Refuse unconditionally (maps to `readonly`).
    Deny,
}

/// Options accepted by [`confine`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfineOptions {
    /// Directories the file tools may reach. Relative paths resolve against `cwd`.
    pub roots: Vec<String>,
    /// Agent's working directory (`additionalDirectories` omits `cwd`).
    pub cwd: String,
    /// Behaviour outside the roots (defaults to [`OutsideBehaviour::Ask`]).
    pub outside: OutsideBehaviour,
}

const FILE_TOOLS: &[&str] = &["Read", "Edit", "Write"];
const TRAVERSAL_DENIES: &[&str] = &["..", "../*", "*/..", "*/../*"];

fn escape_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch == '\\' || ch == '*' {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Pure sans-I/O POSIX path resolution matching Node's `path.resolve(cwd, path)` on Unix paths.
pub(crate) fn resolve_posix(cwd: &str, path: &str) -> String {
    let combined = if path.starts_with('/') {
        path.to_owned()
    } else if cwd.ends_with('/') {
        format!("{cwd}{path}")
    } else {
        format!("{cwd}/{path}")
    };

    let mut stack: Vec<&str> = Vec::new();
    for segment in combined.split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                stack.pop();
            }
            s => stack.push(s),
        }
    }
    if stack.is_empty() {
        "/".to_owned()
    } else {
        format!("/{}", stack.join("/"))
    }
}

/// Generates a canonical policy confining `Read`, `Edit`, and `Write` to `options.roots`.
///
/// # Errors
///
/// Returns an error if `options.roots` is empty.
pub fn confine(options: &ConfineOptions) -> Result<AgentPermissionPolicy, String> {
    let cwd_resolved = resolve_posix("/", &options.cwd);
    let mut roots = Vec::new();
    let mut seen = HashSet::new();
    for root in &options.roots {
        let resolved = resolve_posix(&cwd_resolved, root);
        if seen.insert(resolved.clone()) {
            roots.push(resolved);
        }
    }
    if roots.is_empty() {
        return Err("at least one root is required".to_owned());
    }

    let mut rules = Vec::new();
    for root in &roots {
        let below = if root.ends_with('/') {
            root.clone()
        } else {
            format!("{root}/")
        };
        for &tool in FILE_TOOLS {
            rules.push(Rule {
                tool: tool.to_owned(),
                pattern: Some(escape_path(root)),
                tier: RuleTier::Allow,
                approvers: None,
                hidden: None,
                when: None,
            });
            rules.push(Rule {
                tool: tool.to_owned(),
                pattern: Some(format!("{}*", escape_path(&below))),
                tier: RuleTier::Allow,
                approvers: None,
                hidden: None,
                when: None,
            });
        }
    }

    for &tool in FILE_TOOLS {
        for &pattern in TRAVERSAL_DENIES {
            rules.push(Rule {
                tool: tool.to_owned(),
                pattern: Some(pattern.to_owned()),
                tier: RuleTier::Deny,
                approvers: None,
                hidden: None,
                when: None,
            });
        }
    }

    let additional_directories: Vec<String> =
        roots.into_iter().filter(|r| r != &cwd_resolved).collect();

    Ok(AgentPermissionPolicy {
        default_mode: Some(match options.outside {
            OutsideBehaviour::Deny => PermissionMode::Readonly,
            OutsideBehaviour::Ask => PermissionMode::Restricted,
        }),
        rules: Some(rules),
        permissions: (!additional_directories.is_empty()).then_some(PermissionTiers {
            additional_directories: Some(additional_directories),
            ..Default::default()
        }),
        ..Default::default()
    })
}
