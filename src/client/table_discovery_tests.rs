use super::*;

#[test]
fn aggregated_discovery_all_versions_preferred_wins_and_non_listable() {
    let doc = serde_json::json!({
        "kind": "APIGroupDiscoveryList",
        "items": [
            {"metadata": {"name": ""}, "versions": [
                {"version": "v1", "resources": [
                    {"resource": "events", "scope": "Namespaced",
                     "responseKind": {"kind": "Event"},
                     "singularResource": "event", "categories": ["all"],
                     "verbs": ["get", "list"], "shortNames": ["ev"]},
                    {"resource": "bindings", "scope": "Namespaced",
                     "responseKind": {"kind": "Binding"},
                     "verbs": ["create"]}
                ]}
            ]},
            {"metadata": {"name": "example.com"}, "versions": [
                {"version": "v2", "resources": [
                    {"resource": "widgets", "scope": "Namespaced",
                     "responseKind": {"kind": "Widget"},
                     "verbs": ["get", "list"]}
                ]},
                {"version": "v1", "resources": [
                    {"resource": "gadgets", "scope": "Cluster",
                     "responseKind": {"kind": "Gadget"},
                     "verbs": ["get", "list"]},
                    {"resource": "widgets", "scope": "Namespaced",
                     "responseKind": {"kind": "Widget"},
                     "verbs": ["get", "list"]}
                ]}
            ]}
        ]
    });
    let out = parse_aggregated_discovery(&doc);
    // #67: gadgets exists only in the non-preferred v1 and must
    // be kept; widgets is in both versions and stays at the
    // preferred v2 (no duplicate).
    assert_eq!(out.len(), 4, "all versions, deduped: {out:?}");
    let events = out.iter().find(|r| r.gvr.resource == "events").unwrap();
    assert_eq!(events.gvr.group, "");
    assert_eq!(events.shortnames, vec!["ev".to_string()]);
    assert_eq!(events.categories, vec!["all".to_string()]);
    assert_eq!(events.singular_name, "event");
    assert!(
        out.iter()
            .any(|r| r.gvr.resource == "bindings" && r.verbs == vec!["create".to_string()])
    );
    assert!(
        out.iter()
            .any(|r| r.gvr.resource == "widgets" && r.gvr.version == "v2")
    );
    assert_eq!(
        out.iter().filter(|r| r.gvr.resource == "widgets").count(),
        1
    );
    let gadgets = out.iter().find(|r| r.gvr.resource == "gadgets").unwrap();
    assert_eq!(gadgets.gvr.version, "v1");
    assert!(!gadgets.namespaced);
    // Legacy documents parse as empty -> caller falls back.
    assert!(
        parse_aggregated_discovery(&serde_json::json!({"kind": "APIGroupList", "groups": []}))
            .is_empty()
    );
}

#[test]
fn table_page_cells_and_fallback() {
    let (result, cont) = parse_table_page(
        r#"{"kind":"Table","apiVersion":"meta.k8s.io/v1",
            "metadata":{"continue":"next"},
            "columnDefinitions":[
                {"name":"Name","priority":0},
                {"name":"IP","priority":1}],
            "rows":[{"cells":["web",null],
                     "object":{"metadata":{"name":"web","namespace":"default",
                                           "labels":{"app":"web"}}}},
                    {"cells":[3,true]}]}"#,
    )
    .unwrap();
    assert_eq!(cont.as_deref(), Some("next"));
    let TableResult::Table(table) = result else {
        panic!("expected Table");
    };
    assert_eq!(table.columns[1].priority, 1);
    assert_eq!(table.rows[0].cells, vec!["web", "<none>"]);
    assert_eq!(table.rows[0].labels, vec![("app".into(), "web".into())]);
    assert_eq!(table.rows[1].cells, vec!["3", "true"]);
    assert_eq!(table.rows[1].name, "");

    let (result, _) =
        parse_table_page(r#"{"kind":"PodList","items":[{"metadata":{"name":"web"}}]}"#).unwrap();
    let TableResult::Objects(objects) = result else {
        panic!("expected JSON fallback");
    };
    assert_eq!(objects[0]["metadata"]["name"], "web");
}

