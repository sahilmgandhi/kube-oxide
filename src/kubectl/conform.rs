// SPDX-License-Identifier: Apache-2.0
//! `conform` manifest validation (offline by default; `--live`
//! checks the cluster OpenAPI schema) and `kubecm merge`.

use super::*;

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
            return;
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
            return;
        }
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

// ---- Bundled offline schemas (#26/#41/#51) ----
//
// kubeconform semantics: default mode allows unknown fields but
// type/required violations are invalid; -strict also rejects
// unknown fields at every level the schema describes. Subtrees
// typed `any` (affinity, status, legacy volume sources) are not
// described, so strict cannot see inside them; --live validates
// against the cluster OpenAPI schema instead.

fn sch_obj(props: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let properties: serde_json::Map<String, Value> =
        props.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    json!({"type": "object", "properties": properties, "required": required})
}
fn sch_s() -> Value {
    json!({"type": "string"})
}
fn sch_i() -> Value {
    json!({"type": "integer"})
}
fn sch_b() -> Value {
    json!({"type": "boolean"})
}
fn sch_any() -> Value {
    json!({})
}
fn sch_arr(items: Value) -> Value {
    json!({"type": "array", "items": items})
}
fn sch_map(values: Value) -> Value {
    json!({"type": "object", "additionalProperties": values})
}
fn sch_int_or_string() -> Value {
    json!({"type": ["integer", "string"]})
}
fn sch_quantity() -> Value {
    json!({"type": ["string", "number"]})
}
fn sch_name_ref() -> Value {
    sch_obj(vec![("name", sch_s())], &[])
}

fn sch_metadata() -> Value {
    sch_obj(
        vec![
            ("name", sch_s()),
            ("generateName", sch_s()),
            ("namespace", sch_s()),
            ("labels", sch_map(sch_s())),
            ("annotations", sch_map(sch_s())),
            ("finalizers", sch_arr(sch_s())),
            (
                "ownerReferences",
                sch_arr(sch_obj(
                    vec![
                        ("apiVersion", sch_s()),
                        ("kind", sch_s()),
                        ("name", sch_s()),
                        ("uid", sch_s()),
                        ("controller", sch_b()),
                        ("blockOwnerDeletion", sch_b()),
                    ],
                    &["apiVersion", "kind", "name", "uid"],
                )),
            ),
            ("managedFields", sch_arr(sch_any())),
            ("creationTimestamp", sch_any()),
            ("deletionTimestamp", sch_any()),
            ("deletionGracePeriodSeconds", sch_i()),
            ("generation", sch_i()),
            ("resourceVersion", sch_s()),
            ("uid", sch_s()),
            ("selfLink", sch_s()),
        ],
        &[],
    )
}

fn sch_selector() -> Value {
    sch_obj(
        vec![
            ("matchLabels", sch_map(sch_s())),
            (
                "matchExpressions",
                sch_arr(sch_obj(
                    vec![
                        ("key", sch_s()),
                        ("operator", sch_s()),
                        ("values", sch_arr(sch_s())),
                    ],
                    &["key", "operator"],
                )),
            ),
        ],
        &[],
    )
}

fn sch_probe() -> Value {
    sch_obj(
        vec![
            ("exec", sch_obj(vec![("command", sch_arr(sch_s()))], &[])),
            (
                "httpGet",
                sch_obj(
                    vec![
                        ("path", sch_s()),
                        ("port", sch_int_or_string()),
                        ("host", sch_s()),
                        ("scheme", sch_s()),
                        (
                            "httpHeaders",
                            sch_arr(sch_obj(
                                vec![("name", sch_s()), ("value", sch_s())],
                                &["name", "value"],
                            )),
                        ),
                    ],
                    &["port"],
                ),
            ),
            (
                "tcpSocket",
                sch_obj(
                    vec![("port", sch_int_or_string()), ("host", sch_s())],
                    &["port"],
                ),
            ),
            (
                "grpc",
                sch_obj(vec![("port", sch_i()), ("service", sch_s())], &["port"]),
            ),
            ("initialDelaySeconds", sch_i()),
            ("periodSeconds", sch_i()),
            ("timeoutSeconds", sch_i()),
            ("successThreshold", sch_i()),
            ("failureThreshold", sch_i()),
            ("terminationGracePeriodSeconds", sch_i()),
        ],
        &[],
    )
}

fn sch_container() -> Value {
    let key_ref = || {
        sch_obj(
            vec![("name", sch_s()), ("key", sch_s()), ("optional", sch_b())],
            &["key"],
        )
    };
    let ref_obj = || sch_obj(vec![("name", sch_s()), ("optional", sch_b())], &[]);
    sch_obj(
        vec![
            ("name", sch_s()),
            ("image", sch_s()),
            ("command", sch_arr(sch_s())),
            ("args", sch_arr(sch_s())),
            ("workingDir", sch_s()),
            (
                "ports",
                sch_arr(sch_obj(
                    vec![
                        ("name", sch_s()),
                        ("hostPort", sch_i()),
                        ("containerPort", sch_i()),
                        ("protocol", sch_s()),
                        ("hostIP", sch_s()),
                    ],
                    &["containerPort"],
                )),
            ),
            (
                "env",
                sch_arr(sch_obj(
                    vec![
                        ("name", sch_s()),
                        ("value", sch_s()),
                        (
                            "valueFrom",
                            sch_obj(
                                vec![
                                    (
                                        "fieldRef",
                                        sch_obj(
                                            vec![("apiVersion", sch_s()), ("fieldPath", sch_s())],
                                            &["fieldPath"],
                                        ),
                                    ),
                                    (
                                        "resourceFieldRef",
                                        sch_obj(
                                            vec![
                                                ("containerName", sch_s()),
                                                ("resource", sch_s()),
                                                ("divisor", sch_quantity()),
                                            ],
                                            &["resource"],
                                        ),
                                    ),
                                    ("configMapKeyRef", key_ref()),
                                    ("secretKeyRef", key_ref()),
                                ],
                                &[],
                            ),
                        ),
                    ],
                    &["name"],
                )),
            ),
            (
                "envFrom",
                sch_arr(sch_obj(
                    vec![
                        ("prefix", sch_s()),
                        ("configMapRef", ref_obj()),
                        ("secretRef", ref_obj()),
                    ],
                    &[],
                )),
            ),
            (
                "resources",
                sch_obj(
                    vec![
                        ("limits", sch_map(sch_quantity())),
                        ("requests", sch_map(sch_quantity())),
                        (
                            "claims",
                            sch_arr(sch_obj(
                                vec![("name", sch_s()), ("request", sch_s())],
                                &["name"],
                            )),
                        ),
                    ],
                    &[],
                ),
            ),
            (
                "volumeMounts",
                sch_arr(sch_obj(
                    vec![
                        ("name", sch_s()),
                        ("mountPath", sch_s()),
                        ("subPath", sch_s()),
                        ("subPathExpr", sch_s()),
                        ("readOnly", sch_b()),
                        ("mountPropagation", sch_s()),
                        ("recursiveReadOnly", sch_s()),
                    ],
                    &["name", "mountPath"],
                )),
            ),
            (
                "volumeDevices",
                sch_arr(sch_obj(
                    vec![("name", sch_s()), ("devicePath", sch_s())],
                    &["name", "devicePath"],
                )),
            ),
            ("livenessProbe", sch_probe()),
            ("readinessProbe", sch_probe()),
            ("startupProbe", sch_probe()),
            (
                "lifecycle",
                sch_obj(
                    vec![("postStart", sch_probe()), ("preStop", sch_probe())],
                    &[],
                ),
            ),
            ("terminationMessagePath", sch_s()),
            ("terminationMessagePolicy", sch_s()),
            ("imagePullPolicy", sch_s()),
            (
                "securityContext",
                sch_obj(
                    vec![
                        (
                            "capabilities",
                            sch_obj(
                                vec![("add", sch_arr(sch_s())), ("drop", sch_arr(sch_s()))],
                                &[],
                            ),
                        ),
                        ("privileged", sch_b()),
                        ("runAsUser", sch_i()),
                        ("runAsGroup", sch_i()),
                        ("runAsNonRoot", sch_b()),
                        ("readOnlyRootFilesystem", sch_b()),
                        ("allowPrivilegeEscalation", sch_b()),
                        ("procMount", sch_s()),
                        ("seLinuxOptions", sch_any()),
                        ("windowsOptions", sch_any()),
                        (
                            "seccompProfile",
                            sch_obj(
                                vec![("type", sch_s()), ("localhostProfile", sch_s())],
                                &["type"],
                            ),
                        ),
                        (
                            "appArmorProfile",
                            sch_obj(
                                vec![("type", sch_s()), ("localhostRef", sch_s())],
                                &["type"],
                            ),
                        ),
                    ],
                    &[],
                ),
            ),
            ("stdin", sch_b()),
            ("stdinOnce", sch_b()),
            ("tty", sch_b()),
            ("restartPolicy", sch_s()),
            ("targetContainerName", sch_s()),
            ("resizePolicy", sch_arr(sch_any())),
            ("restartPolicyRules", sch_arr(sch_any())),
        ],
        &["name"],
    )
}

