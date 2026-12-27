// SPDX-License-Identifier: Apache-2.0
//! Helm CLI commands (`helm-oxide` dispatch, #33): template/
//! install/upgrade/repo/plugin/... implementations. Shared
//! flag parsing and helpers come from `crate::kubectl`
//! (the shared `GlobalOpts` surface); entry point and
//! dispatch live in `crate::helm::run`.

pub(crate) use crate::kubectl::*;

mod apply;
mod cmd;
mod extras;
mod hooks;
mod release;
mod repo;
mod sql_driver;
mod subcommands;
pub(crate) use apply::*;
pub(crate) use cmd::*;
pub(crate) use extras::*;
pub(crate) use hooks::*;
pub(crate) use release::*;
pub(crate) use repo::*;
pub(crate) use sql_driver::*;
pub(crate) use subcommands::*;

#[cfg(test)]
mod hook_tests {
    use super::*;

    fn obj(name: &str, annotations: Value) -> Value {
        json!({"kind": "Job", "metadata": {"name": name, "annotations": annotations}})
    }

    #[test]
    fn hook_lifecycle_filtering() {
        let pre = obj("a", json!({"helm.sh/hook": "pre-install,pre-upgrade"}));
        assert!(hook_runs_for(&pre, "install"));
        assert!(hook_runs_for(&pre, "upgrade"));
        assert!(!hook_runs_for(&pre, "uninstall"));
        let del = obj("b", json!({"helm.sh/hook": "pre-delete"}));
        assert!(hook_runs_for(&del, "uninstall"));
        assert!(!hook_runs_for(&del, "install"));
        let test = obj("c", json!({"helm.sh/hook": "test"}));
        assert!(hook_runs_for(&test, "test"));
        assert!(!hook_runs_for(&test, "upgrade"));
        let plain = obj("d", json!({}));
        assert!(hook_runs_for(&plain, "install"));
        assert!(!hook_runs_for(&plain, "uninstall"));
        let rollback = obj("e", json!({"helm.sh/hook": "post-rollback"}));
        assert!(hook_runs_for(&rollback, "rollback"));
        assert!(!hook_runs_for(&rollback, "upgrade"));
    }

    #[test]
    fn hook_order_phase_then_weight_then_name() {
        let mut objects = vec![
            obj("post", json!({"helm.sh/hook": "post-install"})),
            obj("regular", json!({})),
            obj(
                "pre-late",
                json!({"helm.sh/hook": "pre-install", "helm.sh/hook-weight": "5"}),
            ),
            obj(
                "pre-early",
                json!({"helm.sh/hook": "pre-install", "helm.sh/hook-weight": "-5"}),
            ),
            obj("pre-mid", json!({"helm.sh/hook": "pre-install"})),
        ];
        sort_apply_objects(&mut objects);
        let names: Vec<&str> = objects
            .iter()
            .map(|o| {
                o.pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap()
            })
            .collect();
        assert_eq!(
            names,
            vec!["pre-early", "pre-mid", "pre-late", "regular", "post"]
        );
    }

    #[test]
    fn hook_delete_policy_and_resource_keep() {
        let o = obj(
            "a",
            json!({
                "helm.sh/hook": "pre-install",
                "helm.sh/hook-delete-policy": "before-hook-creation,hook-succeeded",
                "helm.sh/resource-policy": "keep"
            }),
        );
        assert_eq!(
            hook_delete_policies(&o),
            vec!["before-hook-creation", "hook-succeeded"]
        );
        // #148: omitted policy defaults to before-hook-creation.
        assert_eq!(
            hook_delete_policies(&obj("plain", json!({"helm.sh/hook": "pre-upgrade"}))),
            vec!["before-hook-creation"]
        );
        assert!(resource_policy_keep(&o));
        assert!(!resource_policy_keep(&obj("b", json!({}))));
        assert_eq!(
            hook_weight(&obj("c", json!({"helm.sh/hook-weight": "bogus"}))),
            0
        );
    }

    #[test]
    fn hook_succeeded_cleanup_reverse_and_crd_protected_148() {
        let cleanup = |name: &str, kind: &str, policies: &[&str]| HookCleanup {
            gvr: crate::resource::Gvr::new("", "v1", "configmaps"),
            namespace: Some("default".into()),
            name: name.into(),
            kind: kind.into(),
            policies: policies.iter().map(|p| p.to_string()).collect(),
        };
        let cleanups = vec![
            cleanup("cm", "ConfigMap", &["hook-succeeded"]),
            cleanup("sa", "ServiceAccount", &["before-hook-creation"]),
            cleanup("crd", "CustomResourceDefinition", &["hook-succeeded"]),
            cleanup("job", "Job", &["hook-succeeded", "hook-failed"]),
        ];
        let names: Vec<&str> = hook_succeeded_deletions(&cleanups)
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(names, vec!["job", "cm"], "reverse order, CRD excluded");
        assert!(!hook_delete_allowed("CustomResourceDefinition"));
        assert!(hook_delete_allowed("Pod"));
    }

