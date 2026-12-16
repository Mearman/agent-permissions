//! Trilean `when.predicate` validation and synchronous context evaluation.
//!
//! Ensures predicates contain no nodes (`exists`, `some`, `every`, `fold`, etc.) that would treat
//! unreported context fields as absent or empty and thereby allow rules on unknown state.

use std::collections::BTreeSet;
use std::convert::Infallible;

use serde_json::Value;
use trilean_eval::evaluate::{Evaluation, Evaluator, Resolution, SyncResolvers};
use trilean_eval::schemas::read_predicate;
use trilean_eval::{ComputedValue, JsonValue, PredicateNode};
use trilean_json_shape::Value as ShapeValue;

use crate::evaluate::EvaluationContext;
use crate::remote::normalise_remote;

const UNSUPPORTED_KINDS: &[&str] = &[
    "exists",
    "some",
    "every",
    "fold",
    "accumulator",
    "lookup",
    "delegate",
    "treeReference",
    "call",
];

const DATA_FIELDS: &[&str] = &["key", "payload", "table", "collection"];

/// Returns unsupported node kinds found anywhere inside a predicate tree in traversal order.
#[must_use]
pub fn unsupported_predicate_kinds(tree: &Value) -> Vec<String> {
    fn walk(value: &Value, found: &mut Vec<String>) {
        match value {
            Value::Array(items) => {
                for item in items {
                    walk(item, found);
                }
            }
            Value::Object(map) => {
                if let Some(Value::String(kind)) = map.get("kind")
                    && UNSUPPORTED_KINDS.contains(&kind.as_str())
                {
                    found.push(kind.clone());
                }
                for (name, child) in map {
                    if !DATA_FIELDS.contains(&name.as_str()) {
                        walk(child, found);
                    }
                }
            }
            _ => {}
        }
    }

    let mut found = Vec::new();
    walk(tree, &mut found);
    found
}

/// Validates and parses a JSON predicate AST into a `trilean-eval` [`PredicateNode`].
///
/// # Errors
///
/// Returns an error string when unsupported node kinds appear or `PredicateNodeSchema` rejects
/// the tree.
pub fn parse_predicate(value: &Value) -> Result<PredicateNode, String> {
    let unsupported = unsupported_predicate_kinds(value);
    if !unsupported.is_empty() {
        let unique = unique_preserving_order(&unsupported);
        return Err(format!(
            "a when.predicate cannot contain {} nodes",
            unique.join(", ")
        ));
    }

    let text = serde_json::to_string(value)
        .map_err(|err| format!("failed serializing predicate JSON: {err}"))?;
    let shape_val: ShapeValue = serde_json::from_str(&text)
        .map_err(|err| format!("failed decoding predicate shape JSON: {err}"))?;
    read_predicate(&shape_val).map_err(|issues| format!("invalid trilean predicate: {issues:?}"))
}

/// Validates a rule predicate during schema checks (`when.predicate`).
pub(crate) fn validate_rule_predicate(value: &Value) -> Result<(), String> {
    let unsupported = unsupported_predicate_kinds(value);
    if !unsupported.is_empty() {
        let unique = unique_preserving_order(&unsupported);
        return Err(format!(
            "A predicate cannot contain {} nodes: they would read a field the host did not report as absent or empty, and so could grant on unknown.",
            unique.join(", ")
        ));
    }
    let _ = parse_predicate(value)?;
    Ok(())
}

fn unique_preserving_order(items: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in items {
        if seen.insert(item.clone()) {
            out.push(item.clone());
        }
    }
    out
}

struct ContextResolvers;

const NOT_FOUND: Resolution = Resolution::Absent {
    not_yet_known: false,
};

fn text_resolution(value: Option<&str>) -> Resolution {
    match value {
        Some(v) => Resolution::Found(ComputedValue::Text {
            value: v.to_owned(),
        }),
        None => NOT_FOUND,
    }
}

impl SyncResolvers<EvaluationContext> for ContextResolvers {
    type Error = Infallible;

    fn resolve_value(
        &self,
        key: &JsonValue,
        ctx: &EvaluationContext,
    ) -> Result<Resolution, Self::Error> {
        let ShapeValue::String(ref_key) = &key.0 else {
            return Ok(NOT_FOUND);
        };
        match ref_key.as_str() {
            "cwd" => Ok(text_resolution(ctx.cwd.as_deref())),
            "branch" => Ok(text_resolution(ctx.branch.as_deref())),
            "actor" => Ok(text_resolution(ctx.actor.as_deref())),
            "remote" => {
                let norm = ctx
                    .remote
                    .as_deref()
                    .map(normalise_remote)
                    .filter(|s| !s.is_empty());
                Ok(text_resolution(norm.as_deref()))
            }
            other if other.starts_with("env:") => {
                let name = &other[4..];
                let val = ctx
                    .env
                    .as_ref()
                    .and_then(|env| env.get(name))
                    .and_then(|v| v.as_deref());
                Ok(text_resolution(val))
            }
            other if other.starts_with("role:") => {
                let role_name = &other[5..];
                let Some(roles) = &ctx.roles else {
                    return Ok(NOT_FOUND);
                };
                Ok(Resolution::Found(ComputedValue::Boolean {
                    value: roles.iter().any(|r| r == role_name),
                }))
            }
            _ => Ok(NOT_FOUND),
        }
    }

    fn resolve_lookup(
        &self,
        _table: &JsonValue,
        _keys: &[ComputedValue],
        _ctx: &EvaluationContext,
    ) -> Result<Resolution, Self::Error> {
        Ok(NOT_FOUND)
    }

    fn resolve_collection(
        &self,
        _collection: &JsonValue,
        _ctx: &EvaluationContext,
    ) -> Result<Vec<EvaluationContext>, Self::Error> {
        Ok(Vec::new())
    }
}

/// Evaluates a parsed [`PredicateNode`] synchronously against an [`EvaluationContext`].
#[must_use]
pub fn evaluate_predicate_condition(
    predicate: &PredicateNode,
    ctx: &EvaluationContext,
) -> Evaluation<bool> {
    let evaluator = Evaluator::new();
    match evaluator.evaluate_predicate(predicate, ctx, &ContextResolvers) {
        Ok(eval) => eval,
        Err(never) => match never {},
    }
}
