// SPDX-License-Identifier: Apache-2.0
//! `conform` manifest validation (offline by default; `--live`
//! checks the cluster OpenAPI schema) and `kubecm merge`.

use super::*;
mod schema_builders;
pub(crate) use schema_builders::*;
mod builtin;
pub(crate) use builtin::*;
mod cmds;
pub(crate) use cmds::*;
#[cfg(test)]
mod tests;

pub(crate) fn validate_schema(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
) -> Vec<String> {
    validate_schema_mode(value, schema, definitions, path, true)
}

/// `strict` rejects unknown fields wherever the schema lists
/// properties (kubeconform -strict); non-strict allows them but
/// still type/required-checks known fields.
pub(crate) fn validate_schema_mode(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
    strict: bool,
) -> Vec<String> {
    validate_schema_depth(value, schema, definitions, path, 0, strict)
}

/// Validation state: a node budget (a self-branching `$ref`/
/// `allOf` schema from a cluster must terminate) and a capped
/// error list (a huge invalid manifest must not produce an
/// unbounded report).
struct ValidateState {
    budget: usize,
    errors: Vec<String>,
    truncated: bool,
    strict: bool,
}

impl ValidateState {
    fn push(&mut self, error: String) {
        if self.errors.len() < 100 {
            self.errors.push(error);
        } else {
            self.truncated = true;
        }
    }
}

pub(crate) fn validate_schema_depth(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    strict: bool,
) -> Vec<String> {
    let mut state = ValidateState {
        budget: 100_000,
        errors: Vec::new(),
        truncated: false,
        strict,
    };
    validate_inner(value, schema, definitions, path, depth, &mut state);
    if state.truncated {
        state.errors.push("... further errors truncated".into());
    }
    state.errors
}

fn validate_inner(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut ValidateState,
) {
    if state.budget == 0 {
        state.push(format!("{path}: validation budget exceeded"));
        return;
    }
    state.budget -= 1;
    if depth > 100 {
        state.push(format!("{path}: schema nesting too deep"));
        return;
    }
    if let Some(allowed) = schema.get("enum").and_then(|v| v.as_array())
        && !allowed.contains(value)
    {
        state.push(format!("{path}: value not in enum"));
    }
    if let Some(reference) = schema.get("$ref").and_then(|v| v.as_str()) {
        let key = reference.trim_start_matches("#/definitions/");
        if let Some(def) = definitions.get(key) {
            validate_inner(value, def, definitions, path, depth + 1, state);
        }
        return;
    }
    // Combinators actually validate (they used to pass anything):
    // allOf = every branch, anyOf = at least one, oneOf = exactly
    // one. Branch errors only surface via the summary line.
    validate_combinators(value, schema, definitions, path, depth, state);
    if value.is_null() {
        return;
    }
    if schema.get("x-kubernetes-int-or-string").is_some()
        || schema.get("format").and_then(|v| v.as_str()) == Some("int-or-string")
    {
        if !(value.is_string() || value.is_i64() || value.is_u64()) {
            let shown = if path.is_empty() { "/" } else { path };
            state.push(format!("{shown}: expected integer or string"));
        }
        return;
    }
    if !validate_type(value, schema, path, state) {
        return;
    }
    // Scalar constraints k8s schemas actually carry.
    if let Some(text) = value.as_str() {
        if let Some(pattern) = schema.get("pattern").and_then(|v| v.as_str())
            && let Ok(re) = crate::util::cached_regex(pattern)
            && !re.is_match(text)
        {
            state.push(format!("{path}: value does not match pattern {pattern}"));
        }
        for (key, is_min) in [("minLength", true), ("maxLength", false)] {
            if let Some(limit) = schema.get(key).and_then(|v| v.as_u64()) {
                let len = text.chars().count() as u64;
                if (is_min && len < limit) || (!is_min && len > limit) {
                    state.push(format!("{path}: length {len} violates {key} {limit}"));
                }
            }
        }
    }
    if let Some(number) = value.as_f64() {
        for (key, is_min) in [("minimum", true), ("maximum", false)] {
            if let Some(limit) = schema.get(key).and_then(|v| v.as_f64())
                && ((is_min && number < limit) || (!is_min && number > limit))
            {
                state.push(format!("{path}: value {number} violates {key} {limit}"));
            }
        }
    }
    if let Some(array) = value.as_array() {
        for (key, is_min) in [("minItems", true), ("maxItems", false)] {
            if let Some(limit) = schema.get(key).and_then(|v| v.as_u64()) {
                let len = array.len() as u64;
                if (is_min && len < limit) || (!is_min && len > limit) {
                    state.push(format!("{path}: {len} items violates {key} {limit}"));
                }
            }
        }
    }
    if let Some(required) = schema.get("required").and_then(|v| v.as_array()) {
        for field in required.iter().filter_map(|v| v.as_str()) {
            if value.get(field).is_none() {
                state.push(format!("{path}/{field}: required field missing"));
            }
        }
    }
    validate_object(value, schema, definitions, path, depth, state);
    if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
        for (i, item) in array.iter().enumerate() {
            validate_inner(
                item,
                items,
                definitions,
                &format!("{path}[{i}]"),
                depth + 1,
                state,
            );
        }
    }
}