fn sch_volume() -> Value {
    let mut props: Vec<(&str, Value)> = vec![
        ("name", sch_s()),
        (
            "emptyDir",
            sch_obj(
                vec![("medium", sch_s()), ("sizeLimit", sch_quantity())],
                &[],
            ),
        ),
        (
            "hostPath",
            sch_obj(vec![("path", sch_s()), ("type", sch_s())], &["path"]),
        ),
        (
            "configMap",
            sch_obj(
                vec![
                    ("name", sch_s()),
                    ("items", sch_arr(sch_any())),
                    ("defaultMode", sch_i()),
                    ("optional", sch_b()),
                ],
                &[],
            ),
        ),
        (
            "secret",
            sch_obj(
                vec![
                    ("secretName", sch_s()),
                    ("items", sch_arr(sch_any())),
                    ("defaultMode", sch_i()),
                    ("optional", sch_b()),
                ],
                &[],
            ),
        ),
        (
            "persistentVolumeClaim",
            sch_obj(
                vec![("claimName", sch_s()), ("readOnly", sch_b())],
                &["claimName"],
            ),
        ),
        (
            "projected",
            sch_obj(
                vec![("sources", sch_arr(sch_any())), ("defaultMode", sch_i())],
                &["sources"],
            ),
        ),
        (
            "downwardAPI",
            sch_obj(
                vec![("items", sch_arr(sch_any())), ("defaultMode", sch_i())],
                &[],
            ),
        ),
        (
            "csi",
            sch_obj(
                vec![
                    ("driver", sch_s()),
                    ("readOnly", sch_b()),
                    ("fsType", sch_s()),
                    ("volumeAttributes", sch_map(sch_s())),
                    ("nodePublishSecretRef", sch_name_ref()),
                ],
                &["driver"],
            ),
        ),
        (
            "nfs",
            sch_obj(
                vec![
                    ("server", sch_s()),
                    ("path", sch_s()),
                    ("readOnly", sch_b()),
                ],
                &["server", "path"],
            ),
        ),
        (
            "ephemeral",
            sch_obj(
                vec![(
                    "volumeClaimTemplate",
                    sch_obj(
                        vec![("metadata", sch_metadata()), ("spec", sch_pvc_spec())],
                        &["spec"],
                    ),
                )],
                &[],
            ),
        ),
        (
            "image",
            sch_obj(vec![("reference", sch_s()), ("pullPolicy", sch_s())], &[]),
        ),
    ];
    // Legacy/cloud volume sources: known keys, undescribed bodies.
    for key in [
        "awsElasticBlockStore",
        "gcePersistentDisk",
        "azureDisk",
        "azureFile",
        "cephfs",
        "rbd",
        "fc",
        "iscsi",
        "glusterfs",
        "flexVolume",
        "flocker",
        "gitRepo",
        "portworxVolume",
        "quobyte",
        "scaleIO",
        "storageos",
        "vsphereVolume",
        "cinder",
        "photonPersistentDisk",
    ] {
        props.push((key, sch_any()));
    }
    sch_obj(props, &["name"])
}

