use super::*;

/// Bundled schema for a core kind, or `None` for kinds offline
/// conform does not describe (handled by the caller: skipped with
/// -ignore-missing-schemas, invalid otherwise, as before).
pub(crate) fn builtin_schema(kind: &str) -> Option<&'static Value> {
    // Built once per kind, cached for process life (audit 1.4:
    // was rebuilt 1-3x per manifest).
    static CACHE: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, Option<&'static Value>>>,
    > = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut map = cache.lock().unwrap_or_else(|e| e.into_inner());
    *map.entry(kind.to_string()).or_insert_with(|| {
        let schema = builtin_schema_a(kind)
            .or_else(|| builtin_schema_b(kind))
            .or_else(|| builtin_schema_c(kind))
            .or_else(|| builtin_schema_d(kind))
            .or_else(|| builtin_schema_e(kind))
            .or_else(|| builtin_schema_f(kind))
            .or_else(|| builtin_schema_g(kind))
            .or_else(|| builtin_schema_h(kind))
            .or_else(|| builtin_schema_i(kind))?;
        Some(&*Box::leak(Box::new(schema)))
    })
}

fn builtin_schema_a(kind: &str) -> Option<Value> {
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
        _ => return None,
    };
    Some(schema)
}

fn builtin_schema_b(kind: &str) -> Option<Value> {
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
        _ => return None,
    };
    Some(schema)
}

fn builtin_schema_c(kind: &str) -> Option<Value> {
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
        "ServiceAccount" => root(
            vec![
                ("secrets", sch_arr(sch_name_ref())),
                ("imagePullSecrets", sch_arr(sch_name_ref())),
                ("automountServiceAccountToken", sch_b()),
            ],
            &[],
        ),
        _ => return None,
    };
    Some(schema)
}

fn builtin_schema_d(kind: &str) -> Option<Value> {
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
        _ => return None,
    };
    Some(schema)
}

fn builtin_schema_e(kind: &str) -> Option<Value> {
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
        _ => return None,
    };
    Some(schema)
}

fn builtin_schema_f(kind: &str) -> Option<Value> {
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
        _ => return None,
    };
    Some(schema)
}

fn builtin_schema_g(kind: &str) -> Option<Value> {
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
        _ => return None,
    };
    Some(schema)
}

fn builtin_schema_h(kind: &str) -> Option<Value> {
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
        _ => return None,
    };
    Some(schema)
}

fn builtin_schema_i(kind: &str) -> Option<Value> {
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
    let mut errors = validate_schema_mode(manifest, schema, &definitions, "", strict);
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
