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

#[cfg(test)]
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
/// Validate against a self-contained schema document (Helm
/// `values.schema.json`): `$ref` resolves as a full JSON
/// Pointer into the document (`#/$defs/...`, `#/definitions/...`,
/// `#/properties/...`), and unknown fields are allowed unless
/// `additionalProperties: false` (#150).
pub(crate) fn validate_schema_root(value: &Value, schema: &Value, path: &str) -> Vec<String> {
    let empty = serde_json::Map::new();
    let definitions = schema
        .get("$defs")
        .or_else(|| schema.get("definitions"))
        .and_then(|v| v.as_object())
        .unwrap_or(&empty);
    let mut state = ValidateState {
        budget: 100_000,
        errors: Vec::new(),
        truncated: false,
        strict: false,
        root: Some(schema),
    };
    validate_inner(value, schema, definitions, path, 0, &mut state);
    if state.truncated {
        state.errors.push("... further errors truncated".into());
    }
    state.errors
}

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
struct ValidateState<'a> {
    budget: usize,
    errors: Vec<String>,
    truncated: bool,
    strict: bool,
    /// Root schema document for JSON Pointer `$ref` resolution
    /// (Helm values schemas); `None` for conform definitions.
    root: Option<&'a Value>,
}

impl ValidateState<'_> {
    fn push(&mut self, error: String) {
        if self.errors.len() < 100 {
            self.errors.push(error);
        } else {
            self.truncated = true;
        }
    }
}

pub(crate) fn validate_schema_depth<'a>(
    value: &Value,
    schema: &'a Value,
    definitions: &'a serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    strict: bool,
) -> Vec<String> {
    let mut state = ValidateState {
        budget: 100_000,
        errors: Vec::new(),
        truncated: false,
        strict,
        root: None,
    };
    validate_inner(value, schema, definitions, path, depth, &mut state);
    if state.truncated {
        state.errors.push("... further errors truncated".into());
    }
    state.errors
}