    #[test]
    fn crd_install_only() {
        assert_eq!(crd_action(false), "create");
        assert_eq!(crd_action(true), "skip-existing");
    }

    #[test]
    fn ownership_stamp_regular_not_hook() {
        let mut regular = json!({
            "apiVersion": "v1", "kind": "ConfigMap",
            "metadata": {"name": "cm", "labels": {"app": "x"},
                         "annotations": {"note": "y"}}
        });
        stamp_ownership(&mut regular, "rel", "team-a");
        assert_eq!(
            regular.pointer("/metadata/labels/app.kubernetes.io~1managed-by"),
            Some(&json!("Helm"))
        );
        assert_eq!(
            regular.pointer("/metadata/labels/app"),
            Some(&json!("x")),
            "existing labels preserved"
        );
        assert_eq!(
            regular.pointer("/metadata/annotations/meta.helm.sh~1release-name"),
            Some(&json!("rel"))
        );
        assert_eq!(
            regular.pointer("/metadata/annotations/meta.helm.sh~1release-namespace"),
            Some(&json!("team-a"))
        );
        assert_eq!(
            regular.pointer("/metadata/annotations/note"),
            Some(&json!("y")),
            "existing annotations preserved"
        );
        // No metadata/labels/annotations at all yet.
        let mut bare = json!({"kind": "Secret", "metadata": {"name": "s"}});
        stamp_ownership(&mut bare, "rel", "team-a");
        assert_eq!(
            bare.pointer("/metadata/annotations/meta.helm.sh~1release-name"),
            Some(&json!("rel"))
        );
        // Hooks are not stamped, matching upstream Helm.
        let mut hook = obj("job", json!({"helm.sh/hook": "pre-install"}));
        stamp_ownership(&mut hook, "rel", "team-a");
        assert!(hook.pointer("/metadata/labels").is_none());
        assert!(
            hook.pointer("/metadata/annotations/meta.helm.sh~1release-name")
                .is_none()
        );
    }

    #[test]
    fn object_namespace_falls_back_to_release() {
        let no_ns = json!({"kind": "ConfigMap", "metadata": {"name": "cm"}});
        assert_eq!(
            object_namespace(&no_ns, true, "team-a"),
            Some("team-a".into())
        );
        let own_ns = json!({"kind": "ConfigMap",
                            "metadata": {"name": "cm", "namespace": "other"}});
        assert_eq!(
            object_namespace(&own_ns, true, "team-a"),
            Some("other".into())
        );
        let cluster = json!({"kind": "ClusterRole", "metadata": {"name": "cr"}});
        assert_eq!(object_namespace(&cluster, false, "team-a"), None);
    }

    #[test]
    fn atomic_implies_wait_and_timeout_parsing() {
        assert!(wait_enabled(false, true));
        assert!(wait_enabled(true, false));
        assert!(!wait_enabled(false, false));
        assert_eq!(parse_timeout_secs(None), 300);
        assert_eq!(parse_timeout_secs(Some("45")), 45);
        assert_eq!(parse_timeout_secs(Some("45s")), 45);
        assert_eq!(parse_timeout_secs(Some("5m")), 300);
        assert_eq!(parse_timeout_secs(Some("1h")), 3600);
        assert_eq!(parse_timeout_secs(Some("bogus")), 300);
        // #79: saturating values are capped, never overflow Instant.
        assert_eq!(
            parse_timeout_secs(Some("999999999999999999h")),
            crate::client::MAX_DURATION_SECS as u64
        );
    }

    #[test]
    fn rollback_deletions_install_vs_upgrade() {
        let cm = |name: &str| {
            json!({"apiVersion": "v1", "kind": "ConfigMap",
                   "metadata": {"name": name}})
        };
        let created = vec![cm("a"), cm("b")];
        // Install: everything created is deleted, newest first.
        let names: Vec<String> = rollback_deletions(&created, None, "team-a")
            .iter()
            .map(|o| {
                o.pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(names, vec!["b", "a"]);
        // Upgrade: objects that were in the previous revision are
        // restored by re-applying it, not deleted — even when the
        // previous manifest carries an explicit namespace and the
        // created object relied on the release-namespace fallback.
        let previous = vec![json!({"apiVersion": "v1", "kind": "ConfigMap",
                                   "metadata": {"name": "a", "namespace": "team-a"}})];
        let deletions = rollback_deletions(&created, Some(&previous), "team-a");
        assert_eq!(deletions.len(), 1);
        assert_eq!(deletions[0].pointer("/metadata/name"), Some(&json!("b")));
        // resource-policy: keep survives either way.
        let kept = vec![json!({"apiVersion": "v1", "kind": "ConfigMap",
                               "metadata": {"name": "keep",
                                            "annotations": {"helm.sh/resource-policy": "keep"}}})];
        assert!(rollback_deletions(&kept, None, "team-a").is_empty());
    }
}
