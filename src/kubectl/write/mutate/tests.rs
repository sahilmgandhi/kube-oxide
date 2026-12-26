use super::*;

#[test]
fn timeout_flag_defaults() {
    let opts = GlobalOpts::default();
    assert_eq!(parse_timeout_flag(&opts, None).unwrap(), None);
    assert_eq!(
        parse_timeout_flag(&opts, Some(5.0)).unwrap(),
        Some(std::time::Duration::from_secs(5))
    );
    // Non-positive default means "no timeout", not an error.
    assert_eq!(parse_timeout_flag(&opts, Some(0.0)).unwrap(), None);
}

#[test]
fn set_image_missing_container_errors_137() {
    let mut obj = json!({"spec": {"template": {"spec": {
        "containers": [{"name": "web", "image": "busybox:1"}],
        "initContainers": [{"name": "init", "image": "busybox:1"}]
    }}}});
    // Missing container: error, not silent rc=0 (#137).
    let err = set_image(
        &mut obj,
        "/spec/template/spec",
        &["nosuchcontainer=busybox:1.36".into()],
    )
    .unwrap_err();
    assert!(
        err.to_string()
            .contains("unable to find container named \"nosuchcontainer\""),
        "{err}"
    );
    // initContainers count as a match; `*` updates both lists.
    set_image(&mut obj, "/spec/template/spec", &["init=busybox:2".into()]).unwrap();
    assert_eq!(
        obj.pointer("/spec/template/spec/initContainers/0/image")
            .unwrap(),
        "busybox:2"
    );
    set_image(&mut obj, "/spec/template/spec", &["*=busybox:3".into()]).unwrap();
    assert_eq!(
        obj.pointer("/spec/template/spec/containers/0/image")
            .unwrap(),
        "busybox:3"
    );
    assert_eq!(
        obj.pointer("/spec/template/spec/initContainers/0/image")
            .unwrap(),
        "busybox:3"
    );
}