fn validate_inner<'a>(
    value: &Value,
    schema: &'a Value,
    definitions: &'a serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut ValidateState<'a>,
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
    // Boolean schemas (Draft 6+): true accepts, false rejects.
    match schema {
        Value::Bool(true) => return,
        Value::Bool(false) => {
            state.push(format!("{path}: value not allowed"));
            return;
        }
        Value::Object(_) => {}
        _ => {
            state.push(format!("{path}: invalid schema"));
            return;
        }
    }
    if let Some(allowed) = schema.get("enum").and_then(|v| v.as_array())
        && !allowed.iter().any(|a| json_equal(a, value))
    {
        state.push(format!("{path}: value not in enum"));
    }
    if let Some(constant) = schema.get("const")
        && !json_equal(constant, value)
    {
        state.push(format!("{path}: value does not equal const"));
    }
    if let Some(reference) = schema.get("$ref").and_then(|v| v.as_str()) {
        match resolve_ref(reference, definitions, state) {
            Some(def) => validate_inner(value, def, definitions, path, depth + 1, state),
            // Fail closed: an unresolvable local ref used to
            // silently skip validation entirely (#150).
            None => state.push(format!("{path}: unresolved $ref {reference}")),
        }
        // Sibling keywords still apply (Draft 2019-09+); fall
        // through instead of returning.
    }
    // Combinators actually validate (they used to pass anything):
    // allOf = every branch, anyOf = at least one, oneOf = exactly
    // one. Branch errors only surface via the summary line.
    validate_combinators(value, schema, definitions, path, depth, state);
    if let Some(not) = schema.get("not")
        && schema_matches(value, not, definitions, path, depth, state)
    {
        state.push(format!("{path}: value matches `not` schema"));
    }
    if let Some(if_schema) = schema.get("if") {
        let matched = schema_matches(value, if_schema, definitions, path, depth, state);
        if matched {
            if let Some(then) = schema.get("then") {
                validate_inner(value, then, definitions, path, depth + 1, state);
            }
        } else if let Some(otherwise) = schema.get("else") {
            validate_inner(value, otherwise, definitions, path, depth + 1, state);
        }
    }
    if value.is_null() {
        // Null is checked against `type` (and OpenAPI
        // `nullable`) instead of passing everything (#150:
        // [null] against items:{type:string}).
        if schema.get("nullable").and_then(|v| v.as_bool()) != Some(true) {
            validate_type(value, schema, path, state);
        }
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
        validate_numeric(number, schema, path, state);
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
        if schema.get("uniqueItems").and_then(|v| v.as_bool()) == Some(true) {
            let mut seen = std::collections::HashSet::new();
            for item in array {
                if !seen.insert(canonical_json(item)) {
                    state.push(format!("{path}: items are not unique"));
                    break;
                }
            }
        }
        validate_array_items(value, schema, definitions, path, depth, state);
    }
    if let Some(object) = value.as_object() {
        for (key, is_min) in [("minProperties", true), ("maxProperties", false)] {
            if let Some(limit) = schema.get(key).and_then(|v| v.as_u64()) {
                let len = object.len() as u64;
                if (is_min && len < limit) || (!is_min && len > limit) {
                    state.push(format!("{path}: {len} properties violates {key} {limit}"));
                }
            }
        }
        if let Some(required) = schema.get("required").and_then(|v| v.as_array()) {
            for field in required.iter().filter_map(|v| v.as_str()) {
                if !object.contains_key(field) {
                    state.push(format!("{path}/{field}: required field missing"));
                }
            }
        }
        // dependentRequired / dependencies (array form) and
        // dependentSchemas / dependencies (schema form).
        for key in ["dependentRequired", "dependencies"] {
            if let Some(deps) = schema.get(key).and_then(|v| v.as_object()) {
                for (field, dep) in deps {
                    if !object.contains_key(field) {
                        continue;
                    }
                    match dep {
                        Value::Array(required) => {
                            for req in required.iter().filter_map(|v| v.as_str()) {
                                if !object.contains_key(req) {
                                    state.push(format!(
                                        "{path}/{req}: required by dependentRequired {field}"
                                    ));
                                }
                            }
                        }
                        Value::Object(_) | Value::Bool(_) => {
                            validate_inner(value, dep, definitions, path, depth + 1, state);
                        }
                        _ => {}
                    }
                }
            }
        }
        if let Some(deps) = schema.get("dependentSchemas").and_then(|v| v.as_object()) {
            for (field, dep) in deps {
                if object.contains_key(field) {
                    validate_inner(value, dep, definitions, path, depth + 1, state);
                }
            }
        }
        if let Some(names) = schema.get("propertyNames") {
            for field in object.keys() {
                validate_inner(
                    &Value::String(field.clone()),
                    names,
                    definitions,
                    &format!("{path}/{field}"),
                    depth + 1,
                    state,
                );
            }
        }
    }
    validate_object(value, schema, definitions, path, depth, state);
}

/// Numeric bounds incl. exclusive forms (numeric Draft 6+ and
/// boolean-modifier Draft 4) and multipleOf (#150).
fn validate_numeric(number: f64, schema: &Value, path: &str, state: &mut ValidateState) {
    for (key, is_min) in [("minimum", true), ("maximum", false)] {
        if let Some(limit) = schema.get(key).and_then(|v| v.as_f64())
            && ((is_min && number < limit) || (!is_min && number > limit))
        {
            state.push(format!("{path}: value {number} violates {key} {limit}"));
        }
    }
    for (key, is_min, bound_key) in [
        ("exclusiveMinimum", true, "minimum"),
        ("exclusiveMaximum", false, "maximum"),
    ] {
        match schema.get(key) {
            Some(Value::Number(limit)) => {
                if let Some(limit) = limit.as_f64()
                    && ((is_min && number <= limit) || (!is_min && number >= limit))
                {
                    state.push(format!("{path}: value {number} violates {key} {limit}"));
                }
            }
            Some(Value::Bool(true)) => {
                if let Some(limit) = schema.get(bound_key).and_then(|v| v.as_f64())
                    && ((is_min && number <= limit) || (!is_min && number >= limit))
                {
                    state.push(format!("{path}: value {number} violates {key} {limit}"));
                }
            }
            _ => {}
        }
    }
    if let Some(divisor) = schema.get("multipleOf").and_then(|v| v.as_f64())
        && divisor != 0.0
    {
        let quotient = number / divisor;
        if (quotient - quotient.round()).abs() > 1e-9 * quotient.abs().max(1.0) {
            state.push(format!(
                "{path}: value {number} is not a multiple of {divisor}"
            ));
        }
    }
}

