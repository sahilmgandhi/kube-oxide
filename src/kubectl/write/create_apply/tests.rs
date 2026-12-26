use super::*;

#[test]
fn prune_allowlist_matches_upstream_kinds() {
    assert!(prune_allowlisted(&Gvr::new("", "v1", "configmaps")));
    assert!(prune_allowlisted(&Gvr::new("apps", "v1", "deployments")));
    assert!(prune_allowlisted(&Gvr::new(
        "rbac.authorization.k8s.io",
        "v1",
        "roles"
    )));
    // Secrets and cluster-scoped kinds are never pruned.
    assert!(!prune_allowlisted(&Gvr::new("", "v1", "secrets")));
    assert!(!prune_allowlisted(&Gvr::new("", "v1", "namespaces")));
    assert!(!prune_allowlisted(&Gvr::new(
        "example.com",
        "v1",
        "widgets"
    )));
}
