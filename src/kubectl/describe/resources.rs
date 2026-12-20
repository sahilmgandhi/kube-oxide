// SPDX-License-Identifier: Apache-2.0
//! describe for storage/config/rbac/network resources (split from describe.rs, #87).

use super::*;
use crate::types as t;

fn os(v: Option<&str>) -> String {
    v.unwrap_or("").to_string()
}

fn oi(v: Option<i64>) -> i64 {
    v.unwrap_or(0)
}

fn join_opt(values: Option<&[&str]>) -> String {
    values.map(|v| v.join(" ")).unwrap_or_default()
}

pub(crate) fn describe_pvcs(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let pvc = t::PersistentVolumeClaim::parse(obj);
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("StorageClass".into(), os(pvc.spec.storage_class_name)),
            ("Status".into(), os(pvc.status.phase)),
            ("Volume".into(), os(pvc.spec.volume_name)),
            (
                "Capacity".into(),
                pvc.status
                    .capacity
                    .get("storage")
                    .copied()
                    .flatten()
                    .unwrap_or("")
                    .into(),
            ),
        ],
        24,
    )
}

pub(crate) fn describe_configmaps_secrets(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let is_secret = def.gvr.resource == "secrets";
    let (meta, data, secret_type) = if is_secret {
        let secret = t::Secret::parse(obj);
        (secret.metadata, secret.data, secret.type_)
    } else {
        let cm = t::ConfigMap::parse(obj);
        (cm.metadata, cm.data, None)
    };
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Labels".into(), labels_kv(meta.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&meta)),
        ],
        24,
    );
    if is_secret {
        lines.push(format!("Type:  {}", os(secret_type)));
    }
    lines.push("Data".into());
    lines.push("====".into());
    if let Some(data) = &data {
        for (key, value) in data {
            // Secret values are never rendered, only their
            // decoded byte count.
            let rendered = if is_secret {
                format!(
                    "{} bytes",
                    value
                        .map(|s| {
                            let padding = s.bytes().rev().take_while(|b| *b == b'=').count();
                            (s.len() * 3 / 4).saturating_sub(padding)
                        })
                        .unwrap_or(0)
                )
            } else {
                value.unwrap_or("").to_string()
            };
            if is_secret {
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

pub(crate) fn describe_namespaces(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let ns = t::Namespace::parse(obj);
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Labels".into(), labels_kv(ns.metadata.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&ns.metadata)),
            ("Status".into(), os(ns.status.phase)),
        ],
        24,
    );
    lines.push("No resource quota.".into());
    lines.push("No LimitRange resource.".into());
    lines
}

pub(crate) fn describe_serviceaccounts(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let sa = t::ServiceAccount::parse(obj);
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Labels".into(), labels_kv(sa.metadata.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&sa.metadata)),
            (
                "Image pull secrets".into(),
                sa.image_pull_secrets
                    .as_ref()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| s.name)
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

pub(crate) fn describe_roles(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let role = t::Role::parse(obj);
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Labels".into(), labels_kv(role.metadata.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&role.metadata)),
        ],
        24,
    );
    lines.push("PolicyRule:".into());
    lines.push("  Resources  Non-Resource URLs  Resource Names  Verbs".into());
    lines.push("  ---------  -----------------  --------------  -----".into());
    if let Some(rules) = &role.rules {
        for rule in rules {
            lines.push(format!(
                "  {}  {}  {}  {}",
                join_opt(rule.resources.as_deref()),
                join_opt(rule.non_resource_urls.as_deref()),
                join_opt(rule.resource_names.as_deref()),
                join_opt(rule.verbs.as_deref())
            ));
        }
    }
    lines
}