/// items (schema or tuple form), prefixItems, contains (#150).
fn validate_array_items<'a>(
    value: &Value,
    schema: &'a Value,
    definitions: &'a serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut ValidateState<'a>,
) {
    let Some(array) = value.as_array() else {
        return;
    };
    let prefix = schema
        .get("prefixItems")
        .and_then(|v| v.as_array())
        .map(|a| a.as_slice())
        .unwrap_or_default();
    for (i, item_schema) in prefix.iter().enumerate() {
        if let Some(item) = array.get(i) {
            validate_inner(
                item,
                item_schema,
                definitions,
                &format!("{path}[{i}]"),
                depth + 1,
                state,
            );
        }
    }
    match schema.get("items") {
        Some(Value::Array(tuple)) => {
            for (i, item_schema) in tuple.iter().enumerate() {
                if let Some(item) = array.get(i) {
                    validate_inner(
                        item,
                        item_schema,
                        definitions,
                        &format!("{path}[{i}]"),
                        depth + 1,
                        state,
                    );
                }
            }
            if let Some(additional) = schema.get("additionalItems") {
                for (i, item) in array.iter().enumerate().skip(tuple.len()) {
                    validate_inner(
                        item,
                        additional,
                        definitions,
                        &format!("{path}[{i}]"),
                        depth + 1,
                        state,
                    );
                }
            }
        }
        Some(items) => {
            // With prefixItems, `items` covers the remainder.
            for (i, item) in array.iter().enumerate().skip(prefix.len()) {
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
        None => {}
    }
    if let Some(contains) = schema.get("contains") {
        let mut count = 0usize;
        for item in array {
            if schema_matches(item, contains, definitions, path, depth, state) {
                count += 1;
            }
        }
        let min = schema
            .get("minContains")
            .and_then(|v| v.as_u64())
            .unwrap_or(1) as usize;
        if count < min {
            state.push(format!("{path}: fewer than {min} items match `contains`"));
        }
        if let Some(max) = schema.get("maxContains").and_then(|v| v.as_u64())
            && count > max as usize
        {
            state.push(format!("{path}: more than {max} items match `contains`"));
        }
    }
}

/// Does `value` validate against `schema` with no errors?
/// Branch errors are discarded; the shared budget still drains.
fn schema_matches<'a>(
    value: &Value,
    schema: &'a Value,
    definitions: &'a serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut ValidateState<'a>,
) -> bool {
    let saved = std::mem::take(&mut state.errors);
    let saved_truncated = state.truncated;
    validate_inner(value, schema, definitions, path, depth + 1, state);
    let branch_errors = std::mem::replace(&mut state.errors, saved);
    state.truncated = saved_truncated;
    branch_errors.is_empty()
}

/// JSON equality with numeric tolerance (1 == 1.0).
fn json_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        (Value::Array(x), Value::Array(y)) => {
            x.len() == y.len() && x.iter().zip(y).all(|(x, y)| json_equal(x, y))
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|other| json_equal(v, other)))
        }
        _ => a == b,
    }
}

fn canonical_json(value: &Value) -> String {
    match value {
        Value::Number(n) => format!("n:{}", n.as_f64().unwrap_or(f64::NAN) + 0.0),
        Value::Array(items) => format!(
            "[{}]",
            items
                .iter()
                .map(canonical_json)
                .collect::<Vec<_>>()
                .join(",")
        ),
        Value::Object(map) => {
            let mut entries: Vec<String> = map
                .iter()
                .map(|(k, v)| format!("{k:?}:{}", canonical_json(v)))
                .collect();
            entries.sort();
            format!("{{{}}}", entries.join(","))
        }
        other => other.to_string(),
    }
}