fn validate_type(value: &Value, schema: &Value, path: &str, state: &mut ValidateState) -> bool {
    let shown_path = if path.is_empty() { "/" } else { path };
    if let Some(types) = schema.get("type").and_then(|v| v.as_array()) {
        let ok = types.iter().filter_map(|v| v.as_str()).any(|expected| {
            matches!(
                (expected, value),
                ("object", Value::Object(_))
                    | ("array", Value::Array(_))
                    | ("string", Value::String(_))
                    | ("boolean", Value::Bool(_))
                    | ("null", Value::Null)
            ) || (expected == "integer" && (value.is_i64() || value.is_u64()))
                || (expected == "number" && value.is_number())
        });
        if !ok {
            state.push(format!("{shown_path}: expected one of {types:?}"));
            return false;
        }
    }
    if let Some(expected) = schema.get("type").and_then(|v| v.as_str()) {
        let ok = match expected {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            _ => true,
        };
        if !ok {
            state.push(format!("{shown_path}: expected {expected}"));
            return false;
        }
    }
    true
}

fn validate_combinators(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut ValidateState,
) {
    for (key, want) in [("allOf", None), ("anyOf", Some(1usize)), ("oneOf", Some(1))] {
        if let Some(branches) = schema.get(key).and_then(|v| v.as_array()) {
            let mut passed = 0usize;
            for branch in branches {
                let saved = std::mem::take(&mut state.errors);
                let saved_truncated = state.truncated;
                validate_inner(value, branch, definitions, path, depth + 1, state);
                let branch_errors = std::mem::replace(&mut state.errors, saved);
                state.truncated = saved_truncated;
                if branch_errors.is_empty() {
                    passed += 1;
                } else if key == "allOf" {
                    for error in branch_errors {
                        state.push(error);
                    }
                }
            }
            match (key, want) {
                ("anyOf", _) if passed == 0 => {
                    state.push(format!("{path}: value matches no anyOf branch"));
                }
                ("oneOf", _) if passed != 1 => {
                    state.push(format!(
                        "{path}: value matches {passed} oneOf branches, expected 1"
                    ));
                }
                _ => {}
            }
        }
    }
}

fn validate_object(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut ValidateState,
) {
    if let Some(object) = value.as_object() {
        let properties = schema.get("properties").and_then(|v| v.as_object());
        let additional = schema.get("additionalProperties");
        for (key, child) in object {
            let child_path = format!("{path}/{key}");
            match properties.and_then(|props| props.get(key)) {
                Some(child_schema) => validate_inner(
                    child,
                    child_schema,
                    definitions,
                    &child_path,
                    depth + 1,
                    state,
                ),
                None => match additional {
                    // additionalProperties as a schema validates
                    // every extra field against it.
                    Some(schema @ Value::Object(_)) => {
                        validate_inner(child, schema, definitions, &child_path, depth + 1, state)
                    }
                    Some(Value::Bool(true)) => {}
                    _ if properties.is_some()
                        && (additional == Some(&Value::Bool(false))
                            || (state.strict && !path.starts_with("values"))) =>
                    {
                        state.push(format!("{child_path}: unknown field"));
                    }
                    _ => {}
                },
            }
        }
    }
}

// ---- Bundled offline schemas (#26/#41/#51) ----
//
// kubeconform semantics: default mode allows unknown fields but
// type/required violations are invalid; -strict also rejects
// unknown fields at every level the schema describes. Subtrees
// typed `any` (affinity, status, legacy volume sources) are not
// described, so strict cannot see inside them; --live validates
// against the cluster OpenAPI schema instead.