pub(crate) fn describe_rolebindings(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let binding = t::RoleBinding::parse(obj);
    let role_ref = binding.role_ref.as_ref();
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Labels".into(), labels_kv(binding.metadata.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&binding.metadata)),
            (
                "Role".into(),
                format!(
                    "{}/{}",
                    os(role_ref.and_then(|r| r.kind)),
                    os(role_ref.and_then(|r| r.name))
                ),
            ),
            (
                "Subjects".into(),
                binding
                    .subjects
                    .as_ref()
                    .map(|arr| {
                        arr.iter()
                            .map(|sub| {
                                format!(
                                    "{} {}/{}",
                                    sub.kind.unwrap_or(""),
                                    sub.namespace.unwrap_or(""),
                                    sub.name.unwrap_or("")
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

pub(crate) fn describe_hpas(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let hpa = t::HorizontalPodAutoscaler::parse(obj);
    let target = hpa.spec.scale_target_ref.as_ref();
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Labels".into(), labels_kv(hpa.metadata.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&hpa.metadata)),
            (
                "Reference".into(),
                format!(
                    "{}/{}",
                    os(target.and_then(|r| r.kind)),
                    os(target.and_then(|r| r.name))
                ),
            ),
            ("Min replicas".into(), oi(hpa.spec.min_replicas).to_string()),
            ("Max replicas".into(), oi(hpa.spec.max_replicas).to_string()),
            (
                "Deployment pods".into(),
                format!(
                    "{} current / {} desired",
                    oi(hpa.status.current_replicas),
                    oi(hpa.status.desired_replicas)
                ),
            ),
        ],
        24,
    )
}

pub(crate) fn describe_networkpolicies(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let np = t::NetworkPolicy::parse(obj);
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            (
                "PodSelector".into(),
                labels_kv(
                    np.spec
                        .pod_selector
                        .as_ref()
                        .and_then(|s| s.match_labels.as_ref()),
                ),
            ),
            (
                "Policy Types".into(),
                np.spec
                    .policy_types
                    .as_ref()
                    .map(|arr| arr.join(", "))
                    .unwrap_or_default(),
            ),
        ],
        24,
    )
}

pub(crate) fn describe_storageclasses(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let sc = t::StorageClass::parse(obj);
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Provisioner".into(), os(sc.provisioner)),
            ("ReclaimPolicy".into(), os(sc.reclaim_policy)),
            ("VolumeBindingMode".into(), os(sc.volume_binding_mode)),
            (
                "AllowVolumeExpansion".into(),
                sc.allow_volume_expansion.unwrap_or(false).to_string(),
            ),
        ],
        24,
    )
}

pub(crate) fn describe_pvs(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let pv = t::PersistentVolume::parse(obj);
    let claim = pv.spec.claim_ref.as_ref();
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Labels".into(), labels_kv(pv.metadata.labels.as_ref())),
            ("Annotations".into(), annotations_kv(&pv.metadata)),
            ("Finalizers".into(), pv.metadata.finalizers.join(", ")),
            ("StorageClass".into(), os(pv.spec.storage_class_name)),
            ("Status".into(), os(pv.status.phase)),
            (
                "Claim".into(),
                format!(
                    "{}/{}",
                    os(claim.and_then(|c| c.namespace)),
                    os(claim.and_then(|c| c.name))
                ),
            ),
            (
                "Reclaim Policy".into(),
                os(pv.spec.persistent_volume_reclaim_policy),
            ),
            (
                "Capacity".into(),
                pv.spec
                    .capacity
                    .get("storage")
                    .copied()
                    .flatten()
                    .unwrap_or("")
                    .into(),
            ),
        ],
        24,
    )
}

pub(crate) fn describe_endpoints(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let ep = t::Endpoints::parse(obj);
    let mut lines = kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Labels".into(), labels_kv(ep.metadata.labels.as_ref())),
        ],
        24,
    );
    if let Some(subsets) = &ep.subsets {
        for subset in subsets {
            let addrs: Vec<String> = subset
                .addresses
                .as_ref()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|a| a.ip.map(|s| s.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            lines.push(format!("Addresses: {}", addrs.join(", ")));
        }
    }
    lines
}

pub(crate) fn describe_leases(_def: &ResourceDef, obj: &Value) -> Vec<String> {
    let lease = t::Lease::parse(obj);
    kv_lines(
        &[
            ("Name".into(), obj_name(obj).into()),
            ("Namespace".into(), obj_namespace(obj).into()),
            ("Holder".into(), os(lease.spec.holder_identity)),
            (
                "LeaseDurationSeconds".into(),
                oi(lease.spec.lease_duration_seconds).to_string(),
            ),
            ("RenewTime".into(), os(lease.spec.renew_time)),
        ],
        24,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn def(resource: &str, kind: &str) -> ResourceDef {
        ResourceDef {
            gvr: crate::resource::Gvr::new("", "v1", resource),
            kind: kind.into(),
            namespaced: true,
            aliases: &[],
        }
    }

    #[test]
    fn describe_configmap_and_namespace_smoke() {
        let cm = json!({"metadata": {"name": "cfg", "namespace": "default"},
                        "data": {"key": "value", "other": "x"}});
        let lines = describe_configmaps_secrets(&def("configmaps", "ConfigMap"), &cm);
        assert!(lines.iter().any(|l| l.contains("key")), "{lines:?}");
        let ns = json!({"metadata": {"name": "prod"}, "status": {"phase": "Active"}});
        let lines = describe_namespaces(&def("namespaces", "Namespace"), &ns);
        assert!(lines.iter().any(|l| l.contains("Active")), "{lines:?}");
    }
}