/// Resolve a local `$ref`: full JSON Pointer into the root
/// document when present (`#/$defs/Foo`, `#/properties/bar`),
/// else `#/definitions/<name>` / `#/$defs/<name>` against the
/// definitions map (#150).
fn resolve_ref<'a>(
    reference: &str,
    definitions: &'a serde_json::Map<String, Value>,
    state: &ValidateState<'a>,
) -> Option<&'a Value> {
    let pointer = reference.strip_prefix('#')?;
    if pointer.is_empty() {
        return state.root;
    }
    let segments: Vec<String> = pointer
        .strip_prefix('/')?
        .split('/')
        .map(|seg| seg.replace("~1", "/").replace("~0", "~"))
        .collect();
    if let Some(root) = state.root {
        let mut cur = root;
        for seg in &segments {
            cur = match cur {
                Value::Object(map) => map.get(seg)?,
                Value::Array(items) => items.get(seg.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
        return Some(cur);
    }
    // Conform mode: definitions map holds the named schemas.
    let (first, rest) = segments.split_first()?;
    let mut cur = if first == "definitions" || first == "$defs" {
        let (name, rest) = rest.split_first()?;
        let mut cur = definitions.get(name)?;
        for seg in rest {
            cur = cur.get(seg)?;
        }
        return Some(cur);
    } else {
        definitions.get(first)?
    };
    for seg in rest {
        cur = cur.get(seg)?;
    }
    Some(cur)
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
            ) || (expected == "integer"
                && (value.is_i64()
                    || value.is_u64()
                    || value.as_f64().is_some_and(|n| n.fract() == 0.0)))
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
            "integer" => {
                value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|n| n.fract() == 0.0)
            }
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            "null" => value.is_null(),
            _ => true,
        };
        if !ok {
            state.push(format!("{shown_path}: expected {expected}"));
            return false;
        }
    }
    true
}

fn validate_combinators<'a>(
    value: &Value,
    schema: &'a Value,
    definitions: &'a serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut ValidateState<'a>,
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

fn validate_object<'a>(
    value: &Value,
    schema: &'a Value,
    definitions: &'a serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
    state: &mut ValidateState<'a>,
) {
    if let Some(object) = value.as_object() {
        let properties = schema.get("properties").and_then(|v| v.as_object());
        let pattern_properties: Vec<(regex::Regex, &Value)> = schema
            .get("patternProperties")
            .and_then(|v| v.as_object())
            .map(|patterns| {
                patterns
                    .iter()
                    .filter_map(|(pattern, sub)| {
                        crate::util::cached_regex(pattern).ok().map(|re| (re, sub))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let additional = schema.get("additionalProperties");
        for (key, child) in object {
            let child_path = format!("{path}/{key}");
            let mut described = false;
            if let Some(child_schema) = properties.and_then(|props| props.get(key)) {
                described = true;
                validate_inner(
                    child,
                    child_schema,
                    definitions,
                    &child_path,
                    depth + 1,
                    state,
                );
            }
            for (re, sub) in &pattern_properties {
                if re.is_match(key) {
                    described = true;
                    validate_inner(child, sub, definitions, &child_path, depth + 1, state);
                }
            }
            if described {
                continue;
            }
            match additional {
                // additionalProperties as a schema validates
                // every extra field against it.
                Some(schema @ (Value::Object(_) | Value::Bool(_))) => {
                    validate_inner(child, schema, definitions, &child_path, depth + 1, state)
                }
                _ if additional == Some(&Value::Bool(false))
                    || (properties.is_some() && state.strict && !path.starts_with("values")) =>
                {
                    state.push(format!("{child_path}: unknown field"));
                }
                _ => {}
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
