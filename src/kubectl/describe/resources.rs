// SPDX-License-Identifier: Apache-2.0
//! describe for storage/config/rbac/network resources (split from describe.rs, #87).

use super::*;

#[allow(unused_variables)]
pub(crate) fn describe_pvcs(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("StorageClass".into(), s("/spec/storageClassName")),
            ("Status".into(), s("/status/phase")),
            ("Volume".into(), s("/spec/volumeName")),
            (
                "Capacity".into(),
                obj.pointer("/status/capacity/storage")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .into(),
            ),
        ],
        24,
    )
}

#[allow(unused_variables)]
pub(crate) fn describe_configmaps_secrets(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Labels".into(), labels_kv(obj, "/metadata/labels")),
            ("Annotations".into(), annotations_kv(obj)),
        ],
        24,
    );
    if def.gvr.resource == "secrets" {
        lines.push(format!("Type:  {}", s("/type")));
    }
    lines.push("Data".into());
    lines.push("====".into());
    if let Some(data) = obj.get("data").and_then(|v| v.as_object()) {
        for (key, value) in data {
            let rendered = if def.gvr.resource == "secrets" {
                format!(
                    "{} bytes",
                    value
                        .as_str()
                        .map(|s| {
                            let padding = s.bytes().rev().take_while(|b| *b == b'=').count();
                            (s.len() * 3 / 4).saturating_sub(padding)
                        })
                        .unwrap_or(0)
                )
            } else {
                value.as_str().unwrap_or("").to_string()
            };
            if def.gvr.resource == "secrets" {
                lines.push(format!("{key}:  {rendered}"));
            } else {
                lines.push(format!("{key}:"));
                lines.push("----".into());
                lines.push(rendered);
                lines.push(String::new());
            }
        }
    }
    lines
}

#[allow(unused_variables)]
pub(crate) fn describe_namespaces(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Labels".into(), labels_kv(obj, "/metadata/labels")),
            ("Annotations".into(), annotations_kv(obj)),
            ("Status".into(), s("/status/phase")),
        ],
        24,
    );
    lines.push("No resource quota.".into());
    lines.push("No LimitRange resource.".into());
    lines
}

#[allow(unused_variables)]
pub(crate) fn describe_serviceaccounts(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Labels".into(), labels_kv(obj, "/metadata/labels")),
            ("Annotations".into(), annotations_kv(obj)),
            (
                "Image pull secrets".into(),
                obj.pointer("/imagePullSecrets")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "<none>".into()),
            ),
        ],
        24,
    )
}

#[allow(unused_variables)]
pub(crate) fn describe_roles(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Labels".into(), labels_kv(obj, "/metadata/labels")),
            ("Annotations".into(), annotations_kv(obj)),
        ],
        24,
    );
    lines.push("PolicyRule:".into());
    lines.push("  Resources  Non-Resource URLs  Resource Names  Verbs".into());
    lines.push("  ---------  -----------------  --------------  -----".into());
    if let Some(rules) = obj.get("rules").and_then(|v| v.as_array()) {
        let _join = |rule: &Value, key: &str| {
            rule.get(key)
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default()
        };
        for rule in rules {
            lines.push(format!(
                "  {}  {}  {}  {}",
                join_strs(rule, "resources"),
                join_strs(rule, "nonResourceURLs"),
                join_strs(rule, "resourceNames"),
                join_strs(rule, "verbs")
            ));
        }
    }
    lines
}

#[allow(unused_variables)]
pub(crate) fn describe_rolebindings(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Labels".into(), labels_kv(obj, "/metadata/labels")),
            ("Annotations".into(), annotations_kv(obj)),
            (
                "Role".into(),
                format!("{}/{}", s("/roleRef/kind"), s("/roleRef/name")),
            ),
            (
                "Subjects".into(),
                obj.get("subjects")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .map(|sub| {
                                format!(
                                    "{} {}/{}",
                                    sub.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
                                    sub.get("namespace").and_then(|v| v.as_str()).unwrap_or(""),
                                    sub.get("name").and_then(|v| v.as_str()).unwrap_or("")
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default(),
            ),
        ],
        24,
    )
}

#[allow(unused_variables)]
pub(crate) fn describe_hpas(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Labels".into(), labels_kv(obj, "/metadata/labels")),
            ("Annotations".into(), annotations_kv(obj)),
            (
                "Reference".into(),
                format!(
                    "{}/{}",
                    s("/spec/scaleTargetRef/kind"),
                    s("/spec/scaleTargetRef/name")
                ),
            ),
            ("Min replicas".into(), i("/spec/minReplicas").to_string()),
            ("Max replicas".into(), i("/spec/maxReplicas").to_string()),
            (
                "Deployment pods".into(),
                format!(
                    "{} current / {} desired",
                    i("/status/currentReplicas"),
                    i("/status/desiredReplicas")
                ),
            ),
        ],
        24,
    )
}

#[allow(unused_variables)]
pub(crate) fn describe_networkpolicies(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            (
                "PodSelector".into(),
                labels_kv(obj, "/spec/podSelector/matchLabels"),
            ),
            (
                "Policy Types".into(),
                obj.pointer("/spec/policyTypes")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default(),
            ),
        ],
        24,
    )
}

#[allow(unused_variables)]
pub(crate) fn describe_storageclasses(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Provisioner".into(), s("/provisioner")),
            ("ReclaimPolicy".into(), s("/reclaimPolicy")),
            ("VolumeBindingMode".into(), s("/volumeBindingMode")),
            (
                "AllowVolumeExpansion".into(),
                obj.get("allowVolumeExpansion")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    .to_string(),
            ),
        ],
        24,
    )
}

#[allow(unused_variables)]
pub(crate) fn describe_pvs(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Labels".into(), labels_kv(obj, "/metadata/labels")),
            ("Annotations".into(), annotations_kv(obj)),
            (
                "Finalizers".into(),
                obj.pointer("/metadata/finalizers")
                    .and_then(|v| v.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|v| v.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .unwrap_or_default(),
            ),
            ("StorageClass".into(), s("/spec/storageClassName")),
            ("Status".into(), s("/status/phase")),
            (
                "Claim".into(),
                format!(
                    "{}/{}",
                    s("/spec/claimRef/namespace"),
                    s("/spec/claimRef/name")
                ),
            ),
            (
                "Reclaim Policy".into(),
                s("/spec/persistentVolumeReclaimPolicy"),
            ),
            (
                "Capacity".into(),
                obj.pointer("/spec/capacity/storage")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .into(),
            ),
        ],
        24,
    )
}

#[allow(unused_variables)]
pub(crate) fn describe_endpoints(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Labels".into(), labels_kv(obj, "/metadata/labels")),
        ],
        24,
    );
    if let Some(subsets) = obj.get("subsets").and_then(|v| v.as_array()) {
        for subset in subsets {
            let addrs: Vec<String> = subset
                .get("addresses")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|a| a.get("ip").and_then(|v| v.as_str()).map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            lines.push(format!("Addresses: {}", addrs.join(", ")));
        }
    }
    lines
}

#[allow(unused_variables)]
pub(crate) fn describe_leases(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Holder".into(), s("/spec/holderIdentity")),
            (
                "LeaseDurationSeconds".into(),
                i("/spec/leaseDurationSeconds").to_string(),
            ),
            ("RenewTime".into(), s("/spec/renewTime")),
        ],
        24,
    )
}
