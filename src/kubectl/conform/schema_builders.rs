use super::*;

pub(crate) fn sch_obj(props: Vec<(&str, Value)>, required: &[&str]) -> Value {
    let properties: serde_json::Map<String, Value> =
        props.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
    json!({"type": "object", "properties": properties, "required": required})
}
pub(crate) fn sch_s() -> Value {
    json!({"type": "string"})
}
pub(crate) fn sch_i() -> Value {
    json!({"type": "integer"})
}
pub(crate) fn sch_b() -> Value {
    json!({"type": "boolean"})
}
pub(crate) fn sch_any() -> Value {
    json!({})
}
pub(crate) fn sch_arr(items: Value) -> Value {
    json!({"type": "array", "items": items})
}
pub(crate) fn sch_map(values: Value) -> Value {
    json!({"type": "object", "additionalProperties": values})
}
pub(crate) fn sch_int_or_string() -> Value {
    json!({"type": ["integer", "string"]})
}
pub(crate) fn sch_quantity() -> Value {
    json!({"type": ["string", "number"]})
}
pub(crate) fn sch_name_ref() -> Value {
    sch_obj(vec![("name", sch_s())], &[])
}

pub(crate) fn sch_metadata() -> Value {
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

pub(crate) fn sch_selector() -> Value {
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

pub(crate) fn sch_probe() -> Value {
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

pub(crate) fn sch_container() -> Value {
    let _key_ref = || {
        sch_obj(
            vec![("name", sch_s()), ("key", sch_s()), ("optional", sch_b())],
            &["key"],
        )
    };
    let _ref_obj = || sch_obj(vec![("name", sch_s()), ("optional", sch_b())], &[]);
    sch_obj(
        {
            let mut v = sch_container_props_a();
            v.extend(sch_container_props_b());
            v
        },
        &["name"],
    )
}

fn sch_container_props_a() -> Vec<(&'static str, Value)> {
    let key_ref = || {
        sch_obj(
            vec![("name", sch_s()), ("key", sch_s()), ("optional", sch_b())],
            &["key"],
        )
    };
    let ref_obj = || sch_obj(vec![("name", sch_s()), ("optional", sch_b())], &[]);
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
    ]
}

fn sch_container_props_b() -> Vec<(&'static str, Value)> {
    let _key_ref = || {
        sch_obj(
            vec![("name", sch_s()), ("key", sch_s()), ("optional", sch_b())],
            &["key"],
        )
    };
    let _ref_obj = || sch_obj(vec![("name", sch_s()), ("optional", sch_b())], &[]);
    vec![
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
    ]
}

pub(crate) fn sch_volume() -> Value {
    let mut props: Vec<(&str, Value)> = {
        let mut v = sch_volume_props_a();
        v.extend(sch_volume_props_b());
        v
    };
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

fn sch_volume_props_a() -> Vec<(&'static str, Value)> {
    vec![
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
    ]
}

fn sch_volume_props_b() -> Vec<(&'static str, Value)> {
    vec![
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
    ]
}

pub(crate) fn sch_pod_spec() -> Value {
    sch_obj(
        {
            let mut v = sch_pod_spec_props_a();
            v.extend(sch_pod_spec_props_b());
            v
        },
        &["containers"],
    )
}

fn sch_pod_spec_props_a() -> Vec<(&'static str, Value)> {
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
    ]
}

fn sch_pod_spec_props_b() -> Vec<(&'static str, Value)> {
    vec![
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
    ]
}

pub(crate) fn sch_pod_template() -> Value {
    sch_obj(
        vec![("metadata", sch_metadata()), ("spec", sch_pod_spec())],
        &["spec"],
    )
}

pub(crate) fn sch_pvc_spec() -> Value {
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

pub(crate) fn sch_job_spec() -> Value {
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

pub(crate) fn sch_workload_spec(kind: &str) -> Value {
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