#[test]
fn discovery_cache_roundtrip_and_freshness() {
    let dir = std::env::temp_dir().join(format!("kube-oxide-cache-unit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join(discovery_cache_filename("https://example.com:6443", "ctx"));
    let resources = vec![DiscoveredResource {
        gvr: Gvr::new("", "v1", "events"),
        namespaced: true,
        kind: "Event".into(),
        shortnames: vec!["ev".into()],
        verbs: vec!["get".into(), "list".into()],
        categories: vec!["all".into()],
        singular_name: "event".into(),
    }];
    write_discovery_cache(&path, "https://example.com:6443", "ctx", 1000, &resources).unwrap();
    let (fetched_at, back) =
        read_discovery_cache(&path, "https://example.com:6443", "ctx").unwrap();
    assert_eq!(fetched_at, 1000);
    assert_eq!(back, resources);
    // Trailing-slash mismatch (#81): writer stores the Uri form
    // with `/`, warm lookup hashes raw kubeconfig without it.
    assert_eq!(
        discovery_cache_filename("https://example.com:6443/", "ctx"),
        discovery_cache_filename("https://example.com:6443", "ctx")
    );
    assert!(read_discovery_cache(&path, "https://example.com:6443/", "ctx").is_some());
    // Another context/cluster must not read this entry.
    assert!(read_discovery_cache(&path, "https://example.com:6443", "other").is_none());
    assert!(read_discovery_cache(&path, "https://other.example.com", "ctx").is_none());
    assert!(discovery_cache_fresh(
        1000,
        1000 + DISCOVERY_CACHE_TTL_SECS - 1
    ));
    assert!(!discovery_cache_fresh(
        1000,
        1000 + DISCOVERY_CACHE_TTL_SECS
    ));
    assert!(!discovery_cache_fresh(2000, 1000));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn discovery_cache_rejects_tampered_and_malformed() {
    let dir = crate::fsutil::private_temp_dir("kube-oxide-cache-test").unwrap();
    let path = dir.path().join("cache.json");
    let resources = vec![DiscoveredResource {
        gvr: Gvr::new("", "v1", "pods"),
        namespaced: true,
        kind: "Pod".into(),
        shortnames: vec!["po".into()],
        verbs: vec!["get".into(), "list".into()],
        categories: vec!["all".into()],
        singular_name: "pod".into(),
    }];
    let now = now_unix_secs();
    write_discovery_cache(&path, "https://example.com:6443", "ctx", now, &resources).unwrap();
    assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_some());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Writer leaves a 0o600 file in a 0o700 dir.
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
    }
    let original = std::fs::read_to_string(&path).unwrap();
    // Tamper: remap pods -> secrets without fixing checksum.
    std::fs::write(&path, original.replace("\"pods\"", "\"secrets\"")).unwrap();
    assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
    // Malformed entry (path traversal in resource) rejects the
    // whole document even with a recomputed checksum.
    let mut evil = resources.clone();
    evil[0].gvr.resource = "../secrets".into();
    write_discovery_cache(&path, "https://example.com:6443", "ctx", now, &evil).unwrap();
    assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
    // Duplicate GVR and future-dated entries are rejected.
    let dup = vec![resources[0].clone(), resources[0].clone()];
    write_discovery_cache(&path, "https://example.com:6443", "ctx", now, &dup).unwrap();
    assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
    write_discovery_cache(
        &path,
        "https://example.com:6443",
        "ctx",
        now + 86_400,
        &resources,
    )
    .unwrap();
    assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
    // Oversized file is a miss, not an unbounded read.
    std::fs::write(&path, vec![b' '; (DISCOVERY_CACHE_MAX_BYTES + 1) as usize]).unwrap();
    assert!(read_discovery_cache(&path, "https://example.com:6443", "ctx").is_none());
}

#[cfg(unix)]
#[test]
fn discovery_cache_rejects_symlink_and_writable_paths() {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::fsutil::private_temp_dir("kube-oxide-cache-test").unwrap();
    let resources = vec![DiscoveredResource {
        gvr: Gvr::new("", "v1", "pods"),
        namespaced: true,
        kind: "Pod".into(),
        shortnames: vec![],
        verbs: vec!["list".into()],
        categories: vec![],
        singular_name: "pod".into(),
    }];
    let now = now_unix_secs();
    let real = dir.path().join("real.json");
    write_discovery_cache(&real, "https://example.com:6443", "ctx", now, &resources).unwrap();
    // Symlinked cache file: never followed on read, and the
    // writer replaces the link instead of its target.
    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert!(read_discovery_cache(&link, "https://example.com:6443", "ctx").is_none());
    // Group/other-writable file or directory: another local
    // user could have planted the entry.
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o666)).unwrap();
    assert!(read_discovery_cache(&real, "https://example.com:6443", "ctx").is_none());
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
    assert!(read_discovery_cache(&real, "https://example.com:6443", "ctx").is_none());
    // Group/other-readable (the shape a planted file in a
    // shared/world-readable dir has, checksum recomputed):
    // our writer only ever leaves 0o700/0o600, so anything
    // looser was not written by us for this user.
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read_discovery_cache(&real, "https://example.com:6443", "ctx").is_none());
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(read_discovery_cache(&real, "https://example.com:6443", "ctx").is_none());
    // A relative HOME/cache dir would resolve inside the cwd
    // (an untrusted checkout can plant .kube/cache there).
    assert!(discovery_cache_base(None, Some("relative/home".into())).is_none());
    assert!(discovery_cache_base(None, Some("".into())).is_none());
    assert!(discovery_cache_base(Some("relative/cache".into()), None).is_none());
    assert_eq!(
        discovery_cache_base(None, Some("/home/u".into())),
        Some(std::path::PathBuf::from("/home/u/.kube/cache/discovery"))
    );
    // Writer refuses a symlinked cache directory outright.
    let target_dir = dir.path().join("target");
    std::fs::create_dir(&target_dir).unwrap();
    let link_dir = dir.path().join("linkdir");
    std::os::unix::fs::symlink(&target_dir, &link_dir).unwrap();
    assert!(
        write_discovery_cache(
            &link_dir.join("cache.json"),
            "https://example.com:6443",
            "ctx",
            now,
            &resources,
        )
        .is_err()
    );
    assert!(!target_dir.join("cache.json").exists());
}
