use super::*;

/// Cap on objects held by `watch_until`: the initial list is
/// already in memory, but a hostile/broken apiserver must not
/// grow it without bound via distinct watch events.
pub(crate) const MAX_WATCH_ITEMS: usize = 100_000;

pub(crate) fn watch_key(obj: &Value) -> (String, String) {
    (
        obj.pointer("/metadata/namespace")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        obj.pointer("/metadata/name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    )
}

/// Apply one watch event to the held list via a key index
/// (the old linear scan re-allocated every key per event:
/// O(n^2) on drain/delete of many pods). Returns false for
/// ERROR/unknown events, meaning relist.
pub(crate) fn apply_watch_event(
    items: &mut Vec<Value>,
    index: &mut std::collections::HashMap<(String, String), usize>,
    event: &Value,
) -> Result<bool> {
    match event.get("type").and_then(Value::as_str) {
        Some("ADDED" | "MODIFIED") => {
            if let Some(obj) = event.get("object") {
                let key = watch_key(obj);
                match index.get(&key) {
                    Some(&slot) => items[slot] = obj.clone(),
                    None => {
                        if items.len() >= MAX_WATCH_ITEMS {
                            return Err(anyhow!(
                                "error: watch holds more than {MAX_WATCH_ITEMS} objects; refusing to buffer more"
                            ));
                        }
                        index.insert(key, items.len());
                        items.push(obj.clone());
                    }
                }
            }
            Ok(true)
        }
        Some("DELETED") => {
            if let Some(obj) = event.get("object") {
                let key = watch_key(obj);
                if let Some(slot) = index.remove(&key) {
                    items.swap_remove(slot);
                    if let Some(moved) = items.get(slot) {
                        index.insert(watch_key(moved), slot);
                    }
                }
            }
            Ok(true)
        }
        Some("BOOKMARK") => Ok(true),
        _ => Ok(false),
    }
}

impl KubeClient {
    pub(crate) fn list_path(
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: Option<&str>,
        field_selector: Option<&str>,
        cont: Option<&str>,
    ) -> String {
        let mut path = format!("{}?limit=1000", gvr.collection_path(namespace));
        if let Some(sel) = selector.filter(|s| !s.is_empty()) {
            path.push_str(&format!("&labelSelector={}", url_encode(sel)));
        }
        if let Some(sel) = field_selector.filter(|s| !s.is_empty()) {
            path.push_str(&format!("&fieldSelector={}", url_encode(sel)));
        }
        if let Some(token) = cont {
            path.push_str(&format!("&continue={}", url_encode(token)));
        }
        path
    }

    /// Paginated plain-JSON list with selectors (Table fallback).
    pub(crate) async fn list_json(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: Option<&str>,
        field_selector: Option<&str>,
    ) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut cont: Option<String> = None;
        let mut seen_cont = std::collections::HashSet::new();
        loop {
            let path = Self::list_path(gvr, namespace, selector, field_selector, cont.as_deref());
            let doc = self.request_json(Method::GET, &path, None).await?;
            let page = ListResponse::parse(&doc);
            let next = page.cont();
            if let Some(page_items) = page.items {
                items.extend(page_items);
            }
            cont = advance_continue(&mut seen_cont, next)?;
            if cont.is_none() {
                break;
            }
        }
        Ok(items)
    }

    /// List as a server-rendered `meta.k8s.io/v1` Table (#54).
    /// Selectors go to the server, like kubectl. Falls back to the
    /// plain JSON list when the server ignores `as=Table` (answers
    /// with a list) or rejects it (406, e.g. some aggregated APIs).
    pub async fn list_table(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: Option<&str>,
        field_selector: Option<&str>,
    ) -> Result<TableResult> {
        let mut table: Option<TableData> = None;
        let mut objects: Option<Vec<Value>> = None;
        let mut cont: Option<String> = None;
        let mut seen_cont = std::collections::HashSet::new();
        loop {
            let path = Self::list_path(gvr, namespace, selector, field_selector, cont.as_deref());
            let text = match self.request_text_accept(&path, TABLE_ACCEPT).await {
                Ok(text) => text,
                Err(e) if is_table_unsupported(&e) => {
                    return Ok(TableResult::Objects(
                        self.list_json(gvr, namespace, selector, field_selector)
                            .await?,
                    ));
                }
                Err(e) => return Err(e),
            };
            let (page, next) = parse_table_page(&text)?;
            match page {
                TableResult::Table(page) if objects.is_none() => match &mut table {
                    Some(acc) => acc.rows.extend(page.rows),
                    None => table = Some(page),
                },
                TableResult::Objects(page) if table.is_none() => match &mut objects {
                    Some(acc) => acc.extend(page),
                    None => objects = Some(page),
                },
                // Mixed Table/JSON pages: restart as plain JSON.
                _ => {
                    return Ok(TableResult::Objects(
                        self.list_json(gvr, namespace, selector, field_selector)
                            .await?,
                    ));
                }
            }
            cont = advance_continue(&mut seen_cont, next)?;
            if cont.is_none() {
                break;
            }
        }
        Ok(match (table, objects) {
            (Some(table), _) => TableResult::Table(table),
            (_, Some(objects)) => TableResult::Objects(objects),
            _ => TableResult::Objects(Vec::new()),
        })
    }

    /// Single-object `get` as a server-rendered Table (#54), with
    /// the same JSON fallback as `list_table`. A 404 stays a 404.
    pub async fn get_table(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        name: &str,
    ) -> Result<TableResult> {
        let path = gvr.object_path(namespace, name);
        let text = match self.request_text_accept(&path, TABLE_ACCEPT).await {
            Ok(text) => text,
            Err(e) if is_table_unsupported(&e) => {
                return Ok(TableResult::Objects(vec![
                    self.get(gvr, namespace, name).await?,
                ]));
            }
            Err(e) => return Err(e),
        };
        Ok(parse_table_page(&text)?.0)
    }

    /// List a collection. `namespace: None` = cluster scope / all namespaces.
    pub async fn list(&self, gvr: &Gvr, namespace: Option<&str>) -> Result<Vec<Value>> {
        Ok(self.list_with_rv(gvr, namespace).await?.0)
    }

    /// List plus the collection resourceVersion, for starting a watch.
    pub async fn list_with_rv(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
    ) -> Result<(Vec<Value>, Option<String>)> {
        self.list_with_rv_selectors(gvr, namespace, None, None)
            .await
    }

    /// List + resourceVersion with label/field selectors (#156).
    pub async fn list_with_rv_selectors(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: Option<&str>,
        field_selector: Option<&str>,
    ) -> Result<(Vec<Value>, Option<String>)> {
        let mut items = Vec::new();
        let mut rv = None;
        let mut cont: Option<String> = None;
        let mut seen_cont = std::collections::HashSet::new();
        loop {
            let mut path = Self::list_path(gvr, namespace, selector, field_selector, None);
            if let Some(token) = &cont {
                path.push_str(&format!("&continue={}", url_encode(token)));
            }
            let doc = self.request_json(Method::GET, &path, None).await?;
            let page = ListResponse::parse(&doc);
            if rv.is_none() {
                rv = page.metadata.resource_version.clone();
            }
            let next = page.cont();
            if let Some(page_items) = page.items {
                items.extend(page_items);
            }
            cont = advance_continue(&mut seen_cont, next)?;
            if cont.is_none() {
                break;
            }
        }
        Ok((items, rv))
    }

    /// Count via limit=1 + remainingItemCount (no full list).
    pub async fn count(&self, gvr: &Gvr, namespace: Option<&str>) -> Result<usize> {
        let path = format!("{}?limit=1", gvr.collection_path(namespace));
        let doc = self.request_json(Method::GET, &path, None).await?;
        let page = ListResponse::parse(&doc);
        let n = page.items.as_ref().map_or(0, Vec::len);
        Ok(n + page.metadata.remaining_item_count.unwrap_or(0).max(0) as usize)
    }

    /// PartialObjectMetadataList: names/namespaces only, no
    /// spec/data over the wire. Falls back to full list if the
    /// server ignores the Accept (items still parse the same).
    pub async fn list_metadata(&self, gvr: &Gvr, namespace: Option<&str>) -> Result<Vec<Value>> {
        self.list_metadata_selector(gvr, namespace, None).await
    }

    pub async fn list_metadata_selector(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: Option<&str>,
    ) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut cont: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        loop {
            let path = Self::list_path(gvr, namespace, selector, None, cont.as_deref());
            let text = self.request_text_accept(&path,
                "application/json;as=PartialObjectMetadataList;v=v1;g=meta.k8s.io,application/json").await?;
            let doc: Value = serde_json::from_str(&text)?;
            let page = ListResponse::parse(&doc);
            let next = page.cont();
            if let Some(pi) = page.items {
                items.extend(pi);
            }
            cont = advance_continue(&mut seen, next)?;
            if cont.is_none() {
                break;
            }
        }
        Ok(items)
    }

    /// Watch a collection from a resourceVersion. Yields one
    /// JSON watch event per item
    /// (`{"type":"ADDED|MODIFIED|DELETED|ERROR",...}`), each
    /// capped at `MAX_WATCH_EVENT_BYTES`: an oversized event is
    /// an `Err` item ending the stream, and callers relist
    /// instead of buffering it unbounded.
    pub async fn watch_stream(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        resource_version: &str,
    ) -> Result<impl futures::Stream<Item = std::io::Result<String>> + Send + Unpin + 'static> {
        self.watch_stream_selectors(gvr, namespace, resource_version, None, None)
            .await
    }

    pub async fn watch_stream_selectors(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        resource_version: &str,
        selector: Option<&str>,
        field_selector: Option<&str>,
    ) -> Result<impl futures::Stream<Item = std::io::Result<String>> + Send + Unpin + 'static> {
        let mut path = format!(
            "{}?watch=true&resourceVersion={}&allowWatchBookmarks=true",
            gvr.collection_path(namespace),
            url_encode(resource_version)
        );
        if let Some(sel) = selector.filter(|s| !s.is_empty()) {
            path.push_str(&format!("&labelSelector={}", url_encode(sel)));
        }
        if let Some(sel) = field_selector.filter(|s| !s.is_empty()) {
            path.push_str(&format!("&fieldSelector={}", url_encode(sel)));
        }
        let req = Request::builder()
            .method(Method::GET)
            .uri(&path)
            .header("accept", "application/json")
            .body(Vec::new())?;
        let stream = self
            .request_stream_capped(req)
            .await
            .map_err(|e| anyhow!("watch {}: {e}", gvr.resource))?;
        Ok(capped_lines(stream, MAX_WATCH_EVENT_BYTES, LineCap::Error))
    }

    /// List + Watch until `check(items)` holds or `deadline`
    /// passes (`Ok(false)`). Replaces sleep-poll GET loops
    /// (wait/delete/rollout/drain/helm uninstall): one list,
    /// then watch events upsert/remove in place; ERROR/410 or
    /// a dropped stream relists (with a short pause, which is
    /// also the poll fallback for servers without watch).
    pub async fn watch_until<F>(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: Option<&str>,
        field_selector: Option<&str>,
        deadline: Option<std::time::Instant>,
        mut check: F,
    ) -> Result<bool>
    where
        F: FnMut(&[Value]) -> bool,
    {
        use futures::StreamExt;
        let mut first = true;
        loop {
            if !first && deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                return Ok(false);
            }
            first = false;
            // First list always runs: --timeout=0 is a
            // single-shot check, not an instant timeout.
            let (mut items, rv) = self
                .list_with_rv_selectors(gvr, namespace, selector, field_selector)
                .await?;
            let mut index: std::collections::HashMap<(String, String), usize> =
                std::collections::HashMap::with_capacity(items.len());
            for (slot, obj) in items.iter().enumerate() {
                index.entry(watch_key(obj)).or_insert(slot);
            }
            if check(&items) {
                return Ok(true);
            }
            if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                return Ok(false);
            }
            let stream = self
                .watch_stream_selectors(
                    gvr,
                    namespace,
                    rv.as_deref().unwrap_or("0"),
                    selector,
                    field_selector,
                )
                .await;
            let mut stream = match stream {
                Ok(stream) => stream,
                Err(_) => {
                    // No watch (aggregated API / RBAC): poll
                    // fallback at the old cadence.
                    let pause = deadline.map_or(std::time::Duration::from_millis(500), |d| {
                        d.saturating_duration_since(std::time::Instant::now())
                            .min(std::time::Duration::from_millis(500))
                    });
                    tokio::time::sleep(pause).await;
                    continue;
                }
            };
            loop {
                let next = match deadline {
                    Some(d) => {
                        let remaining = d.saturating_duration_since(std::time::Instant::now());
                        if remaining.is_zero() {
                            return Ok(false);
                        }
                        match tokio::time::timeout(remaining, stream.next()).await {
                            Ok(next) => next,
                            Err(_) => return Ok(false),
                        }
                    }
                    None => stream.next().await,
                };
                let Some(line) = next else { break };
                let Ok(line) = line else { break };
                let Ok(event) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                // BOOKMARK: no state change, no check.
                if event.get("type").and_then(Value::as_str) == Some("BOOKMARK") {
                    continue;
                }
                if !apply_watch_event(&mut items, &mut index, &event)? {
                    break;
                }
                if check(&items) {
                    return Ok(true);
                }
            }
            // Stream ended: brief pause before relist so a
            // server closing watches instantly cannot spin.
            let pause = deadline.map_or(std::time::Duration::from_millis(200), |d| {
                d.saturating_duration_since(std::time::Instant::now())
                    .min(std::time::Duration::from_millis(200))
            });
            tokio::time::sleep(pause).await;
        }
    }

    pub async fn get(&self, gvr: &Gvr, namespace: Option<&str>, name: &str) -> Result<Value> {
        self.request_json(Method::GET, &gvr.object_path(namespace, name), None)
            .await
    }

    /// Paginated list following `continue` tokens; `query` is the
    /// selector parameter (already encoded), without limit/continue.
    pub(crate) async fn list_paginated(&self, base: &str, query: &str) -> Result<Vec<Value>> {
        let mut items = Vec::new();
        let mut cont: Option<String> = None;
        let mut seen_cont = std::collections::HashSet::new();
        loop {
            let mut path = format!("{base}?{query}&limit=1000");
            if let Some(token) = &cont {
                path.push_str(&format!("&continue={}", url_encode(token)));
            }
            let doc = self.request_json(Method::GET, &path, None).await?;
            let page = ListResponse::parse(&doc);
            let next = page.cont();
            if let Some(page_items) = page.items {
                items.extend(page_items);
            }
            cont = advance_continue(&mut seen_cont, next)?;
            if cont.is_none() {
                break;
            }
        }
        Ok(items)
    }

    /// List with a field selector (e.g. pods on a node, events for an object).
    pub async fn list_field_selector(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: &str,
    ) -> Result<Vec<Value>> {
        self.list_paginated(
            &gvr.collection_path(namespace),
            &format!("fieldSelector={}", url_encode(selector)),
        )
        .await
    }

    pub async fn list_label_selector(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        selector: &str,
    ) -> Result<Vec<Value>> {
        self.list_paginated(
            &gvr.collection_path(namespace),
            &format!("labelSelector={}", url_encode(selector)),
        )
        .await
    }

    /// Create an object in a collection.
    pub async fn create(&self, gvr: &Gvr, namespace: Option<&str>, object: Value) -> Result<Value> {
        self.request_json(Method::POST, &gvr.collection_path(namespace), Some(object))
            .await
    }

    /// Force delete (grace period 0) — k9s "kill".
    pub async fn kill(&self, gvr: &Gvr, namespace: Option<&str>, name: &str) -> Result<()> {
        let body = serde_json::json!({
            "kind": "DeleteOptions",
            "apiVersion": "v1",
            "gracePeriodSeconds": 0,
            "propagationPolicy": "Background"
        });
        self.request_json(
            Method::DELETE,
            &gvr.object_path(namespace, name),
            Some(body),
        )
        .await?;
        Ok(())
    }

    /// Evict a pod (drain).
    pub async fn evict_pod(&self, namespace: &str, pod: &str) -> Result<()> {
        self.evict_pod_grace(namespace, pod, None).await
    }

    pub async fn evict_pod_grace(
        &self,
        namespace: &str,
        pod: &str,
        grace_period: Option<i64>,
    ) -> Result<()> {
        let mut body = serde_json::json!({
            "kind": "Eviction",
            "apiVersion": "policy/v1",
            "metadata": {"name": pod, "namespace": namespace}
        });
        if let Some(grace) = grace_period {
            body["deleteOptions"] = serde_json::json!({"gracePeriodSeconds": grace});
        }
        let path = format!(
            "/api/v1/namespaces/{}/pods/{}/eviction",
            encode_segment(namespace),
            encode_segment(pod)
        );
        self.request_json(Method::POST, &path, Some(body)).await?;
        Ok(())
    }

    pub async fn delete(&self, gvr: &Gvr, namespace: Option<&str>, name: &str) -> Result<()> {
        self.delete_with_policy(gvr, namespace, name, "Background")
            .await
    }

    pub async fn delete_with_policy(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        name: &str,
        propagation_policy: &str,
    ) -> Result<()> {
        self.delete_with_options(gvr, namespace, name, Some(propagation_policy), false)
            .await
    }

    /// Delete with explicit propagation policy (`None` omits the
    /// field) and optional force (grace period 0) (#153).
    pub async fn delete_with_options(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        name: &str,
        propagation_policy: Option<&str>,
        force: bool,
    ) -> Result<()> {
        let mut body = serde_json::json!({
            "kind": "DeleteOptions",
            "apiVersion": "v1",
        });
        if let Some(policy) = propagation_policy {
            body["propagationPolicy"] = serde_json::json!(policy);
        }
        if force {
            body["gracePeriodSeconds"] = serde_json::json!(0);
        }
        self.request_json(
            Method::DELETE,
            &gvr.object_path(namespace, name),
            Some(body),
        )
        .await?;
        Ok(())
    }

    /// SelfSubjectAccessReview: may the current user `verb` the
    /// resource (cluster-wide when `namespace` is empty)? (#153)
    pub async fn can_i(
        &self,
        verb: &str,
        group: &str,
        resource: &str,
        namespace: &str,
    ) -> Result<bool> {
        let body = serde_json::json!({
            "apiVersion": "authorization.k8s.io/v1",
            "kind": "SelfSubjectAccessReview",
            "spec": {"resourceAttributes": {
                "verb": verb,
                "group": group,
                "resource": resource,
                "namespace": namespace,
            }}
        });
        let resp = self
            .request_json(
                Method::POST,
                "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews",
                Some(body),
            )
            .await?;
        Ok(crate::types::SelfSubjectAccessReview::parse(&resp)
            .status
            .allowed
            .unwrap_or(false))
    }

    /// Replace an object (edit flow). Caller supplies the full object
    /// including metadata.resourceVersion.
    pub async fn replace(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        name: &str,
        object: Value,
    ) -> Result<Value> {
        self.request_json(Method::PUT, &gvr.object_path(namespace, name), Some(object))
            .await
    }

    /// Strategic-merge style patch via JSON merge patch.
    pub async fn merge_patch(
        &self,
        gvr: &Gvr,
        namespace: Option<&str>,
        name: &str,
        patch: Value,
    ) -> Result<Value> {
        let req = Request::builder()
            .method(Method::PATCH)
            .uri(gvr.object_path(namespace, name))
            .header("accept", "application/json")
            .header("content-type", "application/merge-patch+json")
            .body(serde_json::to_vec(&patch)?)?;
        let bytes = self.send_capped(req).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }
}
