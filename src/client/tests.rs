use super::*;

#[test]
fn durations_and_encoding() {
    assert_eq!(parse_duration_secs("30s"), Some(30.0));
    assert_eq!(parse_duration_secs("2m"), Some(120.0));
    assert_eq!(parse_duration_secs("500ms"), Some(0.5));
    assert_eq!(parse_duration_secs("5m"), Some(300.0));
    assert_eq!(parse_duration_secs("1m30s"), Some(90.0));
    assert_eq!(parse_duration_secs("1h"), Some(3600.0));
    assert_eq!(parse_duration_secs("0"), Some(0.0));
    assert_eq!(parse_duration_secs("banana"), None);
    assert_eq!(parse_duration_secs("-5s"), None);
    assert_eq!(parse_duration_secs(""), None);
    // #71: non-finite / unrepresentable durations must not parse.
    for bad in [
        "inf",
        "infinity",
        "-inf",
        "NaN",
        "1e20",
        "1e308s",
        "999999999999999999h",
        "1e19",
        "1000000001",
        "277778h",
    ] {
        assert_eq!(parse_duration_secs(bad), None, "{bad}");
    }
    assert_eq!(url_encode("a/b+c="), "a%2Fb%2Bc%3D");
}

#[tokio::test]
async fn capped_lines_watch_error_and_log_truncate() {
    use futures::StreamExt;
    let collect = |data: Vec<u8>, max: usize, cap: LineCap| async move {
        capped_lines(futures::io::Cursor::new(data), max, cap)
            .collect::<Vec<_>>()
            .await
    };
    // Normal lines, CRLF, blank line, no trailing newline.
    let lines = collect(b"one\r\n\nthree".to_vec(), 16, LineCap::Error).await;
    let lines: Vec<String> = lines.into_iter().map(|l| l.unwrap()).collect();
    assert_eq!(lines, ["one", "", "three"]);
    // Watch mode: oversized event (with or without a
    // terminating newline) errors instead of buffering on.
    for data in [vec![b'x'; 100], {
        let mut d = vec![b'x'; 100];
        d.push(b'\n');
        d.extend_from_slice(b"{\"type\":\"ADDED\"}\n");
        d
    }] {
        let lines = collect(data, 16, LineCap::Error).await;
        assert_eq!(lines.len(), 1);
        let err = lines.into_iter().next().unwrap().unwrap_err();
        assert!(err.to_string().contains("exceeds 16 byte cap"), "{err}");
    }
    // Log mode: oversized line truncated within the cap
    // (marker included), following lines intact — including
    // when the long line spans many read chunks.
    let mut data = vec![b'x'; 20_000];
    data.extend_from_slice(b"\nnext\n");
    let lines = collect(data, 100, LineCap::Truncate).await;
    let lines: Vec<String> = lines.into_iter().map(|l| l.unwrap()).collect();
    assert_eq!(lines.len(), 2);
    assert!(lines[0].len() <= 100, "{}", lines[0].len());
    assert!(lines[0].ends_with("…[truncated]"), "{}", lines[0]);
    assert_eq!(lines[1], "next");
    // Truncated final line with no newline at EOF.
    let lines = collect(vec![b'x'; 500], 100, LineCap::Truncate).await;
    assert_eq!(lines.len(), 1);
    assert!(lines[0].as_ref().unwrap().ends_with("…[truncated]"));
}

#[tokio::test]
async fn collect_capped_refuses_oversized_api_body() {
    let ok = KubeClient::collect_capped(kube::client::Body::from(vec![b'x'; 16]), 16)
        .await
        .unwrap();
    assert_eq!(ok.len(), 16);
    let err = KubeClient::collect_capped(kube::client::Body::from(vec![b'x'; 17]), 16)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("exceeds 16 byte cap"), "{err}");
    // Error bodies keep the kube ApiError shape callers match on.
    let err = KubeClient::api_error(
        http::StatusCode::NOT_FOUND,
        kube::client::Body::from(
            br#"{"kind":"Status","status":"Failure","reason":"NotFound","code":404,"message":"pods \"x\" not found"}"#.to_vec(),
        ),
    )
    .await;
    assert!(err.to_string().contains("ApiError"), "{err}");
    assert!(err.to_string().contains("code: 404"), "{err}");
}

#[test]
fn watch_event_index_upsert_delete_and_cap() {
    let obj = |name: &str, v: i64| serde_json::json!({"metadata": {"namespace": "ns", "name": name}, "v": v});
    let mut items = vec![obj("a", 1), obj("b", 1), obj("c", 1)];
    let mut index: std::collections::HashMap<(String, String), usize> = items
        .iter()
        .enumerate()
        .map(|(slot, o)| (watch_key(o), slot))
        .collect();
    let ev = |ty: &str, o: Value| serde_json::json!({"type": ty, "object": o});
    // Upsert in place, delete swaps the tail into the hole
    // and re-indexes it, unknown types signal relist.
    assert!(apply_watch_event(&mut items, &mut index, &ev("MODIFIED", obj("b", 2))).unwrap());
    assert_eq!(items[1]["v"], 2);
    assert!(apply_watch_event(&mut items, &mut index, &ev("DELETED", obj("a", 1))).unwrap());
    assert_eq!(items.len(), 2);
    assert!(apply_watch_event(&mut items, &mut index, &ev("MODIFIED", obj("c", 3))).unwrap());
    assert!(
        items
            .iter()
            .any(|o| o["metadata"]["name"] == "c" && o["v"] == 3)
    );
    assert!(!apply_watch_event(&mut items, &mut index, &ev("ERROR", obj("c", 3))).unwrap());
    // Growth past the cap errors instead of buffering.
    let mut items = vec![Value::Null; MAX_WATCH_ITEMS];
    let mut index = std::collections::HashMap::new();
    assert!(apply_watch_event(&mut items, &mut index, &ev("ADDED", obj("new", 1))).is_err());
}