fn sch_pod_spec() -> Value {
    sch_obj(
        vec![
            ("containers", sch_arr(sch_container())),
            ("initContainers", sch_arr(sch_container())),
            ("ephemeralContainers", sch_arr(sch_container())),
            ("restartPolicy", sch_s()),
            ("terminationGracePeriodSeconds", sch_i()),
            ("activeDeadlineSeconds", sch_i()),
            ("dnsPolicy", sch_s()),
            ("nodeSelector", sch_map(sch_s())),
            ("serviceAccountName", sch_s()),
            ("serviceAccount", sch_s()),
            ("automountServiceAccountToken", sch_b()),
            ("nodeName", sch_s()),
            ("hostNetwork", sch_b()),
            ("hostPID", sch_b()),
            ("hostIPC", sch_b()),
            ("shareProcessNamespace", sch_b()),
            (
                "securityContext",
                sch_obj(
                    vec![
                        ("runAsUser", sch_i()),
                        ("runAsGroup", sch_i()),
                        ("runAsNonRoot", sch_b()),
                        ("fsGroup", sch_i()),
                        ("supplementalGroups", sch_arr(sch_i())),
                        ("fsGroupChangePolicy", sch_s()),
                        ("supplementalGroupsPolicy", sch_s()),
                        (
                            "sysctls",
                            sch_arr(sch_obj(
                                vec![("name", sch_s()), ("value", sch_s())],
                                &["name", "value"],
                            )),
                        ),
                        ("seLinuxOptions", sch_any()),
                        ("windowsOptions", sch_any()),
                        (
                            "seccompProfile",
                            sch_obj(
                                vec![("type", sch_s()), ("localhostProfile", sch_s())],
                                &["type"],
                            ),
                        ),
                        (
                            "appArmorProfile",
                            sch_obj(
                                vec![("type", sch_s()), ("localhostRef", sch_s())],
                                &["type"],
                            ),
                        ),
                    ],
                    &[],
                ),
            ),
            ("imagePullSecrets", sch_arr(sch_name_ref())),
            ("hostname", sch_s()),
            ("subdomain", sch_s()),
            ("affinity", sch_any()),
            (
                "tolerations",
                sch_arr(sch_obj(
                    vec![
                        ("key", sch_s()),
                        ("operator", sch_s()),
                        ("value", sch_s()),
                        ("effect", sch_s()),
                        ("tolerationSeconds", sch_i()),
                    ],
                    &[],
                )),
            ),
            (
                "hostAliases",
                sch_arr(sch_obj(
                    vec![("ip", sch_s()), ("hostnames", sch_arr(sch_s()))],
                    &[],
                )),
            ),
            (
                "dnsConfig",
                sch_obj(
                    vec![
                        ("nameservers", sch_arr(sch_s())),
                        ("searches", sch_arr(sch_s())),
                        (
                            "options",
                            sch_arr(sch_obj(vec![("name", sch_s()), ("value", sch_s())], &[])),
                        ),
                    ],
                    &[],
                ),
            ),
            (
                "readinessGates",
                sch_arr(sch_obj(
                    vec![("conditionType", sch_s())],
                    &["conditionType"],
                )),
            ),
            ("runtimeClassName", sch_s()),
            ("priorityClassName", sch_s()),
            ("priority", sch_i()),
            ("enableServiceLinks", sch_b()),
            ("preemptionPolicy", sch_s()),
            ("overhead", sch_map(sch_quantity())),
            (
                "topologySpreadConstraints",
                sch_arr(sch_obj(
                    vec![
                        ("maxSkew", sch_i()),
                        ("topologyKey", sch_s()),
                        ("minDomains", sch_i()),
                        ("whenUnsatisfiable", sch_s()),
                        ("labelSelector", sch_selector()),
                        ("matchLabelKeys", sch_arr(sch_s())),
                        ("nodeAffinityPolicy", sch_s()),
                        ("nodeTaintsPolicy", sch_s()),
                    ],
                    &["maxSkew", "topologyKey", "whenUnsatisfiable"],
                )),
            ),
            ("setHostnameAsFQDN", sch_b()),
            ("os", sch_obj(vec![("name", sch_s())], &["name"])),
            (
                "schedulingGates",
                sch_arr(sch_obj(vec![("name", sch_s())], &["name"])),
            ),
            (
                "resourceClaims",
                sch_arr(sch_obj(
                    vec![
                        ("name", sch_s()),
                        (
                            "source",
                            sch_obj(
                                vec![
                                    ("resourceClaimName", sch_s()),
                                    ("resourceClaimTemplateName", sch_s()),
                                ],
                                &[],
                            ),
                        ),
                    ],
                    &["name"],
                )),
            ),
            ("volumes", sch_arr(sch_volume())),
        ],
        &["containers"],
    )
}

fn sch_pod_template() -> Value {
    sch_obj(
        vec![("metadata", sch_metadata()), ("spec", sch_pod_spec())],
        &["spec"],
    )
}

fn sch_pvc_spec() -> Value {
    sch_obj(
        vec![
            ("accessModes", sch_arr(sch_s())),
            ("selector", sch_selector()),
            (
                "resources",
                sch_obj(
                    vec![
                        ("limits", sch_map(sch_quantity())),
                        ("requests", sch_map(sch_quantity())),
                    ],
                    &[],
                ),
            ),
            ("volumeName", sch_s()),
            ("storageClassName", sch_s()),
            ("volumeMode", sch_s()),
            (
                "dataSource",
                sch_obj(
                    vec![("apiGroup", sch_s()), ("kind", sch_s()), ("name", sch_s())],
                    &["kind", "name"],
                ),
            ),
            (
                "dataSourceRef",
                sch_obj(
                    vec![
                        ("apiGroup", sch_s()),
                        ("kind", sch_s()),
                        ("name", sch_s()),
                        ("namespace", sch_s()),
                    ],
                    &["kind", "name"],
                ),
            ),
            ("volumeAttributesClassName", sch_s()),
        ],
        &[],
    )
}

fn sch_job_spec() -> Value {
    sch_obj(
        vec![
            ("parallelism", sch_i()),
            ("completions", sch_i()),
            ("activeDeadlineSeconds", sch_i()),
            ("podFailurePolicy", sch_any()),
            ("successPolicy", sch_any()),
            ("backoffLimit", sch_i()),
            ("backoffLimitPerIndex", sch_i()),
            ("maxFailedIndexes", sch_i()),
            ("selector", sch_selector()),
            ("manualSelector", sch_b()),
            ("template", sch_pod_template()),
            ("ttlSecondsAfterFinished", sch_i()),
            ("completionMode", sch_s()),
            ("suspend", sch_b()),
            ("managedBy", sch_s()),
        ],
        &["template"],
    )
}

fn sch_workload_spec(kind: &str) -> Value {
    let rolling = sch_obj(
        vec![
            ("maxUnavailable", sch_int_or_string()),
            ("maxSurge", sch_int_or_string()),
            ("partition", sch_i()),
        ],
        &[],
    );
    let mut props: Vec<(&str, Value)> = vec![
        ("selector", sch_selector()),
        ("template", sch_pod_template()),
        ("minReadySeconds", sch_i()),
        ("revisionHistoryLimit", sch_i()),
    ];
    match kind {
        "Deployment" => {
            props.extend([
                ("replicas", sch_i()),
                ("progressDeadlineSeconds", sch_i()),
                ("paused", sch_b()),
                (
                    "strategy",
                    sch_obj(vec![("type", sch_s()), ("rollingUpdate", rolling)], &[]),
                ),
            ]);
        }
        "ReplicaSet" => props.push(("replicas", sch_i())),
        "DaemonSet" => props.push((
            "updateStrategy",
            sch_obj(vec![("type", sch_s()), ("rollingUpdate", rolling)], &[]),
        )),
        "StatefulSet" => {
            props.extend([
                ("replicas", sch_i()),
                ("serviceName", sch_s()),
                ("podManagementPolicy", sch_s()),
                (
                    "updateStrategy",
                    sch_obj(vec![("type", sch_s()), ("rollingUpdate", rolling)], &[]),
                ),
                (
                    "volumeClaimTemplates",
                    sch_arr(sch_obj(
                        vec![
                            ("metadata", sch_metadata()),
                            ("spec", sch_pvc_spec()),
                            ("status", sch_any()),
                            ("apiVersion", sch_s()),
                            ("kind", sch_s()),
                        ],
                        &["spec"],
                    )),
                ),
                (
                    "persistentVolumeClaimRetentionPolicy",
                    sch_obj(vec![("whenDeleted", sch_s()), ("whenScaled", sch_s())], &[]),
                ),
                ("ordinals", sch_obj(vec![("start", sch_i())], &[])),
            ]);
        }
        _ => {}
    }
    sch_obj(props, &["selector", "template"])
}

