// SPDX-License-Identifier: Apache-2.0
//! Typed projections for core Kubernetes objects (#85).
//!
//! The generic engine stays `serde_json::Value`-based (CRDs are
//! schemaless), but well-known shapes get Deserialize structs so
//! field names are checked at compile time instead of being
//! stringly-typed `.get("deprecatedLastTimestamp")` lookups.
//! Borrowed `&str` fields deserialize straight out of a `&Value`
//! with no clone: `Event::deserialize(value)`.

use serde::Deserialize;
use serde_json::Value;

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ObjectMeta<'a> {
    pub name: Option<&'a str>,
    pub namespace: Option<&'a str>,
    pub creation_timestamp: Option<&'a str>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ObjectRef<'a> {
    pub kind: Option<&'a str>,
    pub name: Option<&'a str>,
    pub namespace: Option<&'a str>,
}

/// Both core `v1/Event` and `events.k8s.io/v1` shapes; deprecated
/// fields serialize as explicit null, hence Option everywhere.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Event<'a> {
    pub message: Option<&'a str>,
    pub note: Option<&'a str>,
    #[serde(borrow)]
    pub involved_object: Option<ObjectRef<'a>>,
    #[serde(borrow)]
    pub regarding: Option<ObjectRef<'a>>,
    pub count: Option<u64>,
    pub deprecated_count: Option<u64>,
    #[serde(borrow)]
    pub series: Option<EventSeries<'a>>,
    pub last_timestamp: Option<&'a str>,
    pub deprecated_last_timestamp: Option<&'a str>,
    pub event_time: Option<&'a str>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EventSeries<'a> {
    pub count: Option<u64>,
    pub last_observed_time: Option<&'a str>,
}

impl<'a> Event<'a> {
    pub fn parse(v: &'a Value) -> Option<Self> {
        Self::deserialize(v).ok()
    }
    pub fn message(&self) -> Option<&'a str> {
        self.message.or(self.note)
    }
    pub fn object(&self) -> (Option<&'a str>, Option<&'a str>) {
        let o = self.involved_object.as_ref().or(self.regarding.as_ref());
        (o.and_then(|o| o.kind), o.and_then(|o| o.name))
    }
    pub fn count(&self) -> u64 {
        self.count
            .or(self.deprecated_count)
            .or_else(|| self.series.as_ref().and_then(|s| s.count))
            .unwrap_or(1)
    }
    pub fn last_seen(&self) -> Option<&'a str> {
        self.last_timestamp
            .or(self.deprecated_last_timestamp)
            .or_else(|| self.series.as_ref().and_then(|s| s.last_observed_time))
            .or(self.event_time)
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Pod<'a> {
    #[serde(borrow)]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow)]
    pub spec: PodSpec<'a>,
    #[serde(borrow)]
    pub status: PodStatus<'a>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PodSpec<'a> {
    pub node_name: Option<&'a str>,
    #[serde(borrow)]
    pub containers: Vec<Container<'a>>,
    #[serde(borrow)]
    pub init_containers: Vec<Container<'a>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Container<'a> {
    pub name: Option<&'a str>,
    pub image: Option<&'a str>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PodStatus<'a> {
    pub phase: Option<&'a str>,
    pub pod_ip: Option<&'a str>,
    pub host_ip: Option<&'a str>,
    #[serde(borrow)]
    pub container_statuses: Vec<ContainerStatus<'a>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ContainerStatus<'a> {
    pub name: Option<&'a str>,
    pub ready: bool,
    pub restart_count: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Node<'a> {
    #[serde(borrow)]
    pub metadata: ObjectMeta<'a>,
    #[serde(borrow)]
    pub spec: NodeSpec<'a>,
    #[serde(borrow)]
    pub status: NodeStatus<'a>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeSpec<'a> {
    pub unschedulable: bool,
    pub provider_id: Option<&'a str>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NodeStatus<'a> {
    #[serde(borrow)]
    pub conditions: Vec<Condition<'a>>,
    #[serde(borrow)]
    pub addresses: Vec<NodeAddress<'a>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Condition<'a> {
    #[serde(rename = "type")]
    pub type_: Option<&'a str>,
    #[serde(borrow)]
    pub status: Option<&'a str>,
    pub reason: Option<&'a str>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct NodeAddress<'a> {
    #[serde(rename = "type")]
    pub type_: Option<&'a str>,
    pub address: Option<&'a str>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Deployment<'a> {
    #[serde(borrow)]
    pub metadata: ObjectMeta<'a>,
    pub spec: DeploymentSpec,
    pub status: DeploymentStatus,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct DeploymentSpec {
    pub replicas: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DeploymentStatus {
    pub replicas: Option<i64>,
    pub ready_replicas: Option<i64>,
    pub available_replicas: Option<i64>,
    pub updated_replicas: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Job<'a> {
    #[serde(borrow)]
    pub metadata: ObjectMeta<'a>,
    pub status: JobStatus,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct JobStatus {
    pub active: Option<i64>,
    pub succeeded: Option<i64>,
    pub failed: Option<i64>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Secret<'a> {
    #[serde(borrow)]
    pub metadata: ObjectMeta<'a>,
    #[serde(rename = "type")]
    pub type_: Option<&'a str>,
    pub data: Option<serde_json::Map<String, Value>>,
}

/// Server-side `as=Table` response projection.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Table {
    pub column_definitions: Vec<TableColumn>,
    pub rows: Vec<TableRow>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TableColumn {
    pub name: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub format: String,
    pub priority: i64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct TableRow {
    pub cells: Vec<Value>,
    pub object: Option<Value>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn typed_projections() {
        let ev = json!({"note":"hi","regarding":{"kind":"Pod","name":"p"},
            "deprecatedCount":null,"deprecatedLastTimestamp":null,
            "series":{"count":3,"lastObservedTime":"2026-01-02T00:00:00Z"}});
        let e = Event::parse(&ev).unwrap();
        assert_eq!(e.message(), Some("hi"));
        assert_eq!(e.object(), (Some("Pod"), Some("p")));
        assert_eq!(e.count(), 3);
        assert_eq!(e.last_seen(), Some("2026-01-02T00:00:00Z"));

        let pod = json!({"metadata":{"name":"p","namespace":"ns"},
            "spec":{"nodeName":"n1","containers":[{"name":"c","image":"nginx"}]},
            "status":{"phase":"Running","containerStatuses":[{"name":"c","ready":true,"restartCount":2}]}});
        let p: Pod = Pod::deserialize(&pod).unwrap();
        assert_eq!(p.metadata.name, Some("p"));
        assert_eq!(p.spec.containers[0].image, Some("nginx"));
        assert_eq!(p.status.container_statuses[0].restart_count, 2);

        let dep = json!({"spec":{"replicas":3},"status":{"readyReplicas":2}});
        let d: Deployment = Deployment::deserialize(&dep).unwrap();
        assert_eq!(d.spec.replicas, Some(3));
        assert_eq!(d.status.ready_replicas, Some(2));
    }
}
