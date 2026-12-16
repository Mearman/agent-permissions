//! Profile inheritance resolution (`extends`).
//!
//! Extending only adds: a profile's `deny`, `ask`, `allow`, and `additionalDirectories` lists are
//! its parents' lists followed by its own deduplicated in first-seen order, so a child cannot
//! remove a restriction a parent set. `defaultMode` is the profile's own if set, otherwise the
//! last parent's that specifies one.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::schema::{PermissionMode, PermissionTiers, ProfileTiers};

/// Describes an invalid profile `extends` reference or cycle.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileProblem {
    /// Name of the profile whose `extends` clause is invalid.
    pub profile: String,
    /// Human-readable description of the missing parent or inheritance cycle.
    pub message: String,
}

/// Checks every profile's `extends` list for missing parent profiles or inheritance cycles.
#[must_use]
pub fn profile_problems(profiles: Option<&BTreeMap<String, ProfileTiers>>) -> Vec<ProfileProblem> {
    let mut problems = Vec::new();
    let Some(all) = profiles else {
        return problems;
    };

    for (name, profile) in all {
        if let Some(parents) = &profile.extends {
            for parent in parents {
                if !all.contains_key(parent) {
                    problems.push(ProfileProblem {
                        profile: name.clone(),
                        message: format!(
                            "profile \"{name}\" extends \"{parent}\", which does not exist"
                        ),
                    });
                }
            }
        }
    }
    if !problems.is_empty() {
        return problems;
    }

    let mut path = Vec::new();
    for name in all.keys() {
        if let Some(cycle) = find_cycle(all, name, &mut path) {
            problems.push(ProfileProblem {
                profile: name.clone(),
                message: format!(
                    "profiles extend each other in a cycle: {}",
                    cycle.join(" -> ")
                ),
            });
            break;
        }
    }
    problems
}

fn find_cycle(
    profiles: &BTreeMap<String, ProfileTiers>,
    name: &str,
    path: &mut Vec<String>,
) -> Option<Vec<String>> {
    if let Some(pos) = path.iter().position(|entry| entry == name) {
        let mut cycle = path[pos..].to_vec();
        cycle.push(name.to_owned());
        return Some(cycle);
    }
    let profile = profiles.get(name)?;
    let parents = profile.extends.as_ref()?;
    path.push(name.to_owned());
    for parent in parents {
        if let Some(cycle) = find_cycle(profiles, parent, path) {
            path.pop();
            return Some(cycle);
        }
    }
    path.pop();
    None
}

/// Flattens `extends`: every profile gets its parents' rules ahead of its own with `extends` stripped.
///
/// # Errors
///
/// Returns an error string if a profile extends a nonexistent parent or profiles extend each other
/// in a cycle.
pub fn resolve_profiles(
    profiles: Option<&BTreeMap<String, ProfileTiers>>,
) -> Result<BTreeMap<String, PermissionTiers>, String> {
    let problems = profile_problems(profiles);
    if let Some(first) = problems.first() {
        return Err(first.message.clone());
    }
    let mut resolved = BTreeMap::new();
    let Some(all) = profiles else {
        return Ok(resolved);
    };

    for name in all.keys() {
        resolve_one(all, name, &mut resolved);
    }
    Ok(resolved)
}

fn resolve_one(
    all: &BTreeMap<String, ProfileTiers>,
    name: &str,
    resolved: &mut BTreeMap<String, PermissionTiers>,
) -> PermissionTiers {
    if let Some(cached) = resolved.get(name) {
        return cached.clone();
    }
    let Some(own) = all.get(name) else {
        return PermissionTiers::default();
    };

    let mut parent_tiers = Vec::new();
    if let Some(parents) = &own.extends {
        for parent in parents {
            parent_tiers.push(resolve_one(all, parent, resolved));
        }
    }

    let own_tiers = PermissionTiers {
        allow: own.allow.clone(),
        deny: own.deny.clone(),
        ask: own.ask.clone(),
        additional_directories: own.additional_directories.clone(),
        default_mode: own.default_mode,
    };

    let mut deny = Vec::new();
    let mut ask = Vec::new();
    let mut allow = Vec::new();
    let mut additional_directories = Vec::new();
    let mut default_mode: Option<PermissionMode> = None;

    for source in parent_tiers.into_iter().chain(std::iter::once(own_tiers)) {
        extend_unique(&mut deny, source.deny);
        extend_unique(&mut ask, source.ask);
        extend_unique(&mut allow, source.allow);
        extend_unique(&mut additional_directories, source.additional_directories);
        if source.default_mode.is_some() {
            default_mode = source.default_mode;
        }
    }

    let merged = PermissionTiers {
        allow: (!allow.is_empty()).then_some(allow),
        deny: (!deny.is_empty()).then_some(deny),
        ask: (!ask.is_empty()).then_some(ask),
        additional_directories: (!additional_directories.is_empty())
            .then_some(additional_directories),
        default_mode,
    };
    resolved.insert(name.to_owned(), merged.clone());
    merged
}

fn extend_unique(target: &mut Vec<String>, source: Option<Vec<String>>) {
    let Some(items) = source else {
        return;
    };
    let mut seen: HashSet<String> = target.iter().cloned().collect();
    for item in items {
        if seen.insert(item.clone()) {
            target.push(item);
        }
    }
}