/// Bundled schema for a core kind, or `None` for kinds offline
/// conform does not describe (handled by the caller: skipped with
/// -ignore-missing-schemas, invalid otherwise, as before).
pub(crate) fn builtin_schema(kind: &str) -> Option<Value> {
    let root = |extra: Vec<(&str, Value)>, required: &[&str]| {
        let mut props = vec![
            ("apiVersion", sch_s()),
            ("kind", sch_s()),
            ("metadata", sch_metadata()),
            ("status", sch_any()),
        ];
        props.extend(extra);
        sch_obj(props, required)
    };
    let schema = match kind {
        "Pod" => root(vec![("spec", sch_pod_spec())], &["spec"]),
        "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet" => {
            root(vec![("spec", sch_workload_spec(kind))], &["spec"])
        }
        "Job" => root(vec![("spec", sch_job_spec())], &["spec"]),
        "CronJob" => root(
            vec![(
                "spec",
                sch_obj(
                    vec![
                        ("schedule", sch_s()),
                        ("timeZone", sch_s()),
                        ("startingDeadlineSeconds", sch_i()),
                        ("concurrencyPolicy", sch_s()),
                        ("suspend", sch_b()),
                        (
                            "jobTemplate",
                            sch_obj(
                                vec![("metadata", sch_metadata()), ("spec", sch_job_spec())],
                                &["spec"],
                            ),
                        ),
                        ("successfulJobsHistoryLimit", sch_i()),
                        ("failedJobsHistoryLimit", sch_i()),
                    ],
                    &["schedule", "jobTemplate"],
                ),
            )],
            &["spec"],
        ),
        "Service" => root(
            vec![(
                "spec",
                sch_obj(
                    vec![
                        (
                            "ports",
                            sch_arr(sch_obj(
                                vec![
                                    ("name", sch_s()),
                                    ("protocol", sch_s()),
                                    ("port", sch_i()),
                                    ("targetPort", sch_int_or_string()),
                                    ("nodePort", sch_i()),
                                    ("appProtocol", sch_s()),
                                ],
                                &["port"],
                            )),
                        ),
                        ("selector", sch_map(sch_s())),
                        ("clusterIP", sch_s()),
                        ("clusterIPs", sch_arr(sch_s())),
                        ("type", sch_s()),
                        ("externalIPs", sch_arr(sch_s())),
                        ("sessionAffinity", sch_s()),
                        ("loadBalancerIP", sch_s()),
                        ("loadBalancerSourceRanges", sch_arr(sch_s())),
                        ("externalName", sch_s()),
                        ("externalTrafficPolicy", sch_s()),
                        ("internalTrafficPolicy", sch_s()),
                        ("healthCheckNodePort", sch_i()),
                        ("publishNotReadyAddresses", sch_b()),
                        (
                            "sessionAffinityConfig",
                            sch_obj(
                                vec![("clientIP", sch_obj(vec![("timeoutSeconds", sch_i())], &[]))],
                                &[],
                            ),
                        ),
                        ("ipFamilies", sch_arr(sch_s())),
                        ("ipFamilyPolicy", sch_s()),
                        ("allocateLoadBalancerNodePorts", sch_b()),
                        ("loadBalancerClass", sch_s()),
                        ("trafficDistribution", sch_s()),
                    ],
                    &[],
                ),
            )],
            &[],
        ),
        "ConfigMap" => root(
            vec![
                ("data", sch_map(sch_s())),
                ("binaryData", sch_map(sch_s())),
                ("immutable", sch_b()),
            ],
            &[],
        ),
        "Secret" => root(
            vec![
                ("data", sch_map(sch_s())),
                ("stringData", sch_map(sch_s())),
                ("type", sch_s()),
                ("immutable", sch_b()),
            ],
            &[],
        ),
        "Namespace" => root(
            vec![("spec", sch_obj(vec![("finalizers", sch_arr(sch_s()))], &[]))],
            &[],
        ),
        "ServiceAccount" => root(
            vec![
                ("secrets", sch_arr(sch_name_ref())),
                ("imagePullSecrets", sch_arr(sch_name_ref())),
                ("automountServiceAccountToken", sch_b()),
            ],
            &[],
        ),
        "Ingress" => {
            let backend = || {
                sch_obj(
                    vec![
                        (
                            "service",
                            sch_obj(
                                vec![
                                    ("name", sch_s()),
                                    (
                                        "port",
                                        sch_obj(vec![("name", sch_s()), ("number", sch_i())], &[]),
                                    ),
                                ],
                                &["name"],
                            ),
                        ),
                        (
                            "resource",
                            sch_obj(
                                vec![("apiGroup", sch_s()), ("kind", sch_s()), ("name", sch_s())],
                                &["kind", "name"],
                            ),
                        ),
                    ],
                    &[],
                )
            };
            root(
                vec![(
                    "spec",
                    sch_obj(
                        vec![
                            ("ingressClassName", sch_s()),
                            ("defaultBackend", backend()),
                            (
                                "tls",
                                sch_arr(sch_obj(
                                    vec![("hosts", sch_arr(sch_s())), ("secretName", sch_s())],
                                    &[],
                                )),
                            ),
                            (
                                "rules",
                                sch_arr(sch_obj(
                                    vec![
                                        ("host", sch_s()),
                                        (
                                            "http",
                                            sch_obj(
                                                vec![(
                                                    "paths",
                                                    sch_arr(sch_obj(
                                                        vec![
                                                            ("path", sch_s()),
                                                            ("pathType", sch_s()),
                                                            ("backend", backend()),
                                                        ],
                                                        &["pathType", "backend"],
                                                    )),
                                                )],
                                                &["paths"],
                                            ),
                                        ),
                                    ],
                                    &[],
                                )),
                            ),
                        ],
                        &[],
                    ),
                )],
                &[],
            )
        }
        "Role" | "ClusterRole" => root(
            vec![
                (
                    "rules",
                    sch_arr(sch_obj(
                        vec![
                            ("apiGroups", sch_arr(sch_s())),
                            ("resources", sch_arr(sch_s())),
                            ("verbs", sch_arr(sch_s())),
                            ("resourceNames", sch_arr(sch_s())),
                            ("nonResourceURLs", sch_arr(sch_s())),
                        ],
                        &["verbs"],
                    )),
                ),
                (
                    "aggregationRule",
                    sch_obj(vec![("clusterRoleSelectors", sch_arr(sch_selector()))], &[]),
                ),
            ],
            &[],
        ),
        "RoleBinding" | "ClusterRoleBinding" => root(
            vec![
                (
                    "subjects",
                    sch_arr(sch_obj(
                        vec![
                            ("kind", sch_s()),
                            ("name", sch_s()),
                            ("apiGroup", sch_s()),
                            ("namespace", sch_s()),
                        ],
                        &["kind", "name"],
                    )),
                ),
                (
                    "roleRef",
                    sch_obj(
                        vec![("apiGroup", sch_s()), ("kind", sch_s()), ("name", sch_s())],
                        &["apiGroup", "kind", "name"],
                    ),
                ),
            ],
            &["roleRef"],
        ),
        "PersistentVolumeClaim" => root(vec![("spec", sch_pvc_spec())], &["spec"]),
        "PersistentVolume" => {
            let mut props: Vec<(&str, Value)> = vec![
                ("capacity", sch_map(sch_quantity())),
                ("persistentVolumeReclaimPolicy", sch_s()),
                ("accessModes", sch_arr(sch_s())),
                (
                    "claimRef",
                    sch_obj(
                        vec![
                            ("namespace", sch_s()),
                            ("name", sch_s()),
                            ("apiVersion", sch_s()),
                            ("kind", sch_s()),
                            ("uid", sch_s()),
                            ("resourceVersion", sch_s()),
                        ],
                        &[],
                    ),
                ),
                ("storageClassName", sch_s()),
                ("volumeMode", sch_s()),
                ("nodeAffinity", sch_any()),
                ("mountOptions", sch_arr(sch_s())),
                ("volumeAttributesClassName", sch_s()),
                (
                    "csi",
                    sch_obj(
                        vec![
                            ("driver", sch_s()),
                            ("volumeHandle", sch_s()),
                            ("readOnly", sch_b()),
                            ("fsType", sch_s()),
                            ("volumeAttributes", sch_map(sch_s())),
                            ("nodePublishSecretRef", sch_name_ref()),
                            ("controllerPublishSecretRef", sch_name_ref()),
                            ("nodeStageSecretRef", sch_name_ref()),
                            ("controllerExpandSecretRef", sch_name_ref()),
                        ],
                        &["driver", "volumeHandle"],
                    ),
                ),
                (
                    "hostPath",
                    sch_obj(vec![("path", sch_s()), ("type", sch_s())], &["path"]),
                ),
                (
                    "nfs",
                    sch_obj(
                        vec![
                            ("server", sch_s()),
                            ("path", sch_s()),
                            ("readOnly", sch_b()),
                        ],
                        &["server", "path"],
                    ),
                ),
                (
                    "local",
                    sch_obj(vec![("path", sch_s()), ("fsType", sch_s())], &["path"]),
                ),
            ];
            for key in [
                "awsElasticBlockStore",
                "gcePersistentDisk",
                "azureDisk",
                "azureFile",
                "cephfs",
                "rbd",
                "fc",
                "iscsi",
                "glusterfs",
                "flexVolume",
                "flocker",
                "portworxVolume",
                "quobyte",
                "scaleIO",
                "storageos",
                "vsphereVolume",
                "cinder",
                "photonPersistentDisk",
            ] {
                props.push((key, sch_any()));
            }
            root(vec![("spec", sch_obj(props, &[]))], &["spec"])
        }
        "StorageClass" => root(
            vec![
                ("provisioner", sch_s()),
                ("parameters", sch_map(sch_s())),
                ("reclaimPolicy", sch_s()),
                ("mountOptions", sch_arr(sch_s())),
                ("allowVolumeExpansion", sch_b()),
                ("volumeBindingMode", sch_s()),
                (
                    "allowedTopologies",
                    sch_arr(sch_obj(
                        vec![(
                            "matchLabelExpressions",
                            sch_arr(sch_obj(
                                vec![("key", sch_s()), ("values", sch_arr(sch_s()))],
                                &["key"],
                            )),
                        )],
                        &[],
                    )),
                ),
            ],
            &["provisioner"],
        ),
        "HorizontalPodAutoscaler" => root(
            vec![(
                "spec",
                sch_obj(
                    vec![
                        (
                            "scaleTargetRef",
                            sch_obj(
                                vec![
                                    ("apiVersion", sch_s()),
                                    ("kind", sch_s()),
                                    ("name", sch_s()),
                                ],
                                &["kind", "name"],
                            ),
                        ),
                        ("minReplicas", sch_i()),
                        ("maxReplicas", sch_i()),
                        (
                            "metrics",
                            sch_arr(sch_obj(
                                vec![
                                    ("type", sch_s()),
                                    (
                                        "resource",
                                        sch_obj(
                                            vec![
                                                ("name", sch_s()),
                                                (
                                                    "target",
                                                    sch_obj(
                                                        vec![
                                                            ("type", sch_s()),
                                                            ("averageUtilization", sch_i()),
                                                            ("averageValue", sch_quantity()),
                                                            ("value", sch_quantity()),
                                                        ],
                                                        &["type"],
                                                    ),
                                                ),
                                            ],
                                            &["name", "target"],
                                        ),
                                    ),
                                    ("pods", sch_any()),
                                    ("object", sch_any()),
                                    ("external", sch_any()),
                                    ("containerResource", sch_any()),
                                ],
                                &["type"],
                            )),
                        ),
                        (
                            "behavior",
                            sch_obj(vec![("scaleUp", sch_any()), ("scaleDown", sch_any())], &[]),
                        ),
                    ],
                    &["scaleTargetRef", "maxReplicas"],
                ),
            )],
            &["spec"],
        ),
        "NetworkPolicy" => {
            let peer = || {
                sch_obj(
                    vec![
                        ("podSelector", sch_selector()),
                        ("namespaceSelector", sch_selector()),
                        (
                            "ipBlock",
                            sch_obj(
                                vec![("cidr", sch_s()), ("except", sch_arr(sch_s()))],
                                &["cidr"],
                            ),
                        ),
                    ],
                    &[],
                )
            };
            let rule = |key: &'static str| {
                sch_obj(
                    vec![
                        (key, sch_arr(peer())),
                        (
                            "ports",
                            sch_arr(sch_obj(
                                vec![
                                    ("protocol", sch_s()),
                                    ("port", sch_int_or_string()),
                                    ("endPort", sch_i()),
                                ],
                                &[],
                            )),
                        ),
                    ],
                    &[],
                )
            };
            root(
                vec![(
                    "spec",
                    sch_obj(
                        vec![
                            ("podSelector", sch_selector()),
                            ("policyTypes", sch_arr(sch_s())),
                            ("ingress", sch_arr(rule("from"))),
                            ("egress", sch_arr(rule("to"))),
                        ],
                        &["podSelector"],
                    ),
                )],
                &["spec"],
            )
        }
        "PodDisruptionBudget" => root(
            vec![(
                "spec",
                sch_obj(
                    vec![
                        ("minAvailable", sch_int_or_string()),
                        ("maxUnavailable", sch_int_or_string()),
                        ("selector", sch_selector()),
                        ("unhealthyPodEvictionPolicy", sch_s()),
                    ],
                    &[],
                ),
            )],
            &[],
        ),
        _ => return None,
    };
    Some(schema)
}

/// Offline validation of one manifest against the bundled schema.
/// `None` = kind not described offline.
pub(crate) fn validate_builtin(manifest: &Value, kind: &str, strict: bool) -> Option<Vec<String>> {
    let schema = builtin_schema(kind)?;
    let definitions = serde_json::Map::new();
    let mut errors = validate_schema_mode(manifest, &schema, &definitions, "", strict);
    // The schema is keyed by kind; pin the apiVersion too so a
    // Pod in apps/v1 does not pass as a core Pod.
    let allowed: &[&str] = match kind {
        "Pod"
        | "Service"
        | "ConfigMap"
        | "Secret"
        | "Namespace"
        | "ServiceAccount"
        | "PersistentVolumeClaim"
        | "PersistentVolume" => &["v1"],
        "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet" => &["apps/v1"],
        "Job" => &["batch/v1"],
        "CronJob" => &["batch/v1", "batch/v1beta1"],
        "Ingress" | "NetworkPolicy" => &["networking.k8s.io/v1", "networking.k8s.io/v1beta1"],
        "Role" | "ClusterRole" | "RoleBinding" | "ClusterRoleBinding" => {
            &["rbac.authorization.k8s.io/v1"]
        }
        "StorageClass" => &["storage.k8s.io/v1"],
        "HorizontalPodAutoscaler" => &["autoscaling/v1", "autoscaling/v2"],
        "PodDisruptionBudget" => &["policy/v1", "policy/v1beta1"],
        _ => &[],
    };
    let api = manifest
        .get("apiVersion")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if !allowed.is_empty() && !allowed.contains(&api) {
        errors.push(format!("apiVersion {api} is not valid for kind {kind}"));
    }
    Some(errors)
}

pub(crate) async fn cmd_conform(opts: &GlobalOpts) -> Result<()> {
    // Offline by default (#41): built-in kinds validated against the
    // compiled registry + basic field checks, no kubeconfig/cluster.
    // --live (or -live) fetches cluster OpenAPI for full schema/CRDs.
    let super::typed::TypedCommand::Conform(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let mut conform_opts = opts.clone();
    for positional in &args.args {
        conform_opts.filename.push(positional.clone());
    }
    let manifests = load_manifests(&conform_opts)?;
    if manifests.is_empty() {
        bail!("error: no manifests to validate (use -f or pass files)");
    }
    let live = args.live;
    let definitions = if live {
        let client = connect(opts).await?;
        let openapi = client
            .raw_request("GET", "/openapi/v2", None)
            .await
            .map_err(|e| anyhow::anyhow!("error: fetching cluster OpenAPI for validation: {e}"))?;
        openapi
            .get("definitions")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default()
    } else {
        Default::default()
    };
    let builtin = registry();
    let ignore_missing = args.ignore_missing_schemas;
    let summary = args.summary;
    let json_out = opts.output.as_deref() == Some("json");
    let mut results: Vec<Value> = Vec::new();
    let mut invalid = 0;
    let mut valid = 0;
    let mut skipped = 0;
    for manifest in &manifests {
        let kind = manifest.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let api = manifest
            .get("apiVersion")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let name = obj_name(manifest);
        // apiVersion is "v1" (core) or "group/version"; match all three.
        let (group, version) = match api.rsplit_once('/') {
            Some((g, v)) => (g, v),
            None => ("", api),
        };
        let definition = definitions.values().find(|def| {
            def.get("x-kubernetes-group-version-kind")
                .and_then(|v| v.as_array())
                .map(|gvks| {
                    gvks.iter().any(|gvk| {
                        gvk.get("kind").and_then(|v| v.as_str()) == Some(kind)
                            && gvk.get("group").and_then(|v| v.as_str()).unwrap_or("") == group
                            && gvk.get("version").and_then(|v| v.as_str()) == Some(version)
                    })
                })
                .unwrap_or(false)
        });
        let is_builtin = builtin
            .iter()
            .any(|d| d.kind == kind && d.gvr.group == group && d.gvr.version == version);
        let found =
            definition.is_some() || (!live && (is_builtin || builtin_schema(kind).is_some()));
        let mut schema_errors = definition
            .map(|def| validate_schema_mode(manifest, def, &definitions, "", args.strict))
            .unwrap_or_default();
        if !live && (is_builtin || builtin_schema(kind).is_some()) {
            // Bundled schema (#26/#51): type/required checks in
            // default mode, plus unknown-field rejection at any
            // described level under -strict. Kinds without a
            // bundled schema keep only the metadata shape check.
            match validate_builtin(manifest, kind, args.strict) {
                Some(errors) => schema_errors.extend(errors),
                None => {
                    if let Some(meta) = manifest.get("metadata")
                        && !meta.is_object()
                    {
                        schema_errors.push("metadata must be object".into());
                    }
                }
            }
        }
        let (status, detail) = if kind.is_empty() || api.is_empty() {
            invalid += 1;
            ("INVALID", "missing apiVersion/kind".to_string())
        } else if !schema_errors.is_empty() {
            invalid += 1;
            ("INVALID", schema_errors.join("; "))
        } else if !found && ignore_missing {
            skipped += 1;
            ("skipped", format!("unknown kind {api} {kind}"))
        } else if !found {
            invalid += 1;
            ("INVALID", format!("unknown kind {api} {kind}"))
        } else if manifest.pointer("/metadata/name").is_none()
            && manifest.pointer("/metadata/generateName").is_none()
        {
            invalid += 1;
            ("INVALID", "metadata.name required".to_string())
        } else {
            valid += 1;
            ("valid", String::new())
        };
        if json_out {
            results.push(json!({
                "kind": kind, "name": name, "apiVersion": api,
                "status": status, "detail": detail,
            }));
        } else if detail.is_empty() {
            println!(
                "{}/{} - {status}",
                crate::ui::clean_text(kind),
                crate::ui::clean_text(name)
            );
        } else {
            println!(
                "{}/{} - {status}: {}",
                crate::ui::clean_text(kind),
                crate::ui::clean_text(name),
                crate::ui::clean_text(&detail)
            );
        }
    }
    if json_out {
        println!("{}", serde_json::to_string_pretty(&results)?);
    }
    if summary {
        println!(
            "Summary: {} valid, {} invalid, {} skipped",
            valid, invalid, skipped
        );
    }
    if invalid > 0 {
        bail!("error: {invalid} invalid manifest(s)");
    }
    Ok(())
}

/// One kubecm input, size-capped: a kubeconfig is credential
/// material a user may be handed, and an unbounded stdin/file
/// read (or a FIFO) must not OOM or hang the merge.
fn read_kubecm_input(file: &str) -> Result<String> {
    const MAX_KUBECONFIG_BYTES: u64 = 16 * 1024 * 1024;
    if file == "-" {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin()
            .take(MAX_KUBECONFIG_BYTES + 1)
            .read_to_string(&mut buf)?;
        if buf.len() as u64 > MAX_KUBECONFIG_BYTES {
            bail!("error: stdin kubeconfig exceeds {MAX_KUBECONFIG_BYTES} bytes");
        }
        return Ok(buf);
    }
    crate::fsutil::read_text_capped(std::path::Path::new(file), MAX_KUBECONFIG_BYTES)
        .ok_or_else(|| {
            anyhow::anyhow!(
                "error: cannot read {} (missing, not a regular file, invalid UTF-8, or over {MAX_KUBECONFIG_BYTES} bytes)",
                crate::ui::clean_text(file)
            )
        })
}

pub(crate) async fn cmd_kubecm(opts: &GlobalOpts) -> Result<()> {
    // kubecm: merge kubeconfig files.
    let super::typed::TypedCommand::Kubecm(super::typed::KubecmCommand::Merge(args)) = &opts.typed
    else {
        unreachable!("dispatch")
    };
    // Files: positional + -f/--filename (typed, in order).
    // Output: -o/--output (global parser puts it in opts.output).
    let files: Vec<String> = args.files.clone();
    let output: Option<String> = opts.output.clone();
    if files.is_empty() {
        bail!("error: kubecm merge <files...>");
    }
    let mut merged = json!({
        "apiVersion": "v1", "kind": "Config",
        "clusters": [], "contexts": [], "users": []
    });
    // Insert entry, renaming on collision with different content
    // (identical entries dedupe). Returns the final name so
    // context references can be rewired to the right credentials.
    fn insert_entry(merged: &mut Value, section: &str, entry: &Value) -> String {
        let name = entry
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let target = merged[section].as_array_mut().unwrap();
        if let Some(existing) = target
            .iter()
            .find(|e| e.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
        {
            if existing == entry {
                return name;
            }
            let mut n = 1;
            loop {
                let candidate = format!("{name}-{n}");
                if !target
                    .iter()
                    .any(|e| e.get("name").and_then(|v| v.as_str()) == Some(candidate.as_str()))
                {
                    let mut renamed = entry.clone();
                    renamed["name"] = Value::String(candidate.clone());
                    eprintln!(
                        "warning: duplicate {section} entry \"{}\" renamed to \"{}\"",
                        crate::ui::clean_text(&name),
                        crate::ui::clean_text(&candidate)
                    );
                    target.push(renamed);
                    return candidate;
                }
                n += 1;
            }
        }
        target.push(entry.clone());
        name
    }
    for file in &files {
        let text = read_kubecm_input(file)?;
        let value: Value = crate::yaml::from_str(&text)?;
        if !value.is_object() {
            bail!("error: {file} is not a kubeconfig mapping");
        }
        for section in ["clusters", "contexts", "users"] {
            if let Some(raw) = value.get(section)
                && !raw.is_array()
            {
                bail!("error: {file}: {section} is not a list");
            }
        }
        // Entry-count cap: insert/rename is linear-scan per entry,
        // so a crafted file with hundreds of thousands of tiny
        // entries is a quadratic hang, not a kubeconfig.
        let entry_count: usize = ["clusters", "contexts", "users"]
            .iter()
            .filter_map(|section| value.get(section).and_then(|v| v.as_array()))
            .map(|entries| entries.len())
            .sum();
        if entry_count > 10_000 {
            bail!(
                "error: {} has {entry_count} entries (max 10000)",
                crate::ui::clean_text(file)
            );
        }
        // Clusters/users first, recording renames for contexts.
        let mut renames: std::collections::HashMap<(&str, String), String> =
            std::collections::HashMap::new();
        for section in ["clusters", "users"] {
            if let Some(entries) = value.get(section).and_then(|v| v.as_array()) {
                for entry in entries {
                    let orig = entry
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let final_name = insert_entry(&mut merged, section, entry);
                    renames.insert((section, orig), final_name);
                }
            }
        }
        let mut context_renames: std::collections::HashMap<String, String> =
            std::collections::HashMap::new();
        if let Some(entries) = value.get("contexts").and_then(|v| v.as_array()) {
            for entry in entries {
                let mut entry = entry.clone();
                for (field, section) in [("cluster", "clusters"), ("user", "users")] {
                    if let Some(ref_name) = entry
                        .pointer(&format!("/context/{field}"))
                        .and_then(|v| v.as_str())
                        && let Some(final_name) = renames.get(&(section, ref_name.to_string()))
                    {
                        entry["context"][field] = Value::String(final_name.clone());
                    }
                }
                let orig = entry
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let final_name = insert_entry(&mut merged, "contexts", &entry);
                context_renames.insert(orig, final_name);
            }
        }
        if merged.get("current-context").is_none()
            && let Some(current) = value.get("current-context").and_then(|v| v.as_str())
        {
            let current = context_renames
                .get(current)
                .cloned()
                .unwrap_or_else(|| current.to_string());
            merged["current-context"] = Value::String(current);
        }
    }
    let yaml = crate::yaml::to_string(&merged)?;
    if let Some(path) = output {
        // Credentials: 0600 atomic write, temp cleaned on failure.
        crate::fsutil::atomic_write_private(std::path::Path::new(&path), yaml.as_bytes())?;
        eprintln!("merged kubeconfig written to {path}");
    } else {
        eprintln!("warning: merged kubeconfig below includes credentials; treat stdout as secret");
        print!("{yaml}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schema_validation() {
        let schema = serde_json::json!({"type":"object","required":["name"],
            "properties":{"name":{"type":"string"}}});
        let defs = serde_json::Map::new();
        assert!(validate_schema(&serde_json::json!({"name":"x"}), &schema, &defs, "").is_empty());
        assert!(!validate_schema(&serde_json::json!({}), &schema, &defs, "").is_empty());
        assert!(!validate_schema(&serde_json::json!({"name":1}), &schema, &defs, "").is_empty());
    }

    #[test]
    fn schema_combinators_depth_and_error_cap() {
        let defs = serde_json::Map::new();
        // anyOf/oneOf/allOf must actually validate, not pass.
        let any = serde_json::json!({"anyOf":[{"type":"string"},{"type":"integer"}]});
        assert!(validate_schema(&serde_json::json!(3), &any, &defs, "").is_empty());
        assert!(!validate_schema(&serde_json::json!(true), &any, &defs, "").is_empty());
        let one = serde_json::json!({"oneOf":[{"type":"number"},{"type":"integer"}]});
        assert!(!validate_schema(&serde_json::json!(3), &one, &defs, "").is_empty());
        let all = serde_json::json!({"allOf":[{"type":"object","required":["a"]},
            {"type":"object","required":["b"]}]});
        assert!(!validate_schema(&serde_json::json!({"a":1}), &all, &defs, "").is_empty());
        // additionalProperties as a schema validates extra fields.
        let addl = serde_json::json!({"type":"object","properties":{},
            "additionalProperties":{"type":"string"}});
        assert!(!validate_schema(&serde_json::json!({"x":1}), &addl, &defs, "").is_empty());
        assert!(validate_schema(&serde_json::json!({"x":"y"}), &addl, &defs, "").is_empty());
        // Self-branching $ref schema must terminate via budget,
        // not hang or pass.
        let mut defs2 = serde_json::Map::new();
        defs2.insert(
            "Node".into(),
            serde_json::json!({"allOf":[
            {"$ref":"#/definitions/Node"},{"$ref":"#/definitions/Node"}]}),
        );
        let errs = validate_schema(
            &serde_json::json!(1),
            &serde_json::json!({"$ref":"#/definitions/Node"}),
            &defs2,
            "",
        );
        assert!(!errs.is_empty());
        // Error list is capped on a huge invalid object.
        let big: serde_json::Map<String, Value> = (0..5000)
            .map(|i| (format!("k{i}"), serde_json::json!(1)))
            .collect();
        let errs = validate_schema(&Value::Object(big), &addl, &defs, "");
        assert!(errs.len() <= 101, "{}", errs.len());
        // Scalar constraints: pattern/length/bounds/items.
        let pat = serde_json::json!({"type":"string","pattern":"^[a-z]+$","maxLength":3});
        assert!(!validate_schema(&serde_json::json!("ABC"), &pat, &defs, "").is_empty());
        assert!(!validate_schema(&serde_json::json!("abcd"), &pat, &defs, "").is_empty());
        assert!(validate_schema(&serde_json::json!("abc"), &pat, &defs, "").is_empty());
        let num = serde_json::json!({"type":"integer","minimum":1,"maximum":5});
        assert!(!validate_schema(&serde_json::json!(9), &num, &defs, "").is_empty());
        let arr = serde_json::json!({"type":"array","minItems":1});
        assert!(!validate_schema(&serde_json::json!([]), &arr, &defs, "").is_empty());
    }

    #[test]
    fn builtin_schema_audit_manifests() {
        // #26/#41/#51 exact audit shapes.
        let pod = |spec: Value| json!({"apiVersion":"v1","kind":"Pod","metadata":{"name":"p"},"spec":spec});
        let bad_image = pod(json!({"containers":[{"name":"c","image":123}]}));
        assert!(
            !validate_builtin(&bad_image, "Pod", false)
                .unwrap()
                .is_empty()
        );
        let bad_port = pod(json!({"containers":[{"name":"c","image":"nginx",
            "ports":[{"containerPort":"http"}]}]}));
        assert!(
            !validate_builtin(&bad_port, "Pod", false)
                .unwrap()
                .is_empty()
        );
        let svc = json!({"apiVersion":"v1","kind":"Service","metadata":{"name":"s"},
            "spec":{"ports":[{"port":"80"}]}});
        assert!(!validate_builtin(&svc, "Service", false).unwrap().is_empty());
        let deploy = |spec: Value| {
            json!({"apiVersion":"apps/v1","kind":"Deployment",
                "metadata":{"name":"d"},"spec":spec})
        };
        let good_spec = json!({"replicas":2,"selector":{"matchLabels":{"app":"x"}},
            "template":{"metadata":{"labels":{"app":"x"}},
                "spec":{"containers":[{"name":"c","image":"nginx",
                    "ports":[{"containerPort":80}]}]}}});
        assert!(
            validate_builtin(&deploy(good_spec.clone()), "Deployment", true)
                .unwrap()
                .is_empty()
        );
        // Nested unknown: allowed default, rejected strict.
        let mut bogus = good_spec.clone();
        bogus["bogusSpecField"] = json!(1);
        assert!(
            validate_builtin(&deploy(bogus.clone()), "Deployment", false)
                .unwrap()
                .is_empty()
        );
        assert!(
            !validate_builtin(&deploy(bogus), "Deployment", true)
                .unwrap()
                .is_empty()
        );
        let bogus_container = pod(json!({"containers":[{"name":"c","image":"nginx",
            "bogusContainer":true}]}));
        assert!(
            !validate_builtin(&bogus_container, "Pod", true)
                .unwrap()
                .is_empty()
        );
        let mut bogus_meta = pod(json!({"containers":[{"name":"c","image":"nginx"}]}));
        bogus_meta["metadata"]["bogus"] = json!(1);
        assert!(
            !validate_builtin(&bogus_meta, "Pod", true)
                .unwrap()
                .is_empty()
        );
        // Type-invalid replicas, missing required template/containers.
        let mut bad_replicas = good_spec.clone();
        bad_replicas["replicas"] = json!("two");
        assert!(
            !validate_builtin(&deploy(bad_replicas), "Deployment", false)
                .unwrap()
                .is_empty()
        );
        assert!(
            !validate_builtin(&pod(json!({})), "Pod", false)
                .unwrap()
                .is_empty()
        );
        // Valid manifests for every bundled kind pass strict.
        let valid: Vec<(Value, &str)> = vec![
            (
                pod(json!({"containers":[{"name":"c","image":"nginx"}]})),
                "Pod",
            ),
            (
                json!({"apiVersion":"v1","kind":"Service","metadata":{"name":"s"},
                "spec":{"selector":{"app":"x"},"ports":[{"port":80,"targetPort":"http"}]}}),
                "Service",
            ),
            (
                json!({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":"c"},
                "data":{"k":"v"}}),
                "ConfigMap",
            ),
            (
                json!({"apiVersion":"v1","kind":"Secret","metadata":{"name":"s"},
                "type":"Opaque","stringData":{"k":"v"}}),
                "Secret",
            ),
            (
                json!({"apiVersion":"v1","kind":"Namespace","metadata":{"name":"n"}}),
                "Namespace",
            ),
            (
                json!({"apiVersion":"batch/v1","kind":"Job","metadata":{"name":"j"},
                "spec":{"template":{"spec":{"restartPolicy":"Never",
                    "containers":[{"name":"c","image":"busybox"}]}}}}),
                "Job",
            ),
            (
                json!({"apiVersion":"batch/v1","kind":"CronJob","metadata":{"name":"j"},
                "spec":{"schedule":"0 * * * *","jobTemplate":{"spec":{"template":
                    {"spec":{"restartPolicy":"Never",
                        "containers":[{"name":"c","image":"busybox"}]}}}}}}),
                "CronJob",
            ),
            (
                json!({"apiVersion":"v1","kind":"ServiceAccount","metadata":{"name":"sa"}}),
                "ServiceAccount",
            ),
            (
                json!({"apiVersion":"rbac.authorization.k8s.io/v1","kind":"Role",
                "metadata":{"name":"r"},"rules":[{"apiGroups":[""],"resources":["pods"],
                    "verbs":["get"]}]}),
                "Role",
            ),
            (
                json!({"apiVersion":"rbac.authorization.k8s.io/v1","kind":"ClusterRoleBinding",
                "metadata":{"name":"b"},"subjects":[{"kind":"ServiceAccount","name":"sa",
                    "namespace":"default"}],
                "roleRef":{"apiGroup":"rbac.authorization.k8s.io","kind":"ClusterRole",
                    "name":"view"}}),
                "ClusterRoleBinding",
            ),
            (
                json!({"apiVersion":"v1","kind":"PersistentVolumeClaim","metadata":{"name":"p"},
                "spec":{"accessModes":["ReadWriteOnce"],
                    "resources":{"requests":{"storage":"1Gi"}}}}),
                "PersistentVolumeClaim",
            ),
            (
                json!({"apiVersion":"storage.k8s.io/v1","kind":"StorageClass",
                "metadata":{"name":"sc"},"provisioner":"example.com/driver"}),
                "StorageClass",
            ),
            (
                json!({"apiVersion":"autoscaling/v2","kind":"HorizontalPodAutoscaler",
                "metadata":{"name":"h"},"spec":{"scaleTargetRef":{"apiVersion":"apps/v1",
                    "kind":"Deployment","name":"d"},"minReplicas":1,"maxReplicas":5}}),
                "HorizontalPodAutoscaler",
            ),
            (
                json!({"apiVersion":"networking.k8s.io/v1","kind":"NetworkPolicy",
                "metadata":{"name":"np"},"spec":{"podSelector":{}}}),
                "NetworkPolicy",
            ),
            (
                json!({"apiVersion":"policy/v1","kind":"PodDisruptionBudget",
                "metadata":{"name":"pdb"},"spec":{"minAvailable":1,
                    "selector":{"matchLabels":{"app":"x"}}}}),
                "PodDisruptionBudget",
            ),
            (
                json!({"apiVersion":"networking.k8s.io/v1","kind":"Ingress",
                "metadata":{"name":"i"},"spec":{"rules":[{"host":"example.com",
                    "http":{"paths":[{"path":"/","pathType":"Prefix","backend":
                        {"service":{"name":"s","port":{"number":80}}}}]}}]}}),
                "Ingress",
            ),
        ];
        for (manifest, kind) in valid {
            let errors = validate_builtin(&manifest, kind, true).unwrap();
            assert!(errors.is_empty(), "{kind}: {errors:?}");
        }
        assert!(validate_builtin(&json!({}), "Widget", true).is_none());
    }

    #[test]
    fn kubecm_input_is_capped() {
        let dir = crate::fsutil::private_temp_dir("kube-oxide-kubecm-test").unwrap();
        let path = dir.path().join("big.yaml");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(17 * 1024 * 1024).unwrap();
        drop(file);
        assert!(read_kubecm_input(path.to_str().unwrap()).is_err());
        std::fs::write(&path, "apiVersion: v1\n").unwrap();
        assert!(read_kubecm_input(path.to_str().unwrap()).is_ok());
        assert!(read_kubecm_input("/nonexistent/kubeconfig").is_err());
    }
}
