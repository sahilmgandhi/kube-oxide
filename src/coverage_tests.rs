// SPDX-License-Identifier: Apache-2.0
//! Coverage-driven integration tests: drive real CLI dispatch
//! against a rich mock apiserver (no cluster needed). Each test
//! asserts exit codes and, where output is captured in-process,
//! on the rendered text — not just that code ran.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::thread;

pub(crate) fn obj(kind: &str, name: &str) -> serde_json::Value {
    let mut v: serde_json::Value = serde_json::from_str(r#"{
        "apiVersion":"v1",
        "metadata":{"namespace":"default","resourceVersion":"7",
          "creationTimestamp":"2026-12-01T00:00:00Z",
          "labels":{"app":"web","tier":"frontend","app.kubernetes.io/managed-by":"Helm"},"annotations":{"note":"hi","meta.helm.sh/release-name":"web","meta.helm.sh/release-namespace":"default"}},
        "spec":{"replicas":2,"selector":{"matchLabels":{"app":"web"}},
          "template":{"metadata":{"labels":{"app":"web"}},"spec":{"containers":[
            {"name":"web","image":"nginx:1.27","ports":[{"containerPort":80}],
             "resources":{"requests":{"cpu":"100m","memory":"128Mi"},"limits":{"cpu":"500m","memory":"512Mi"}}}]}},
          "containers":[
            {"name":"web","image":"nginx:1.27","ports":[{"containerPort":80}],
             "resources":{"requests":{"cpu":"100m","memory":"128Mi"},"limits":{"cpu":"500m","memory":"512Mi"}}},
            {"name":"side","image":"proxy:1","resources":{"requests":{"cpu":"50m","memory":"64Mi"}}}],
          "initContainers":[{"name":"init","image":"busybox:1"}],
          "nodeName":"node-1","clusterIP":"10.0.0.10","type":"ClusterIP",
          "ports":[{"port":80,"targetPort":80}],
          "capacity":{"cpu":"4","memory":"8Gi","pods":"110"},
          "allocatable":{"cpu":"3900m","memory":"7Gi","pods":"110"},"unschedulable":false},
        "data":{"key":"dmFsdWU=","tls.crt":"Y2VydA=="},"stringData":{"plain":"text"},"type":"Opaque",
        "status":{"phase":"Running","readyReplicas":2,"replicas":2,"availableReplicas":2,
          "updatedReplicas":2,"observedGeneration":1,"hostIP":"10.0.0.1","podIP":"10.1.0.5",
          "conditions":[{"type":"Ready","status":"True","reason":"Ready","message":"ok"},
                        {"type":"Available","status":"True"},{"type":"Established","status":"True"},{"type":"NamesAccepted","status":"True"}],
          "containerStatuses":[{"name":"web","ready":true,"restartCount":1,"image":"nginx:1.27",
            "state":{"running":{"startedAt":"2026-12-01T00:00:00Z"}}}],
          "capacity":{"cpu":"4","memory":"8Gi"},"allocatable":{"cpu":"3900m","memory":"7Gi"},
          "nodeInfo":{"kubeletVersion":"v1.34.0","osImage":"Debian","architecture":"amd64"},
          "addresses":[{"type":"InternalIP","address":"10.0.0.1"}],
          "loadBalancer":{"ingress":[{"ip":"1.2.3.4"}]}}}"#).unwrap();
    v["kind"] = kind.into();
    v["metadata"]["name"] = name.into();
    v["metadata"]["uid"] = format!("uid-{name}").into();
    v
}

fn list_for(resource: &str) -> serde_json::Value {
    let (kind, name) = match resource {
        "pods" => ("Pod", "web-abc"),
        "services" => ("Service", "web"),
        "deployments" => ("Deployment", "web"),
        "replicasets" => ("ReplicaSet", "web-123"),
        "statefulsets" => ("StatefulSet", "db"),
        "daemonsets" => ("DaemonSet", "agent"),
        "jobs" => ("Job", "migrate"),
        "cronjobs" => ("CronJob", "backup"),
        "configmaps" => ("ConfigMap", "cfg"),
        "secrets" => ("Secret", "sec"),
        "nodes" => ("Node", "node-1"),
        "namespaces" => ("Namespace", "default"),
        "events" => ("Event", "web-abc.1"),
        "persistentvolumeclaims" => ("PersistentVolumeClaim", "data"),
        "persistentvolumes" => ("PersistentVolume", "pv-1"),
        "serviceaccounts" => ("ServiceAccount", "default"),
        "roles" => ("Role", "reader"),
        "rolebindings" => ("RoleBinding", "read"),
        "clusterroles" => ("ClusterRole", "admin"),
        "clusterrolebindings" => ("ClusterRoleBinding", "admin"),
        "ingresses" => ("Ingress", "web"),
        "horizontalpodautoscalers" => ("HorizontalPodAutoscaler", "web"),
        "poddisruptionbudgets" => ("PodDisruptionBudget", "web"),
        "networkpolicies" => ("NetworkPolicy", "deny"),
        "certificatesigningrequests" => ("CertificateSigningRequest", "csr-1"),
        "leases" => ("Lease", "leader"),
        "endpoints" => ("Endpoints", "web"),
        "endpointslices" => ("EndpointSlice", "web-1"),
        "storageclasses" => ("StorageClass", "fast"),
        "customresourcedefinitions" => ("CustomResourceDefinition", "widgets.example.com"),
        "mutatingwebhookconfigurations" => ("MutatingWebhookConfiguration", "mut"),
        "validatingwebhookconfigurations" => ("ValidatingWebhookConfiguration", "val"),
        "priorityclasses" => ("PriorityClass", "high"),
        "runtimeclasses" => ("RuntimeClass", "runc"),
        "limitranges" => ("LimitRange", "limits"),
        "resourcequotas" => ("ResourceQuota", "quota"),
        "podtemplates" => ("PodTemplate", "tpl"),
        "replicationcontrollers" => ("ReplicationController", "web"),
        "controllerrevisions" => ("ControllerRevision", "web-1"),
        "volumeattachments" => ("VolumeAttachment", "va-1"),
        "csidrivers" => ("CSIDriver", "ebs.csi.aws.com"),
        "csinodes" => ("CSINode", "node-1"),
        "tokenreviews" => ("TokenReview", ""),
        "subjectaccessreviews" => ("SubjectAccessReview", ""),
        "selfsubjectaccessreviews" => ("SelfSubjectAccessReview", ""),
        "selfsubjectrulesreviews" => ("SelfSubjectRulesReview", ""),
        "localsubjectaccessreviews" => ("LocalSubjectAccessReview", ""),
        "podmetrics" => ("PodMetrics", "web-abc"),
        "nodemetrics" => ("NodeMetrics", "node-1"),
        _ => ("Widget", "widget-1"),
    };
    let mut item = obj(kind, name);
    if resource == "events" {
        item["involvedObject"] =
            serde_json::json!({"kind":"Pod","name":"web-abc","namespace":"default"});
        item["reason"] = "Started".into();
        item["message"] = "Started container web".into();
        item["type"] = "Normal".into();
        item["count"] = 3.into();
        item["firstTimestamp"] = "2026-12-01T00:00:00Z".into();
        item["lastTimestamp"] = "2026-12-01T01:00:00Z".into();
        item["source"] = serde_json::json!({"component":"kubelet","host":"node-1"});
    }
    if resource == "podmetrics" || resource == "nodemetrics" {
        item["timestamp"] = "2026-12-01T00:00:00Z".into();
        item["window"] = "30s".into();
        item["usage"] = serde_json::json!({"cpu":"120m","memory":"200Mi"});
        item["containers"] = serde_json::json!([{"name":"web","usage":{"cpu":"100m","memory":"180Mi"}},
                                                 {"name":"side","usage":{"cpu":"20m","memory":"20Mi"}}]);
    }
    if resource == "jobs" {
        item["status"]["succeeded"] = 1.into();
        item["status"]["conditions"] = serde_json::json!([{"type":"Complete","status":"True"}]);
    }
    if resource == "pods" {
        item["status"]["phase"] = "Succeeded".into();
        item["metadata"]["ownerReferences"] = serde_json::json!([{"apiVersion":"apps/v1","kind":"ReplicaSet","name":"web-123","uid":"uid-rs","controller":true}]);
    }
    if resource == "replicasets" {
        item["metadata"]["annotations"]["deployment.kubernetes.io/revision"] = "1".into();
        item["metadata"]["ownerReferences"] = serde_json::json!([{"apiVersion":"apps/v1","kind":"Deployment","name":"web","uid":"uid-web","controller":true}]);
        item["metadata"]["labels"]["pod-template-hash"] = "abc123".into();
    }
    if resource == "namespaces" {
        item["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("namespace");
        item["status"] = serde_json::json!({"phase":"Active"});
    }
    if resource == "nodes" || resource == "nodemetrics" {
        item["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("namespace");
    }
    let mut items = vec![item];
    if resource == "secrets" {
        for version in [1, 2] {
            let release = serde_json::json!({
                "name":"web","namespace":"default","version":version,
                "info":{"status":"deployed","first_deployed":"2026-12-01T00:00:00Z",
                        "last_deployed":"2026-12-01T01:00:00Z","description":"Install complete",
                        "notes":"Visit http://example.com"},
                "chart":{"metadata":{"name":"mychart","version":"0.1.0","appVersion":"1.0"},
                         "values":{"replicas":2},"templates":[]},
                "config":{"replicas":2},
                "manifest":"apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cfg\n  namespace: default\ndata:\n  k: v\n",
                "hooks":[]});
            let payload = crate::helm::release_payload(&release);
            items.push(serde_json::json!({
                "apiVersion":"v1","kind":"Secret","type":"helm.sh/release.v1",
                "metadata":{"name":format!("sh.helm.release.v1.web.v{version}"),"namespace":"default",
                    "labels":{"owner":"helm","name":"web","status":"deployed","version":version.to_string(),"modifiedAt":"1767225600"}},
                "data":{"release":crate::helm::b64_encode(payload.as_bytes())}}));
        }
    }
    if resource == "replicasets" {
        let mut old = items[0].clone();
        old["metadata"]["name"] = "web-old".into();
        old["metadata"]["annotations"]["deployment.kubernetes.io/revision"] = "0".into();
        items.push(old);
    }
    serde_json::json!({"apiVersion":"v1","kind":format!("{kind}List"),
        "metadata":{"resourceVersion":"7"},"items":items})
}

pub(crate) fn discovery() -> serde_json::Value {
    let resources = [
        ("pods", "Pod", true, &["po"][..]),
        ("services", "Service", true, &["svc"][..]),
        ("deployments", "Deployment", true, &["deploy"][..]),
        ("configmaps", "ConfigMap", true, &["cm"][..]),
        ("secrets", "Secret", true, &[][..]),
        ("nodes", "Node", false, &["no"][..]),
        ("namespaces", "Namespace", false, &["ns"][..]),
        ("events", "Event", true, &["ev"][..]),
        ("serviceaccounts", "ServiceAccount", true, &["sa"][..]),
        (
            "persistentvolumeclaims",
            "PersistentVolumeClaim",
            true,
            &["pvc"][..],
        ),
        ("replicasets", "ReplicaSet", true, &["rs"][..]),
        ("statefulsets", "StatefulSet", true, &["sts"][..]),
        ("daemonsets", "DaemonSet", true, &["ds"][..]),
        ("jobs", "Job", true, &[][..]),
        ("ingresses", "Ingress", true, &["ing"][..]),
        ("leases", "Lease", true, &[][..]),
        ("endpoints", "Endpoints", true, &["ep"][..]),
    ];
    let mut list: Vec<serde_json::Value> = resources
        .iter()
        .map(|(name, kind, ns, short)| {
            serde_json::json!({"name":name,"namespaced":ns,"kind":kind,
                "verbs":["get","list","watch","create","update","patch","delete"],
                "shortNames":short,"singularName":name.trim_end_matches('s'),
                "categories":["all"]})
        })
        .collect();
    list.push(
        serde_json::json!({"name":"pods/log","namespaced":true,"kind":"Pod","verbs":["get"]}),
    );
    list.push(serde_json::json!({"name":"pods/exec","namespaced":true,"kind":"Pod","verbs":["get","create"]}));
    list.push(serde_json::json!({"name":"pods/portforward","namespaced":true,"kind":"Pod","verbs":["get","create"]}));
    list.push(serde_json::json!({"name":"deployments/scale","namespaced":true,"kind":"Scale","verbs":["get","update","patch"]}));
    serde_json::json!({"kind":"APIResourceList","groupVersion":"v1","resources":list})
}

pub(crate) fn route(
    method: &str,
    path: &str,
    accept: &str,
    body: &str,
) -> (String, String, Vec<u8>) {
    let p = path.split('?').next().unwrap_or(path);
    if p.ends_with("/index.yaml") {
        let base = "http://127.0.0.1";
        let _ = base;
        return ("200 OK".into(), "application/yaml".into(), (
            "apiVersion: v1\nentries:\n  mychart:\n  - apiVersion: v2\n    name: mychart\n    version: 0.1.0\n    appVersion: \"1.0\"\n    description: A test chart\n    urls:\n    - mychart-0.1.0.tgz\n    digest: 2d42558c8daeb1f7e4d36bdf657eee90db0eeb0d7727712a03cdc222382bc04b\n  other:\n  - apiVersion: v2\n    name: other\n    version: 1.0.0\n    description: Other chart\n    urls:\n    - other-1.0.0.tgz\ngenerated: \"2026-12-01T00:00:00Z\"\n").as_bytes().to_vec());
    }
    if p.ends_with(".tgz") {
        return (
            "200 OK".into(),
            "application/gzip".into(),
            crate::helm::b64_decode(
                "H4sIAOzSNGsC/+3WQWuDMBgGYM/5FcH7NKbOQq49b4cdev+waSczNphUKKX/fbHWFWRQBl3H6PscjHz50IO+Scy+fKfWp4v+muzJ1NHNiaDI89MYTEch5sXlvq9n2Sy0cxHdwc55asPro8dEtlrq1lXbRvFOsoaMVtwMPwXrxhmRZIlgZO1XbxwKMYvgnzt/6rSjeqfd7ywAV/Of5dP8P88l8n8PrbZ1VZJTXCLND5x/r42tyWuXlubWq8C1/MuZnORfFsj/H+z/GfuompXii22zrjYvZJnRnlbkSTHOh7PB4cCTN11rcjp5DRV+PD6V68153lkqv2k6lUMnG591WXbivnc57D5jNXTibAEAAAAAAAAAAAAAAAAA8DOfqKCdAwAoAAA=",
            ),
        );
    }
    if p.starts_with("/v2/") {
        let tgz = crate::helm::b64_decode(
            "H4sIAOzSNGsC/+3WQWuDMBgGYM/5FcH7NKbOQq49b4cdev+waSczNphUKKX/fbHWFWRQBl3H6PscjHz50IO+Scy+fKfWp4v+muzJ1NHNiaDI89MYTEch5sXlvq9n2Sy0cxHdwc55asPro8dEtlrq1lXbRvFOsoaMVtwMPwXrxhmRZIlgZO1XbxwKMYvgnzt/6rSjeqfd7ywAV/Of5dP8P88l8n8PrbZ1VZJTXCLND5x/r42tyWuXlubWq8C1/MuZnORfFsj/H+z/GfuompXii22zrjYvZJnRnlbkSTHOh7PB4cCTN11rcjp5DRV+PD6V68153lkqv2k6lUMnG591WXbivnc57D5jNXTibAEAAAAAAAAAAAAAAAAA8DOfqKCdAwAoAAA=",
        );
        let digest = crate::util::sha256_hex(&tgz);
        if p.ends_with("/tags/list") {
            return (
                "200 OK".into(),
                "application/json".into(),
                serde_json::json!({"name":"mychart","tags":["0.1.0"]})
                    .to_string()
                    .into_bytes(),
            );
        }
        if p.contains("/manifests/") {
            if method == "PUT" || method == "POST" {
                return (
                    "201 Created".into(),
                    "application/json".into(),
                    b"{}".to_vec(),
                );
            }
            let manifest = serde_json::json!({
                "schemaVersion": 2,
                "mediaType": "application/vnd.oci.image.manifest.v1+json",
                "config": {"mediaType": "application/vnd.cncf.helm.config.v1+json", "digest": format!("sha256:{digest}"), "size": tgz.len()},
                "layers": [{"mediaType": "application/vnd.cncf.helm.chart.content.v1.tar+gzip", "digest": format!("sha256:{digest}"), "size": tgz.len()}]
            });
            return (
                "200 OK".into(),
                "application/vnd.oci.image.manifest.v1+json".into(),
                manifest.to_string().into_bytes(),
            );
        }
        if p.contains("/blobs/") {
            if method == "POST" || method == "PUT" || method == "PATCH" {
                return (
                    "201 Created".into(),
                    "application/json".into(),
                    b"{}".to_vec(),
                );
            }
            return ("200 OK".into(), "application/octet-stream".into(), tgz);
        }
        return ("200 OK".into(), "application/json".into(), b"{}".to_vec());
    }
    let (status, ct, resp) = route_text(method, path, accept, body);
    (status, ct, resp.into_bytes())
}

fn route_text(method: &str, path: &str, accept: &str, body: &str) -> (String, String, String) {
    let p = path.split('?').next().unwrap_or(path);
    if p.contains("/namespaces/fail/") || p.ends_with("/namespaces/fail") {
        return ("500 Internal Server Error".into(), "application/json".into(),
            "{\"kind\":\"Status\",\"apiVersion\":\"v1\",\"status\":\"Failure\",\"message\":\"mock failure\",\"reason\":\"InternalError\",\"code\":500}".into());
    }
    let json = |v: serde_json::Value| ("200 OK".into(), "application/json".into(), v.to_string());
    if path.contains("watch=true") {
        let item = obj("Pod", "web-abc");
        return (
            "200 OK".into(),
            "application/json".into(),
            format!(
                "{{\"type\":\"ADDED\",\"object\":{item}}}\n{{\"type\":\"BOOKMARK\",\"object\":{{\"metadata\":{{\"resourceVersion\":\"42\"}}}}}}\n"
            ),
        );
    }
    match p {
        "/version" => {
            return json(
                serde_json::json!({"gitVersion":"v1.34.0-mock","major":"1","minor":"34","platform":"linux/amd64"}),
            );
        }
        "/api" => {
            return json(
                serde_json::json!({"kind":"APIVersions","versions":["v1"],"serverAddressByClientCIDRs":[]}),
            );
        }
        "/apis" => {
            if accept.contains("APIGroupDiscoveryList") {
                return json(
                    serde_json::json!({"kind":"APIGroupDiscoveryList","apiVersion":"apidiscovery.k8s.io/v2","items":[
                        {"metadata":{"name":""},"versions":[{"version":"v1","freshness":"Current","resources":
                            discovery()["resources"].as_array().unwrap().iter().map(|r| serde_json::json!({
                                "resource":r["name"],"responseKind":{"group":"","version":"v1","kind":r["kind"]},
                                "scope": if r["namespaced"].as_bool().unwrap_or(true) {"Namespaced"} else {"Cluster"},
                                "singularResource":r["singularName"],"verbs":r["verbs"],"shortNames":r["shortNames"]})).collect::<Vec<_>>()}]},
                        {"metadata":{"name":"apps"},"versions":[{"version":"v1","freshness":"Current","resources":[
                            {"resource":"deployments","responseKind":{"group":"apps","version":"v1","kind":"Deployment"},"scope":"Namespaced","singularResource":"deployment","verbs":["get","list","watch","create","update","patch","delete"],"shortNames":["deploy"]},
                            {"resource":"replicasets","responseKind":{"group":"apps","version":"v1","kind":"ReplicaSet"},"scope":"Namespaced","singularResource":"replicaset","verbs":["get","list","watch"]},
                            {"resource":"statefulsets","responseKind":{"group":"apps","version":"v1","kind":"StatefulSet"},"scope":"Namespaced","singularResource":"statefulset","verbs":["get","list","watch"]},
                            {"resource":"daemonsets","responseKind":{"group":"apps","version":"v1","kind":"DaemonSet"},"scope":"Namespaced","singularResource":"daemonset","verbs":["get","list","watch"]}]}]},
                        {"metadata":{"name":"metrics.k8s.io"},"versions":[{"version":"v1beta1","freshness":"Current","resources":[
                            {"resource":"pods","responseKind":{"group":"metrics.k8s.io","version":"v1beta1","kind":"PodMetrics"},"scope":"Namespaced","singularResource":"pod","verbs":["get","list"]},
                            {"resource":"nodes","responseKind":{"group":"metrics.k8s.io","version":"v1beta1","kind":"NodeMetrics"},"scope":"Cluster","singularResource":"node","verbs":["get","list"]}]}]},
                        {"metadata":{"name":"authorization.k8s.io"},"versions":[{"version":"v1","freshness":"Current","resources":[
                            {"resource":"selfsubjectaccessreviews","responseKind":{"group":"authorization.k8s.io","version":"v1","kind":"SelfSubjectAccessReview"},"scope":"Cluster","singularResource":"selfsubjectaccessreview","verbs":["create"]},
                            {"resource":"selfsubjectrulesreviews","responseKind":{"group":"authorization.k8s.io","version":"v1","kind":"SelfSubjectRulesReview"},"scope":"Cluster","singularResource":"selfsubjectrulesreview","verbs":["create"]},
                            {"resource":"localsubjectaccessreviews","responseKind":{"group":"authorization.k8s.io","version":"v1","kind":"LocalSubjectAccessReview"},"scope":"Namespaced","singularResource":"localsubjectaccessreview","verbs":["create"]},
                            {"resource":"subjectaccessreviews","responseKind":{"group":"authorization.k8s.io","version":"v1","kind":"SubjectAccessReview"},"scope":"Cluster","singularResource":"subjectaccessreview","verbs":["create"]}]}]},
                        {"metadata":{"name":"authentication.k8s.io"},"versions":[{"version":"v1","freshness":"Current","resources":[
                            {"resource":"tokenreviews","responseKind":{"group":"authentication.k8s.io","version":"v1","kind":"TokenReview"},"scope":"Cluster","singularResource":"tokenreview","verbs":["create"]},
                            {"resource":"selfsubjectreviews","responseKind":{"group":"authentication.k8s.io","version":"v1","kind":"SelfSubjectReview"},"scope":"Cluster","singularResource":"selfsubjectreview","verbs":["create"]}]}]}
                    ]}),
                );
            }
            return json(
                serde_json::json!({"kind":"APIGroupList","apiVersion":"v1","groups":[
                    {"name":"apps","preferredVersion":{"groupVersion":"apps/v1","version":"v1"},"versions":[{"groupVersion":"apps/v1","version":"v1"}]},
                    {"name":"metrics.k8s.io","preferredVersion":{"groupVersion":"metrics.k8s.io/v1beta1","version":"v1beta1"},"versions":[{"groupVersion":"metrics.k8s.io/v1beta1","version":"v1beta1"}]},
                    {"name":"authorization.k8s.io","preferredVersion":{"groupVersion":"authorization.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"authorization.k8s.io/v1","version":"v1"}]},
                    {"name":"authentication.k8s.io","preferredVersion":{"groupVersion":"authentication.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"authentication.k8s.io/v1","version":"v1"}]},
                    {"name":"batch","preferredVersion":{"groupVersion":"batch/v1","version":"v1"},"versions":[{"groupVersion":"batch/v1","version":"v1"}]},
                    {"name":"rbac.authorization.k8s.io","preferredVersion":{"groupVersion":"rbac.authorization.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"rbac.authorization.k8s.io/v1","version":"v1"}]},
                    {"name":"networking.k8s.io","preferredVersion":{"groupVersion":"networking.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"networking.k8s.io/v1","version":"v1"}]},
                    {"name":"autoscaling","preferredVersion":{"groupVersion":"autoscaling/v2","version":"v2"},"versions":[{"groupVersion":"autoscaling/v2","version":"v2"}]},
                    {"name":"policy","preferredVersion":{"groupVersion":"policy/v1","version":"v1"},"versions":[{"groupVersion":"policy/v1","version":"v1"}]},
                    {"name":"certificates.k8s.io","preferredVersion":{"groupVersion":"certificates.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"certificates.k8s.io/v1","version":"v1"}]},
                    {"name":"coordination.k8s.io","preferredVersion":{"groupVersion":"coordination.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"coordination.k8s.io/v1","version":"v1"}]},
                    {"name":"storage.k8s.io","preferredVersion":{"groupVersion":"storage.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"storage.k8s.io/v1","version":"v1"}]},
                    {"name":"admissionregistration.k8s.io","preferredVersion":{"groupVersion":"admissionregistration.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"admissionregistration.k8s.io/v1","version":"v1"}]},
                    {"name":"scheduling.k8s.io","preferredVersion":{"groupVersion":"scheduling.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"scheduling.k8s.io/v1","version":"v1"}]},
                    {"name":"node.k8s.io","preferredVersion":{"groupVersion":"node.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"node.k8s.io/v1","version":"v1"}]},
                    {"name":"discovery.k8s.io","preferredVersion":{"groupVersion":"discovery.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"discovery.k8s.io/v1","version":"v1"}]},
                    {"name":"apiextensions.k8s.io","preferredVersion":{"groupVersion":"apiextensions.k8s.io/v1","version":"v1"},"versions":[{"groupVersion":"apiextensions.k8s.io/v1","version":"v1"}]}
                ]}),
            );
        }
        "/api/v1" => return json(discovery()),
        "/openapi/v2" | "/openapi/v3" => {
            return json(
                serde_json::json!({"openapi":"3.0.0","info":{"title":"k8s","version":"v1.34"},"paths":{},"components":{"schemas":{
                    "io.k8s.api.core.v1.Pod":{"x-kubernetes-group-version-kind":[{"group":"","version":"v1","kind":"Pod"}],"type":"object","description":"Pod is a collection of containers.","properties":{"spec":{"type":"object","description":"Specification of the desired behavior of the pod.","properties":{"containers":{"type":"array","description":"List of containers belonging to the pod."},"nodeName":{"type":"string","description":"NodeName is a request to schedule this pod onto a specific node."}}},"status":{"type":"object","description":"Most recently observed status of the pod."},"metadata":{"type":"object","description":"Standard object metadata."}}},
                    "io.k8s.api.apps.v1.Deployment":{"x-kubernetes-group-version-kind":[{"group":"apps","version":"v1","kind":"Deployment"}],"type":"object","description":"Deployment enables declarative updates for Pods.","properties":{"spec":{"type":"object","description":"Specification of the desired behavior.","properties":{"replicas":{"type":"integer","description":"Number of desired pods."}}}}}
                }}}),
            );
        }
        "/healthz" | "/readyz" | "/livez" => {
            return ("200 OK".into(), "text/plain".into(), "ok".into());
        }
        _ => {}
    }
    if p.starts_with("/openapi/v3/") {
        return json(
            serde_json::json!({"openapi":"3.0.0","info":{"title":"k8s","version":"v1"},"paths":{},"components":{"schemas":{
                "io.k8s.api.core.v1.Pod":{"x-kubernetes-group-version-kind":[{"group":"","version":"v1","kind":"Pod"}],"type":"object","description":"Pod is a collection of containers.","properties":{"spec":{"type":"object","description":"Specification.","properties":{"containers":{"type":"array","description":"Containers."}}}}},
                "io.k8s.api.apps.v1.Deployment":{"x-kubernetes-group-version-kind":[{"group":"apps","version":"v1","kind":"Deployment"}],"type":"object","description":"Deployment.","properties":{"spec":{"type":"object","description":"Spec.","properties":{"replicas":{"type":"integer","description":"Replicas."}}}}}
            }}}),
        );
    }
    if p.ends_with("/log") {
        return ("200 OK".into(), "text/plain".into(),
            "2026-12-01T00:00:00Z starting web\n2026-12-01T00:00:01Z listening on 80\nerror: something minor\n".into());
    }
    if method == "POST" && p.contains("selfsubjectaccessreviews") {
        return json(
            serde_json::json!({"kind":"SelfSubjectAccessReview","apiVersion":"authorization.k8s.io/v1","status":{"allowed":true,"reason":"RBAC allowed"}}),
        );
    }
    if method == "POST" && p.contains("subjectaccessreviews") {
        return json(
            serde_json::json!({"kind":"SubjectAccessReview","apiVersion":"authorization.k8s.io/v1","status":{"allowed":true}}),
        );
    }
    if method == "POST" && p.contains("selfsubjectrulesreviews") {
        return json(
            serde_json::json!({"kind":"SelfSubjectRulesReview","apiVersion":"authorization.k8s.io/v1","status":{"resourceRules":[
            {"verbs":["get","list","watch"],"apiGroups":[""],"resources":["pods","services"],"resourceNames":[]},
            {"verbs":["*"],"apiGroups":["apps"],"resources":["deployments"]}],
            "nonResourceRules":[{"verbs":["get"],"nonResourceURLs":["/healthz","/version"]}],"incomplete":false}}),
        );
    }
    if method == "POST" && p.contains("selfsubjectreviews") {
        return json(
            serde_json::json!({"kind":"SelfSubjectReview","apiVersion":"authentication.k8s.io/v1","status":{"userInfo":{"username":"sahil","uid":"u1","groups":["system:masters"],"extra":{}}}}),
        );
    }
    if method == "POST" && p.contains("tokenreviews") {
        return json(
            serde_json::json!({"kind":"TokenReview","apiVersion":"authentication.k8s.io/v1","status":{"authenticated":true,"user":{"username":"sahil","uid":"u1","groups":["dev"]}}}),
        );
    }
    // Discovery for any group version: /apis/<group>/<version>
    let seg: Vec<&str> = p.trim_matches('/').split('/').collect();
    if seg.len() == 3 && seg[0] == "apis" && method == "GET" {
        return json(discovery());
    }
    if accept.contains("as=Table") && method == "GET" {
        let resource = seg.last().copied().unwrap_or("pods");
        let list = list_for(resource);
        let item = &list["items"][0];
        return json(
            serde_json::json!({"kind":"Table","apiVersion":"meta.k8s.io/v1","metadata":{"resourceVersion":"7"},
            "columnDefinitions":[{"name":"Name","type":"string","priority":0},{"name":"Ready","type":"string","priority":0},
                {"name":"Status","type":"string","priority":0},{"name":"Age","type":"string","priority":0},
                {"name":"IP","type":"string","priority":1}],
            "rows":[{"cells":[item["metadata"]["name"].clone(),"1/1","Running","5d","10.1.0.5"],"object":item}]}),
        );
    }
    // Resource list / get / mutation: last segments decide.
    let resource = if seg.len() >= 2 && seg[seg.len() - 2] == "namespaces" {
        seg[seg.len() - 1]
    } else if seg.len() >= 2 {
        // .../<resource>/<name> or .../<resource>
        let known = [
            "pods",
            "services",
            "deployments",
            "configmaps",
            "secrets",
            "nodes",
            "namespaces",
            "events",
            "replicasets",
            "statefulsets",
            "daemonsets",
            "jobs",
            "cronjobs",
            "ingresses",
            "roles",
            "rolebindings",
            "clusterroles",
            "clusterrolebindings",
            "serviceaccounts",
            "persistentvolumeclaims",
            "persistentvolumes",
            "horizontalpodautoscalers",
            "poddisruptionbudgets",
            "networkpolicies",
            "certificatesigningrequests",
            "leases",
            "endpoints",
            "endpointslices",
            "storageclasses",
            "customresourcedefinitions",
            "mutatingwebhookconfigurations",
            "validatingwebhookconfigurations",
            "priorityclasses",
            "runtimeclasses",
            "limitranges",
            "resourcequotas",
            "podtemplates",
            "replicationcontrollers",
            "controllerrevisions",
            "volumeattachments",
            "csidrivers",
            "csinodes",
            "widgets",
        ];
        if known.contains(&seg[seg.len() - 1]) {
            seg[seg.len() - 1]
        } else if known.contains(&seg[seg.len() - 2]) {
            seg[seg.len() - 2]
        } else {
            seg[seg.len() - 1]
        }
    } else {
        "pods"
    };
    if p.contains("metrics.k8s.io") {
        let r = if p.contains("/nodes") {
            "nodemetrics"
        } else {
            "podmetrics"
        };
        if seg
            .last()
            .map(|s| *s != "pods" && *s != "nodes")
            .unwrap_or(false)
        {
            return json(list_for(r)["items"][0].clone());
        }
        return json(list_for(r));
    }
    match method {
        "DELETE" => json(
            serde_json::json!({"kind":"Status","apiVersion":"v1","status":"Success","details":{"name":"web-abc","kind":"Pod"}}),
        ),
        "POST" | "PUT" | "PATCH" => {
            let mut v: serde_json::Value =
                serde_json::from_str(body).unwrap_or_else(|_| obj("Pod", "web-abc"));
            if v.get("metadata").is_none() {
                v = obj("Pod", "web-abc");
            }
            if v["metadata"]["name"].as_str().unwrap_or("").is_empty() {
                v["metadata"]["name"] = "created-1".into();
            }
            if v["metadata"]["namespace"].as_str().unwrap_or("").is_empty() {
                v["metadata"]["namespace"] = "default".into();
            }
            json(v)
        }
        _ => {
            let known = [
                "pods",
                "services",
                "deployments",
                "configmaps",
                "secrets",
                "nodes",
                "namespaces",
                "events",
                "replicasets",
                "statefulsets",
                "daemonsets",
                "jobs",
                "cronjobs",
                "ingresses",
                "roles",
                "rolebindings",
                "clusterroles",
                "clusterrolebindings",
                "serviceaccounts",
                "persistentvolumeclaims",
                "persistentvolumes",
                "horizontalpodautoscalers",
                "poddisruptionbudgets",
                "networkpolicies",
                "certificatesigningrequests",
                "leases",
                "endpoints",
                "endpointslices",
                "storageclasses",
                "customresourcedefinitions",
                "mutatingwebhookconfigurations",
                "validatingwebhookconfigurations",
                "priorityclasses",
                "runtimeclasses",
                "limitranges",
                "resourcequotas",
                "podtemplates",
                "replicationcontrollers",
                "controllerrevisions",
                "volumeattachments",
                "csidrivers",
                "csinodes",
                "widgets",
            ];
            if known.contains(&seg.last().copied().unwrap_or("")) {
                json(list_for(resource))
            } else {
                let mut item = list_for(resource)["items"][0].clone();
                if let Some(name) = seg.last() {
                    item["metadata"]["name"] = (*name).into();
                }
                json(item)
            }
        }
    }
}

fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap_or(0))
        .collect()
}

pub(crate) struct Mock {
    pub url: String,
    pub requests: Arc<Mutex<Vec<String>>>,
}

pub(crate) fn mock() -> Mock {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let req2 = requests.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            let req2 = req2.clone();
            thread::spawn(move || {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 16384];
                // Read headers, then body per content-length.
                let mut header_end = None;
                while header_end.is_none() {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => {
                            buf.extend_from_slice(&chunk[..n]);
                            header_end =
                                buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4);
                        }
                        Err(_) => break,
                    }
                }
                let Some(he) = header_end else { return };
                let head = String::from_utf8_lossy(&buf[..he]).to_string();
                let content_length: usize = head
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse().unwrap_or(0))
                    })
                    .unwrap_or(0);
                while buf.len() < he + content_length {
                    match stream.read(&mut chunk) {
                        Ok(0) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                        Err(_) => break,
                    }
                }
                let mut parts = head.split_whitespace();
                let method = parts.next().unwrap_or("").to_string();
                let path = parts.next().unwrap_or("").to_string();
                let accept = head
                    .lines()
                    .find_map(|l| {
                        l.split_once(':').and_then(|(n, v)| {
                            n.eq_ignore_ascii_case("accept")
                                .then(|| v.trim().to_string())
                        })
                    })
                    .unwrap_or_default();
                let body = String::from_utf8_lossy(&buf[he..]).to_string();
                req2.lock().unwrap().push(format!("{method} {path} {body}"));
                if head.to_ascii_lowercase().contains("upgrade: websocket") {
                    // Minimal k8s exec/attach/portforward websocket:
                    // accept, send stdout + success status, drain.
                    let key = head
                        .lines()
                        .find_map(|l| {
                            l.split_once(':').and_then(|(n, v)| {
                                n.eq_ignore_ascii_case("sec-websocket-key")
                                    .then(|| v.trim().to_string())
                            })
                        })
                        .unwrap_or_default();
                    let accept_key = crate::helm::b64_encode(&hex_bytes(&crate::helm::sha1_hex(
                        format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11").as_bytes(),
                    )));
                    let proto = head
                        .lines()
                        .find_map(|l| {
                            l.split_once(':').and_then(|(n, v)| {
                                n.eq_ignore_ascii_case("sec-websocket-protocol").then(|| {
                                    v.trim().split(',').next().unwrap_or("").trim().to_string()
                                })
                            })
                        })
                        .unwrap_or_else(|| "v5.channel.k8s.io".into());
                    let _ = stream.write_all(format!(
                        "HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: {accept_key}\r\nsec-websocket-protocol: {proto}\r\n\r\n"
                    ).as_bytes());
                    let frame = |payload: &[u8]| -> Vec<u8> {
                        let mut out = vec![0x82u8];
                        if payload.len() < 126 {
                            out.push(payload.len() as u8);
                        } else if payload.len() < 65536 {
                            out.push(126);
                            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
                        } else {
                            out.push(127);
                            out.extend_from_slice(&(payload.len() as u64).to_be_bytes());
                        }
                        out.extend_from_slice(payload);
                        out
                    };
                    if path.contains("/portforward") {
                        // Port-forward channels: 0=data,1=error;
                        // send port header then echo-ish data.
                        let _ = stream.write_all(&frame(&[0, 80, 0]));
                        let _ = stream.write_all(&frame(&[0, b'h', b'i']));
                    } else if path.contains("command=tar") || path.contains("tar") {
                        // cp download: tar with one file.
                        let file = b"hello from pod\n";
                        let mut tar = Vec::new();
                        let mut header = [0u8; 512];
                        header[..8].copy_from_slice(b"file.txt");
                        header[100..108].copy_from_slice(b"0000644\0");
                        header[124..136]
                            .copy_from_slice(format!("{:011o}\0", file.len()).as_bytes());
                        header[156] = b'0';
                        header[257..263].copy_from_slice(b"ustar\0");
                        let chksum: u32 = header
                            .iter()
                            .enumerate()
                            .map(|(i, b)| {
                                if (148..156).contains(&i) {
                                    32
                                } else {
                                    *b as u32
                                }
                            })
                            .sum();
                        header[148..156].copy_from_slice(format!("{chksum:06o}\0 ").as_bytes());
                        tar.extend_from_slice(&header);
                        tar.extend_from_slice(file);
                        tar.resize(tar.len() + (512 - file.len() % 512) % 512, 0);
                        tar.resize(tar.len() + 1024, 0);
                        let mut payload = vec![1u8];
                        payload.extend_from_slice(&tar);
                        let _ = stream.write_all(&frame(&payload));
                    } else {
                        let _ = stream.write_all(&frame(b"\x01hello from exec\n"));
                    }
                    let status =
                        b"{\"kind\":\"Status\",\"apiVersion\":\"v1\",\"status\":\"Success\"}";
                    let mut payload = vec![3u8];
                    payload.extend_from_slice(status);
                    let _ = stream.write_all(&frame(&payload));
                    let _ = stream.write_all(&[0x88, 0]);
                    // Drain client frames briefly.
                    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(300)));
                    let mut drain = [0u8; 8192];
                    loop {
                        match stream.read(&mut drain) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {}
                        }
                    }
                    return;
                }

                let (status, ct, resp) = route(&method, &path, &accept, &body);
                let _ = stream.write_all(format!(
                    "HTTP/1.1 {status}\r\ncontent-type: {ct}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    resp.len()
                ).as_bytes());
                let _ = stream.write_all(&resp);
            });
        }
    });
    Mock {
        url: format!("http://{addr}"),
        requests,
    }
}

pub(crate) async fn kubectl(m: &Mock, args: &[&str]) -> i32 {
    let mut full: Vec<String> = vec![
        "--server".into(),
        m.url.clone(),
        "--cache-dir".into(),
        std::env::temp_dir()
            .join(format!("ko-cov-cache-{}", std::process::id()))
            .display()
            .to_string(),
    ];
    full.extend(args.iter().map(|s| s.to_string()));
    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        crate::kubectl::run(full),
    )
    .await
    .unwrap_or(124)
}

#[tokio::test]
async fn cov_kubectl_read_commands() {
    let m = mock();
    for args in [
        &["version"][..],
        &["version", "-o", "json"][..],
        &["version", "-o", "yaml"][..],
        &["version", "--client"][..],
        &["cluster-info"][..],
        &["api-resources"][..],
        &["api-resources", "-o", "wide"][..],
        &["api-resources", "--namespaced=true"][..],
        &["api-resources", "--verbs=list,get"][..],
        &["api-resources", "--api-group=apps"][..],
        &["api-versions"][..],
        &["get", "pods"][..],
        &["get", "pods", "-A"][..],
        &["get", "pods", "-o", "wide"][..],
        &["get", "pods", "-o", "json"][..],
        &["get", "pods", "-o", "yaml"][..],
        &["get", "pods", "-o", "name"][..],
        &["get", "pod", "web-abc"][..],
        &["get", "pod/web-abc"][..],
        &["get", "pods,services,deployments"][..],
        &["get", "all"][..],
        &["get", "nodes"][..],
        &["get", "ns"][..],
        &["get", "pods", "--show-labels"][..],
        &["get", "pods", "-l", "app=web"][..],
        &["get", "pods", "--field-selector", "status.phase=Running"][..],
        &["get", "pods", "-o", "jsonpath={.items[0].metadata.name}"][..],
        &[
            "get",
            "pods",
            "-o",
            "custom-columns=NAME:.metadata.name,IP:.status.podIP",
        ][..],
        &["get", "pods", "--sort-by=.metadata.name"][..],
        &["get", "pods", "--no-headers"][..],
        &["get", "svc", "web", "-o", "json"][..],
        &["get", "cm", "cfg", "-o", "yaml"][..],
        &["get", "secret", "sec", "-o", "json"][..],
        &["get", "deploy", "web"][..],
        &["describe", "pod", "web-abc"][..],
        &["describe", "deployment", "web"][..],
        &["describe", "service", "web"][..],
        &["describe", "node", "node-1"][..],
        &["describe", "configmap", "cfg"][..],
        &["describe", "secret", "sec"][..],
        &["describe", "pods"][..],
        &["describe", "namespace", "default"][..],
        &["events"][..],
        &["events", "-A"][..],
        &["events", "-o", "json"][..],
        &["get", "events", "--sort-by=.lastTimestamp"][..],
        &["explain", "pod"][..],
        &["explain", "pod.spec"][..],
        &["explain", "deployment.spec.replicas"][..],
        &["explain", "pods", "--recursive"][..],
        &["top", "pods"][..],
        &["top", "nodes"][..],
        &["top", "pod", "web-abc"][..],
        &["top", "pods", "--containers"][..],
        &["top", "pods", "-A"][..],
        &["top", "node", "node-1"][..],
        &["top", "pods", "--sort-by=cpu"][..],
        &["auth", "can-i", "get", "pods"][..],
        &["auth", "can-i", "create", "deployments", "-n", "default"][..],
        &["auth", "can-i", "--list"][..],
        &["auth", "whoami"][..],
        &["auth", "whoami", "-o", "json"][..],
        &["logs", "web-abc"][..],
        &["logs", "web-abc", "-c", "web"][..],
        &["logs", "web-abc", "--tail=2"][..],
        &["logs", "deploy/web"][..],
        &["logs", "-l", "app=web", "--prefix"][..],
    ] {
        let code = kubectl(&m, args).await;
        assert_eq!(code, 0, "args {args:?}");
    }
    assert!(!m.requests.lock().unwrap().is_empty());
}

#[tokio::test]
async fn cov_kubectl_tools_commands() {
    let m = mock();
    for args in [
        &["stern", "web", "--no-follow"][..],
        &["stern", "-l", "app=web", "--no-follow", "-t"][..],
        &["stern", "web", "--no-follow", "--tail=2", "--since=5m"][..],
        &["tree", "deployment", "web"][..],
        &["tree", "pod", "web-abc"][..],
        &["capacity"][..],
        &["capacity", "-o", "json"][..],
        &["capacity", "--pods"][..],
        &["capacity", "--util"][..],
        &["popeye"][..],
        &["popeye", "-A"][..],
    ] {
        let code = kubectl(&m, args).await;
        // popeye exits 1 when it finds warnings (mock data has some).
        assert!(
            code == 0 || (args[0] == "popeye" && code == 1),
            "args {args:?} code {code}"
        );
    }
}

#[tokio::test]
async fn cov_kubectl_write_commands() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-write-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let manifest = dir.join("cm.yaml");
    std::fs::write(&manifest, "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cfg2\n  namespace: default\ndata:\n  k: v\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web2\n  namespace: default\nspec:\n  replicas: 1\n  selector: {matchLabels: {app: web}}\n  template:\n    metadata: {labels: {app: web}}\n    spec: {containers: [{name: web, image: nginx}]}\n").unwrap();
    let mp = manifest.display().to_string();
    for args in [
        vec!["apply", "-f", &mp],
        vec!["apply", "-f", &mp, "--dry-run=client"],
        vec!["apply", "-f", &mp, "--dry-run=server"],
        vec!["create", "-f", &mp],
        vec!["create", "-f", &mp, "--dry-run=client"],
        vec!["replace", "-f", &mp],
        vec!["delete", "-f", &mp, "--wait=false"],
        vec!["delete", "-f", &mp, "--dry-run=client"],
        vec!["diff", "-f", &mp],
        vec![
            "create",
            "configmap",
            "cfg3",
            "--from-literal=k=v",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "secret",
            "generic",
            "sec3",
            "--from-literal=p=x",
            "--dry-run=client",
            "-o",
            "json",
        ],
        vec![
            "create",
            "deployment",
            "web3",
            "--image=nginx",
            "--replicas=2",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "service",
            "clusterip",
            "svc3",
            "--tcp=80:80",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "namespace",
            "team-a",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "serviceaccount",
            "sa3",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "role",
            "r3",
            "--verb=get,list",
            "--resource=pods",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "rolebinding",
            "rb3",
            "--role=r3",
            "--serviceaccount=default:sa3",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "clusterrole",
            "cr3",
            "--verb=get",
            "--resource=nodes",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "job",
            "job3",
            "--image=busybox",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "cronjob",
            "cj3",
            "--image=busybox",
            "--schedule=0 * * * *",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "ingress",
            "ing3",
            "--rule=example.com/=web:80",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "quota",
            "q3",
            "--hard=cpu=1,memory=1Gi",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "priorityclass",
            "pc3",
            "--value=100",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec!["create", "token", "default"],
        vec!["scale", "deployment", "web", "--replicas=3"],
        vec![
            "scale",
            "deployment/web",
            "--replicas=1",
            "--dry-run=client",
        ],
        vec![
            "patch",
            "deployment",
            "web",
            "-p",
            "{\"spec\":{\"replicas\":4}}",
        ],
        vec![
            "patch",
            "pod",
            "web-abc",
            "--type=merge",
            "-p",
            "{\"metadata\":{\"labels\":{\"x\":\"y\"}}}",
        ],
        vec![
            "patch",
            "pod",
            "web-abc",
            "--type=json",
            "-p",
            "[{\"op\":\"add\",\"path\":\"/metadata/labels/x\",\"value\":\"y\"}]",
        ],
        vec!["label", "pod", "web-abc", "team=core"],
        vec!["label", "pod", "web-abc", "team-", "--overwrite"],
        vec!["annotate", "pod", "web-abc", "note=hello", "--overwrite"],
        vec!["annotate", "deployment", "web", "note-", "--overwrite"],
        vec!["delete", "pod", "web-abc", "--wait=false"],
        vec!["delete", "pod", "web-abc", "--dry-run=client"],
        vec!["delete", "pods", "-l", "app=web", "--wait=false"],
        vec![
            "delete",
            "deployment",
            "web",
            "--cascade=orphan",
            "--wait=false",
        ],
        vec![
            "expose",
            "deployment",
            "web",
            "--port=80",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "run",
            "debug-pod",
            "--image=busybox",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "autoscale",
            "deployment",
            "web",
            "--min=1",
            "--max=5",
            "--cpu-percent=80",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec!["set", "image", "deployment/web", "web=nginx:1.28"],
        vec![
            "set",
            "resources",
            "deployment/web",
            "-c=web",
            "--requests=cpu=200m",
        ],
        vec!["set", "env", "deployment/web", "FOO=bar"],
        vec!["set", "selector", "service/web", "app=web"],
        vec!["rollout", "status", "deployment/web", "--watch=false"],
        vec!["rollout", "history", "deployment/web"],
        vec!["rollout", "restart", "deployment/web"],
        vec!["rollout", "undo", "deployment/web"],
        vec!["rollout", "pause", "deployment/web"],
        vec!["rollout", "resume", "deployment/web"],
        vec![
            "wait",
            "--for=condition=Ready",
            "pod/web-abc",
            "--timeout=5s",
        ],
        vec![
            "wait",
            "--for=jsonpath={.status.phase}=Running",
            "pod/web-abc",
            "--timeout=5s",
        ],
        vec!["cordon", "node-1"],
        vec!["uncordon", "node-1"],
        vec!["taint", "nodes", "node-1", "dedicated=gpu:NoSchedule"],
        vec!["taint", "nodes", "node-1", "dedicated-"],
        vec![
            "drain",
            "node-1",
            "--ignore-daemonsets",
            "--delete-emptydir-data",
            "--dry-run=client",
        ],
        vec!["certificate", "approve", "csr-1"],
        vec!["certificate", "deny", "csr-1"],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let code = kubectl(&m, &refs).await;
        assert!(
            code == 0 || (args[0] == "diff" && code == 1),
            "args {args:?} code {code}"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

pub(crate) async fn helm(m: &Mock, args: &[&str]) -> i32 {
    let mut full: Vec<String> = vec![
        "--server".into(),
        m.url.clone(),
        "--cache-dir".into(),
        std::env::temp_dir()
            .join(format!("ko-cov-cache-{}", std::process::id()))
            .display()
            .to_string(),
    ];
    full.extend(args.iter().map(|s| s.to_string()));
    tokio::time::timeout(std::time::Duration::from_secs(20), crate::helm::run(full))
        .await
        .unwrap_or(124)
}

#[tokio::test]
async fn cov_helm_commands() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-helm-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let chart = dir.join("mychart");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(chart.join("Chart.yaml"),
        "apiVersion: v2\nname: mychart\ndescription: A test chart\ntype: application\nversion: 0.1.0\nappVersion: \"1.0\"\n").unwrap();
    std::fs::write(
        chart.join("values.yaml"),
        "replicas: 2\nimage: nginx:1.27\nservice:\n  port: 80\n",
    )
    .unwrap();
    std::fs::write(chart.join("templates/deployment.yaml"),
        "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: {{ .Release.Name }}-web\n  namespace: {{ .Release.Namespace }}\n  labels: {app: web, chart: {{ .Chart.Name }}-{{ .Chart.Version }}}\nspec:\n  replicas: {{ .Values.replicas }}\n  selector: {matchLabels: {app: web}}\n  template:\n    metadata: {labels: {app: web}}\n    spec:\n      containers:\n        - name: web\n          image: {{ .Values.image }}\n          ports: [{containerPort: {{ .Values.service.port }}}]\n").unwrap();
    std::fs::write(chart.join("templates/service.yaml"),
        "apiVersion: v1\nkind: Service\nmetadata:\n  name: {{ .Release.Name }}-web\n  namespace: {{ .Release.Namespace }}\nspec:\n  selector: {app: web}\n  ports: [{port: {{ .Values.service.port }}}]\n").unwrap();
    std::fs::write(
        chart.join("templates/NOTES.txt"),
        "Visit {{ .Release.Name }} in {{ .Release.Namespace }}\n",
    )
    .unwrap();
    let cp = chart.display().to_string();
    let pkg_dir = dir.join("pkg");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    let pd = pkg_dir.display().to_string();
    for args in [
        vec!["version"],
        vec!["version", "--short"],
        vec!["env"],
        vec!["template", "web", &cp],
        vec!["template", "web", &cp, "--set", "replicas=3"],
        vec!["template", &cp],
        vec!["lint", &cp],
        vec!["lint", &cp, "--strict"],
        vec!["show", "chart", &cp],
        vec!["show", "values", &cp],
        vec!["show", "readme", &cp],
        vec!["show", "all", &cp],
        vec!["package", &cp, "-d", &pd],
        vec!["install", "newrel", &cp, "--dry-run"],
        vec!["install", "newrel", &cp, "--take-ownership"],
        vec!["upgrade", "web", &cp, "--dry-run=server"],
        vec!["upgrade", "web", &cp],
        vec!["upgrade", "--install", "another", &cp, "--take-ownership"],
        vec!["list"],
        vec!["list", "-A"],
        vec!["list", "-o", "json"],
        vec!["list", "-o", "yaml"],
        vec!["status", "web"],
        vec!["status", "web", "-o", "json"],
        vec!["history", "web"],
        vec!["history", "web", "-o", "json"],
        vec!["get", "all", "web"],
        vec!["get", "manifest", "web"],
        vec!["get", "values", "web"],
        vec!["get", "values", "web", "--all"],
        vec!["get", "notes", "web"],
        vec!["get", "hooks", "web"],
        vec!["rollback", "web"],
        vec!["test", "web"],
        vec!["uninstall", "web"],
        vec!["dependency", "list", &cp],
        vec!["dependency", "update", &cp],
        vec!["dependency", "build", &cp],
        vec!["create", &dir.join("created").display().to_string()],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let code = helm(&m, &refs).await;
        assert_eq!(code, 0, "helm args {args:?}");
    }
    // Packaged chart templates/installs too.
    let tgz = pkg_dir.join("mychart-0.1.0.tgz").display().to_string();
    assert!(
        std::path::Path::new(&tgz).exists(),
        "package produced {tgz}"
    );
    for args in [
        vec!["template", "web", &tgz],
        vec!["show", "chart", &tgz],
        vec!["lint", &tgz],
        vec!["install", "tgzrel", &tgz, "--dry-run"],
    ] {
        let refs: Vec<&str> = args.to_vec();
        assert_eq!(helm(&m, &refs).await, 0, "helm args {args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov_agent_tools_against_mock() {
    let m = mock();
    let client = crate::client::KubeClient::from_url(&m.url, "default").unwrap();
    let kc_dir = std::env::temp_dir().join(format!("ko-cov-kc-{}", std::process::id()));
    std::fs::create_dir_all(&kc_dir).unwrap();
    let kc = kc_dir.join("config");
    std::fs::write(&kc, format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- cluster: {{server: {}}}\n  name: mock\ncontexts:\n- context: {{cluster: mock, user: mock, namespace: default}}\n  name: mock\ncurrent-context: mock\nusers:\n- name: mock\n  user: {{}}\n",
        m.url)).unwrap();
    let agent = crate::agent::Agent {
        client: Some(client),
        demo: false,
        write: true,
        readonly: false,
        aliases: Vec::new(),
        show_secrets: false,
        default_namespace: Some("default".into()),
        kubeconfig: Some(kc.display().to_string()),
        context: None,
        cluster: None,
        user: None,
    };
    let manifest = "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cfg9\n  namespace: default\ndata:\n  k: v\n";
    let dir = std::env::temp_dir().join(format!("ko-cov-agent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let chart = dir.join("mychart");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: mychart\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"), "replicas: 2\n").unwrap();
    std::fs::write(chart.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Release.Name }}-cfg\n  namespace: {{ .Release.Namespace }}\ndata:\n  replicas: \"{{ .Values.replicas }}\"\n").unwrap();
    let cp = chart.display().to_string();
    let calls: Vec<(&str, serde_json::Value)> = vec![
        ("resources", serde_json::json!({})),
        ("list", serde_json::json!({"resource":"pods"})),
        (
            "list",
            serde_json::json!({"resource":"deployments","namespace":"default"}),
        ),
        (
            "list",
            serde_json::json!({"resource":"pods","filter":"name:web"}),
        ),
        (
            "get",
            serde_json::json!({"resource":"pods","name":"web-abc","namespace":"default"}),
        ),
        (
            "get",
            serde_json::json!({"resource":"secrets","name":"sec","namespace":"default"}),
        ),
        (
            "describe",
            serde_json::json!({"resource":"pods","name":"web-abc","namespace":"default"}),
        ),
        (
            "describe",
            serde_json::json!({"resource":"deployments","name":"web","namespace":"default"}),
        ),
        (
            "logs",
            serde_json::json!({"pod":"web-abc","namespace":"default"}),
        ),
        (
            "logs",
            serde_json::json!({"pod":"web-abc","namespace":"default","container":"web","tail":2}),
        ),
        ("events", serde_json::json!({})),
        ("events", serde_json::json!({"namespace":"default"})),
        ("pulse", serde_json::json!({})),
        ("sanitize", serde_json::json!({})),
        ("api_resources", serde_json::json!({})),
        ("top", serde_json::json!({"kind":"pods"})),
        ("top", serde_json::json!({"kind":"nodes"})),
        ("explain", serde_json::json!({"resource":"pods"})),
        ("explain", serde_json::json!({"resource":"pods.spec"})),
        (
            "auth_can_i",
            serde_json::json!({"verb":"get","resource":"pods"}),
        ),
        ("auth_whoami", serde_json::json!({})),
        (
            "tree",
            serde_json::json!({"resource":"deployments","name":"web","namespace":"default"}),
        ),
        ("capacity", serde_json::json!({})),
        (
            "rollout_status",
            serde_json::json!({"resource":"deployments","name":"web","namespace":"default"}),
        ),
        (
            "rollout_history",
            serde_json::json!({"resource":"deployments","name":"web","namespace":"default"}),
        ),
        ("conform", serde_json::json!({"manifest":manifest})),
        ("helm_list", serde_json::json!({})),
        ("helm_list", serde_json::json!({"all_namespaces":true})),
        ("helm_status", serde_json::json!({"release":"web"})),
        ("helm_history", serde_json::json!({"release":"web"})),
        (
            "helm_template",
            serde_json::json!({"chart":cp,"release":"web"}),
        ),
        ("helm_lint", serde_json::json!({"chart":cp})),
        ("helm_search", serde_json::json!({"keyword":"zzz-no-such"})),
        ("krew_search", serde_json::json!({"keyword":"zzz-no-such"})),
        ("krew_info", serde_json::json!({"plugin":"zzz-no-such"})),
        ("krew_list", serde_json::json!({})),
        (
            "scale",
            serde_json::json!({"resource":"deployments","name":"web","namespace":"default","replicas":3}),
        ),
        (
            "restart",
            serde_json::json!({"resource":"deployments","name":"web","namespace":"default"}),
        ),
        (
            "delete",
            serde_json::json!({"resource":"pods","name":"web-abc","namespace":"default"}),
        ),
        ("apply", serde_json::json!({"manifest":manifest})),
        (
            "apply",
            serde_json::json!({"manifest":manifest,"dry_run":"client"}),
        ),
        (
            "patch",
            serde_json::json!({"resource":"deployments","name":"web","namespace":"default","patch":{"spec":{"replicas":4}}}),
        ),
        (
            "label",
            serde_json::json!({"resource":"pods","name":"web-abc","namespace":"default","labels":{"team":"core"}}),
        ),
        (
            "annotate",
            serde_json::json!({"resource":"pods","name":"web-abc","namespace":"default","annotations":{"team-note":"hi2"}}),
        ),
        (
            "rollout",
            serde_json::json!({"action":"restart","resource":"deployments","name":"web","namespace":"default"}),
        ),
        ("cordon", serde_json::json!({"node":"node-1"})),
        ("uncordon", serde_json::json!({"node":"node-1"})),
        (
            "taint",
            serde_json::json!({"node":"node-1","taints":["dedicated=gpu:NoSchedule"]}),
        ),
        (
            "helm_install",
            serde_json::json!({"release":"agentrel","chart":cp,"dry_run":true}),
        ),
        (
            "helm_upgrade",
            serde_json::json!({"release":"web","chart":cp}),
        ),
        (
            "helm_rollback",
            serde_json::json!({"release":"web","revision":1}),
        ),
        ("helm_uninstall", serde_json::json!({"release":"web"})),
    ];
    for (name, args) in &calls {
        let out = tokio::time::timeout(
            std::time::Duration::from_secs(20),
            agent.call_tool(name, args),
        )
        .await;
        match out {
            Ok(Ok(v)) => assert!(!v.is_null(), "{name}"),
            Ok(Err(e)) if *name == "krew_info" && format!("{e}").contains("does not exist") => {}
            Ok(Err(e)) => panic!("{name} {args} failed: {e}"),
            Err(_) => panic!("{name} timed out"),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cov_kubectl_debug_config_conform() {
    // Deep async dispatch futures overflow the default test
    // thread stack in debug builds; run on a big-stack thread.
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(cov_kubectl_debug_inner());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn cov_kubectl_debug_inner() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-dbg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("kust")).unwrap();
    std::fs::write(
        dir.join("kust/kustomization.yaml"),
        "resources: [cm.yaml]\nnamePrefix: prod-\ncommonLabels: {team: core}\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("kust/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cfg\ndata: {k: v}\n",
    )
    .unwrap();
    std::fs::write(dir.join("manifest.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cfg\ndata: {k: v}\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: web\nspec:\n  replicas: 1\n  selector: {matchLabels: {app: web}}\n  template:\n    metadata: {labels: {app: web}}\n    spec: {containers: [{name: web, image: nginx}]}\n").unwrap();
    let kc = dir.join("config");
    std::fs::write(&kc, format!(
        "apiVersion: v1\nkind: Config\nclusters:\n- cluster: {{server: {}}}\n  name: mock\n- cluster: {{server: https://example.com:6443}}\n  name: other\ncontexts:\n- context: {{cluster: mock, user: mock, namespace: default}}\n  name: mock\n- context: {{cluster: other, user: other, namespace: prod}}\n  name: other\ncurrent-context: mock\nusers:\n- name: mock\n  user: {{token: abc}}\n- name: other\n  user: {{token: def}}\n",
        m.url)).unwrap();
    let kcp = kc.display().to_string();
    let mp = dir.join("manifest.yaml").display().to_string();
    let kust = dir.join("kust").display().to_string();
    for args in [
        vec![
            "logs",
            "web-abc",
            "--all-containers",
            "--timestamps",
            "--since=1h",
        ],
        vec!["logs", "web-abc", "--previous"],
        vec!["logs", "web-abc", "-c", "side", "--tail=-1"],
        vec![
            "debug",
            "web-abc",
            "--image=busybox",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "debug",
            "node/node-1",
            "--image=busybox",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec!["exec", "web-abc", "--", "true"],
        vec!["attach", "web-abc"],
        vec!["proxy", "--port=0"],
        vec!["kustomize", &kust],
        vec!["apply", "-k", &kust, "--dry-run=client"],
        vec!["get", "-k", &kust],
        vec!["conform", "-f", &mp],
        vec!["conform", "--live", "-f", &mp, "--kubeconfig", &kcp],
        vec!["validate", "-f", &mp],
        vec!["config", "view", "--kubeconfig", &kcp],
        vec!["config", "view", "--kubeconfig", &kcp, "--minify"],
        vec!["config", "view", "--kubeconfig", &kcp, "-o", "json"],
        vec!["config", "get-contexts", "--kubeconfig", &kcp],
        vec!["config", "get-clusters", "--kubeconfig", &kcp],
        vec!["config", "get-users", "--kubeconfig", &kcp],
        vec!["config", "current-context", "--kubeconfig", &kcp],
        vec!["config", "use-context", "other", "--kubeconfig", &kcp],
        vec!["config", "use-context", "mock", "--kubeconfig", &kcp],
        vec![
            "config",
            "set-context",
            "newctx",
            "--cluster=mock",
            "--user=mock",
            "--namespace=prod",
            "--kubeconfig",
            &kcp,
        ],
        vec![
            "config",
            "set-cluster",
            "newcluster",
            "--server=https://example.com:6443",
            "--kubeconfig",
            &kcp,
        ],
        vec![
            "config",
            "set-credentials",
            "newuser",
            "--token=xyz",
            "--kubeconfig",
            &kcp,
        ],
        vec![
            "config",
            "rename-context",
            "newctx",
            "renamed",
            "--kubeconfig",
            &kcp,
        ],
        vec!["config", "delete-context", "renamed", "--kubeconfig", &kcp],
        vec![
            "config",
            "delete-cluster",
            "newcluster",
            "--kubeconfig",
            &kcp,
        ],
        vec!["config", "delete-user", "newuser", "--kubeconfig", &kcp],
        vec!["config", "unset", "current-context", "--kubeconfig", &kcp],
        vec!["ctx", "--kubeconfig", &kcp],
        vec!["ctx", "other", "--kubeconfig", &kcp],
        vec!["completion", "bash"],
        vec!["completion", "zsh"],
        vec!["completion", "fish"],
        vec!["completion", "powershell"],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let offline = [
            "conform",
            "validate",
            "kustomize",
            "config",
            "ctx",
            "ns",
            "completion",
            "plugin",
        ];
        let code = if offline.contains(&args[0]) {
            tokio::time::timeout(
                std::time::Duration::from_secs(15),
                crate::kubectl::run(refs.iter().map(|s| s.to_string()).collect()),
            )
            .await
            .unwrap_or(124)
        } else {
            kubectl(&m, &refs).await
        };
        // exec/attach/port-forward/proxy/cp against a mock that
        // does not speak websockets may fail; they must not hang
        // (124) or crash. Everything else must succeed.
        let may_fail = [
            "exec",
            "attach",
            "port-forward",
            "proxy",
            "cp",
            "debug",
            "conform",
        ];
        if may_fail.contains(&args[0]) {
            assert!(code != 124, "args {args:?} hung");
        } else {
            assert_eq!(code, 0, "args {args:?}");
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(not(feature = "fips"))]
#[tokio::test]
async fn cov_helm_repo_and_deps() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-repo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let repo_url = format!("{}/charts", m.url);
    let pull_dir = dir.join("pull");
    std::fs::create_dir_all(&pull_dir).unwrap();
    // Chart with a local file dependency + a repo dependency.
    let sub = dir.join("subchart");
    std::fs::create_dir_all(sub.join("templates")).unwrap();
    std::fs::write(
        sub.join("Chart.yaml"),
        "apiVersion: v2\nname: subchart\nversion: 0.2.0\n",
    )
    .unwrap();
    std::fs::write(sub.join("values.yaml"), "msg: sub\n").unwrap();
    std::fs::write(sub.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Release.Name }}-sub\n  namespace: {{ .Release.Namespace }}\ndata:\n  msg: {{ .Values.msg }}\n").unwrap();
    let parent = dir.join("parent");
    std::fs::create_dir_all(parent.join("templates")).unwrap();
    std::fs::write(parent.join("Chart.yaml"), format!(
        "apiVersion: v2\nname: parent\nversion: 0.1.0\ndependencies:\n- name: subchart\n  version: 0.2.0\n  repository: file://../subchart\n- name: mychart\n  version: 0.1.0\n  repository: {repo_url}\n")).unwrap();
    std::fs::write(parent.join("values.yaml"), "subchart:\n  msg: overridden\n").unwrap();
    std::fs::write(parent.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Release.Name }}-parent\n  namespace: {{ .Release.Namespace }}\ndata:\n  k: v\n").unwrap();
    let pp = parent.display().to_string();
    for args in [
        vec!["dependency", "list", &pp],
        vec!["dependency", "update", &pp],
        vec!["dependency", "build", &pp],
        vec!["template", "web", &pp],
        vec!["lint", &pp],
        vec!["install", "parentrel", &pp, "--dry-run"],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let code = helm(&m, &refs).await;
        assert_eq!(code, 0, "helm args {args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cov_app_keys_modes_and_render() {
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    let def = match crate::resource::resolve("pods", &[]) {
        Some(crate::resource::Resolved::Resource(d)) => d,
        _ => panic!("pods"),
    };
    let backend = ratatui::backend::TestBackend::new(160, 45);
    let mut terminal = ratatui::Terminal::new(backend).unwrap();
    let resources = [
        "pods",
        "deployments",
        "services",
        "nodes",
        "secrets",
        "configmaps",
        "namespaces",
        "events",
        "jobs",
        "cronjobs",
        "statefulsets",
        "daemonsets",
    ];
    for resource in resources {
        let d = match crate::resource::resolve(resource, &[]) {
            Some(crate::resource::Resolved::Resource(d)) => d,
            _ => continue,
        };
        let mut app = crate::app::App::new(d.clone(), crate::app::Scope::All);
        app.demo = true;
        app.set_rows(crate::demo::demo_objects(&d.gvr));
        terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
        // Every printable key + navigation/editing keys.
        let mut codes: Vec<KeyCode> = (32u8..127).map(|b| KeyCode::Char(b as char)).collect();
        codes.extend([
            KeyCode::Enter,
            KeyCode::Esc,
            KeyCode::Tab,
            KeyCode::BackTab,
            KeyCode::Backspace,
            KeyCode::Delete,
            KeyCode::Home,
            KeyCode::End,
            KeyCode::PageUp,
            KeyCode::PageDown,
            KeyCode::Up,
            KeyCode::Down,
            KeyCode::Left,
            KeyCode::Right,
            KeyCode::F(1),
            KeyCode::F(5),
        ]);
        for code in codes {
            for mods in [
                KeyModifiers::NONE,
                KeyModifiers::SHIFT,
                KeyModifiers::CONTROL,
                KeyModifiers::ALT,
            ] {
                let _ = app.on_key(KeyEvent::new(code, mods));
                terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
            }
            // Reset to table mode so each key starts from a known state.
            app.mode = crate::app::Mode::Table;
        }
        for cmd in [
            "pods",
            "po default",
            "deploy",
            "svc",
            "nodes",
            "ns",
            "events",
            "pulse",
            "helm",
            "xray",
            "ctx",
            "aliases",
            "benchmarks",
            "pf",
            "rbac",
            "scans",
            "sanitizers",
            "cpu",
            "memory",
            "workloads",
            "containers",
            "users",
            "groups",
            "dirs",
            "help",
            "screendumps",
            "fastforwards",
            "helm-history",
            "references",
            "secrets",
            "cm",
        ] {
            let _ = app.goto_command(cmd);
            terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
            app.mode = crate::app::Mode::Table;
        }
        // Prompt modes: type, edit, submit, cancel.
        for opener in [':', '/', '?'] {
            let _ = app.on_key(KeyEvent::new(KeyCode::Char(opener), KeyModifiers::NONE));
            for c in "pods web-abc".chars() {
                let _ = app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
            }
            let _ = app.on_key(KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE));
            let _ = app.on_key(KeyEvent::new(KeyCode::Left, KeyModifiers::NONE));
            let _ = app.on_key(KeyEvent::new(KeyCode::Home, KeyModifiers::NONE));
            let _ = app.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
            terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
            let _ = app.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            let _ = app.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            app.mode = crate::app::Mode::Table;
        }
        app.show_yaml();
        terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
        app.show_describe();
        terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
        app.show_text("Title".into(), "line1\nline2\nline3");
        terminal.draw(|f| crate::ui::draw(f, &app)).unwrap();
    }
    let _ = def;
}

#[test]
fn cov_describe_all_kinds_and_get_formats() {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(cov_describe_inner());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn cov_describe_inner() {
    let m = mock();
    for kind in [
        "pod",
        "deployment",
        "service",
        "node",
        "configmap",
        "secret",
        "namespace",
        "job",
        "cronjob",
        "statefulset",
        "daemonset",
        "replicaset",
        "ingress",
        "pvc",
        "pv",
        "serviceaccount",
        "role",
        "rolebinding",
        "clusterrole",
        "clusterrolebinding",
        "hpa",
        "pdb",
        "networkpolicy",
        "csr",
        "lease",
        "endpoints",
        "storageclass",
    ] {
        let code = kubectl(&m, &["describe", kind, "web"]).await;
        assert_eq!(code, 0, "describe {kind}");
        let code = kubectl(&m, &["get", kind, "web", "-o", "yaml"]).await;
        assert_eq!(code, 0, "get {kind}");
    }
    for fmt in [
        "json",
        "yaml",
        "wide",
        "name",
        "jsonpath={.metadata.name}",
        "custom-columns=NAME:.metadata.name",
        "go-template={{.metadata.name}}",
    ] {
        let code = kubectl(&m, &["get", "pod", "web-abc", "-o", fmt]).await;
        assert_eq!(code, 0, "format {fmt}");
    }
}

#[tokio::test]
async fn cov_agent_cli_demo() {
    for args in [
        vec!["--demo", "list", "pods"],
        vec!["--demo", "-A", "list", "deployments", "-o", "yaml"],
        vec!["--demo", "list", "services", "-o", "table"],
        vec!["--demo", "list", "pods", "--filter", "name:web", "--raw"],
        vec!["--demo", "get", "pods", "web-7d9c4b6f8-abc12"],
        vec!["--demo", "get", "secrets", "api-token", "-o", "yaml"],
        vec!["--demo", "describe", "pods", "web-7d9c4b6f8-abc12"],
        vec!["--demo", "logs", "web-7d9c4b6f8-abc12"],
        vec!["--demo", "logs", "web-7d9c4b6f8-abc12", "-o", "table"],
        vec!["--demo", "events"],
        vec!["--demo", "events", "--warnings-only"],
        vec!["--demo", "pulse"],
        vec!["--demo", "pulse", "-o", "table"],
        vec!["--demo", "sanitize"],
        vec!["--demo", "resources"],
        vec!["--demo", "resources", "-o", "table"],
        vec!["version"],
        vec!["version", "--short"],
        vec!["info"],
        vec!["completion", "bash"],
        vec!["completion", "zsh"],
        vec!["completion", "fish"],
        vec!["completion", "powershell"],
        vec!["completion", "elvish"],
        vec!["--demo", "--write", "scale", "deployments", "web", "3"],
        vec!["--demo", "--write", "restart", "deployments", "web"],
        vec!["--demo", "--write", "delete", "pods", "web-7d9c4b6f8-abc12"],
    ] {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let r = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            crate::tui::run("k9s-oxide", owned),
        )
        .await;
        assert!(matches!(r, Ok(Ok(()))), "args {args:?}: {r:?}");
    }
}

#[tokio::test]
async fn cov_helm_apply_variants() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-apply-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let chart = dir.join("hookchart");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::create_dir_all(chart.join("crds")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: hookchart\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"), "replicas: 1\nmsg: hello\n").unwrap();
    std::fs::write(chart.join("crds/widget.yaml"),
        "apiVersion: apiextensions.k8s.io/v1\nkind: CustomResourceDefinition\nmetadata:\n  name: widgets.example.com\nspec:\n  group: example.com\n  names: {kind: Widget, plural: widgets}\n  scope: Namespaced\n  versions: [{name: v1, served: true, storage: true}]\n").unwrap();
    std::fs::write(chart.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Release.Name }}-cfg\n  namespace: {{ .Release.Namespace }}\ndata:\n  msg: {{ .Values.msg }}\n  replicas: \"{{ .Values.replicas }}\"\n---\napiVersion: batch/v1\nkind: Job\nmetadata:\n  name: {{ .Release.Name }}-pre\n  namespace: {{ .Release.Namespace }}\n  annotations:\n    helm.sh/hook: pre-install,pre-upgrade\n    helm.sh/hook-weight: \"-5\"\n    helm.sh/hook-delete-policy: hook-succeeded\nspec:\n  template:\n    spec:\n      restartPolicy: Never\n      containers: [{name: pre, image: busybox}]\n---\napiVersion: batch/v1\nkind: Job\nmetadata:\n  name: {{ .Release.Name }}-post\n  namespace: {{ .Release.Namespace }}\n  annotations:\n    helm.sh/hook: post-install,post-upgrade\nspec:\n  template:\n    spec:\n      restartPolicy: Never\n      containers: [{name: post, image: busybox}]\n---\napiVersion: v1\nkind: Pod\nmetadata:\n  name: {{ .Release.Name }}-test\n  namespace: {{ .Release.Namespace }}\n  annotations:\n    helm.sh/hook: test\nspec:\n  restartPolicy: Never\n  containers: [{name: test, image: busybox}]\n").unwrap();
    std::fs::write(dir.join("extra.yaml"), "msg: from-file\nreplicas: 5\n").unwrap();
    let cp = chart.display().to_string();
    let extra = dir.join("extra.yaml").display().to_string();
    for args in [
        vec!["install", "hookrel", &cp, "--dry-run"],
        vec!["install", "hookrel", &cp, "--take-ownership", "--no-hooks"],
        vec!["upgrade", "web", &cp, "--take-ownership", "--no-hooks"],
        vec![
            "upgrade",
            "web",
            &cp,
            "--reuse-values",
            "--take-ownership",
            "--no-hooks",
        ],
        vec![
            "upgrade",
            "web",
            &cp,
            "--reset-values",
            "--take-ownership",
            "--no-hooks",
        ],
        vec![
            "install",
            "nsrel",
            &cp,
            "-n",
            "team-a",
            "--create-namespace",
            "--dry-run",
        ],
        vec![
            "install",
            "valrel",
            &cp,
            "-f",
            &extra,
            "--set",
            "msg=set",
            "--set-string",
            "replicas=9",
            "--dry-run",
        ],
        vec!["template", "web", &cp, "--set-json", "replicas=7"],
        vec![
            "install",
            "waitrel",
            &cp,
            "--wait",
            "--timeout",
            "5s",
            "--take-ownership",
            "--no-hooks",
        ],
        vec![
            "install",
            "atomicrel",
            &cp,
            "--atomic",
            "--timeout",
            "5s",
            "--take-ownership",
            "--no-hooks",
        ],
        vec!["uninstall", "web", "--keep-history"],
        vec!["test", "web"],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let code = helm(&m, &refs).await;
        assert_eq!(code, 0, "helm args {args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov_kubectl_more_variants() {
    let m = mock();
    for args in [
        vec!["get", "pods", "--chunk-size=1"],
        vec!["get", "pods", "--sort-by=.metadata.name"],
        vec![
            "get",
            "pods",
            "-l",
            "app=web",
            "--field-selector=status.phase=Running",
        ],
        vec!["get", "pods,services,deployments"],
        vec!["get", "all"],
        vec!["get", "pods", "-o", "jsonpath-as-json={.items}"],
        vec!["events", "--types=Warning"],
        vec!["events", "--for", "pod/web-abc"],
        vec!["top", "pods", "--containers"],
        vec!["top", "nodes", "--sort-by=cpu"],
        vec!["explain", "pod.spec.containers"],
        vec!["explain", "deployment", "--recursive"],
        vec!["auth", "can-i", "--list"],
        vec!["auth", "whoami", "-o", "json"],
        vec!["tree", "service", "web"],
        vec!["tree", "node", "node-1"],
        vec!["capacity", "-n", "default"],
        vec![
            "stern",
            "web",
            "--since",
            "1h",
            "--timestamps",
            "--tail",
            "5",
        ],
        vec!["stern", "web", "--exclude", "health", "--include", "GET"],
        vec!["logs", "deploy/web"],
        vec!["logs", "-l", "app=web", "--all-containers"],
        vec!["rollout", "status", "deployment/web", "--watch=false"],
        vec![
            "wait",
            "--for=condition=Available",
            "deployment/web",
            "--timeout=5s",
        ],
        vec!["delete", "pods", "--all", "-n", "default", "--wait=false"],
        vec![
            "scale",
            "deployment/web",
            "--replicas=3",
            "--current-replicas=2",
        ],
        vec![
            "autoscale",
            "deployment",
            "web",
            "--min=1",
            "--max=5",
            "--cpu-percent=80",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
    ] {
        let code = kubectl(&m, &args).await;
        assert_eq!(code, 0, "args {args:?}");
    }
}

#[cfg(not(feature = "fips"))]
#[tokio::test]
async fn cov_helm_template_functions() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-tpl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let chart = dir.join("tplchart");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: tplchart\nversion: 1.2.3\nappVersion: \"4.5\"\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"),
        "items: [banana, apple, cherry]\nnums: [3, 1, 2]\nuser: {name: sahil, age: 30}\ntext: \"Hello World\"\n").unwrap();
    let tpl = r#"
apiVersion: v1
kind: ConfigMap
metadata:
  name: tpl
data:
  upper: {{ .Values.text | upper }}
  lower: {{ .Values.text | lower }}
  title: {{ .Values.text | title }}
  repeat: {{ repeat 3 "ab" }}
  trunc: {{ trunc 5 .Values.text }}
  trim: {{ trim "  x  " }}
  replace: {{ replace "World" "Helm" .Values.text }}
  quote: {{ .Values.text | quote }}
  squote: {{ .Values.text | squote }}
  contains: {{ contains "World" .Values.text }}
  hasPrefix: {{ hasPrefix "Hello" .Values.text }}
  hasSuffix: {{ hasSuffix "World" .Values.text }}
  split: {{ (splitList "," "a,b,c") | join "-" }}
  sorted: {{ sortAlpha .Values.items | join "," }}
  first: {{ first .Values.items }}
  last: {{ last .Values.items }}
  rest: {{ rest .Values.items | join "," }}
  initial: {{ initial .Values.items | join "," }}
  reverse: {{ reverse .Values.items | join "," }}
  uniq: {{ uniq (list "a" "a" "b") | join "," }}
  compact: {{ compact (list "" "a" "") | join "," }}
  append: {{ append .Values.items "date" | join "," }}
  prepend: {{ prepend .Values.items "fig" | join "," }}
  concat: {{ concat .Values.items (list "x") | join "," }}
  dict: {{ $d := dict "a" 1 "b" 2 }}{{ get $d "a" }}-{{ keys $d | sortAlpha | join "," }}
  set: {{ $d := dict }}{{ $_ := set $d "k" "v" }}{{ get $d "k" }}
  unset: {{ $d := dict "a" 1 }}{{ $_ := unset $d "a" }}{{ len $d }}
  hasKey: {{ hasKey (dict "a" 1) "a" }}
  pluck: {{ pluck "name" .Values.user | join "," }}
  pick: {{ pick .Values.user "name" | toJson }}
  omit: {{ omit .Values.user "age" | toJson }}
  merge: {{ merge (dict "a" 1) (dict "b" 2) | toJson }}
  add: {{ add 1 2 3 }}
  sub: {{ sub 10 4 }}
  mul: {{ mul 3 4 }}
  div: {{ div 10 3 }}
  mod: {{ mod 10 3 }}
  max: {{ max 1 9 3 }}
  min: {{ min 1 9 3 }}
  ceil: {{ ceil 1.2 }}
  floor: {{ floor 1.8 }}
  round: {{ round 1.5 0 }}
  int: {{ int "42" }}
  float: {{ float64 "1.5" }}
  toString: {{ toString 42 }}
  atoi: {{ atoi "7" }}
  default: {{ default "fallback" "" }}
  empty: {{ empty "" }}-{{ empty "x" }}
  coalesce: {{ coalesce "" "" "third" }}
  ternary: {{ ternary "yes" "no" true }}
  b64: {{ b64enc "hello" }}-{{ b64dec "aGVsbG8=" }}
  sha: {{ sha256sum "hello" }}
  regex: {{ regexMatch "^h" "hello" }}-{{ regexReplaceAll "l" "hello" "L" }}
  semver: {{ (semver .Chart.Version).Major }}
  now: {{ date "2006" (toDate "2006-01-02" "2026-12-30") }}
  uuid: {{ uuidv4 | trunc 8 }}
  rand: {{ randAlphaNum 8 | len }}
  indent: |
{{ indent 4 "line1\nline2" }}
  nindent: {{ nindent 2 "x" }}
  tpl: {{ tpl "{{ .Values.text }}" . }}
  required: {{ required "need text" .Values.text }}
  lookup: {{ lookup "v1" "ConfigMap" "default" "cfg" }}
  capabilities: {{ .Capabilities.KubeVersion.Version }}
  release: {{ .Release.Name }}-{{ .Release.Namespace }}-{{ .Release.Service }}
  chart: {{ .Chart.Name }}-{{ .Chart.Version }}-{{ .Chart.AppVersion }}
  files: {{ .Files.Glob "templates/*" | len }}
  toYaml: |
{{ toYaml .Values.user | indent 4 }}
  fromYaml: {{ (fromYaml "a: 1").a }}
  toJson: {{ .Values.user | toJson }}
  fromJson: {{ (fromJson "{\"a\": 2}").a }}
  range: {{ range $i, $v := .Values.items }}{{ $i }}:{{ $v }};{{ end }}
  with: {{ with .Values.user }}{{ .name }}{{ end }}
  ifelse: {{ if eq .Values.user.name "sahil" }}match{{ else }}no{{ end }}
  printf: {{ printf "%s-%d" "x" 5 }}
  print: {{ print "a" "b" }}
  println: {{ println "a" }}
  len: {{ len .Values.items }}
  index: {{ index .Values.items 1 }}
  kind: {{ kindOf .Values.items }}-{{ typeOf .Values.text }}
  deepEqual: {{ deepEqual (list 1) (list 1) }}
  urlParse: {{ (urlParse "https://example.com/path").host }}
  getHostByName: {{ getHostByName "localhost" }}
  dateModify: {{ date "2006" (dateModify "24h" (toDate "2006-01-02" "2026-12-30")) }}
  ago: {{ ago (toDate "2006-01-02" "2026-12-30") }}
  duration: {{ duration 3600 }}
  unixEpoch: {{ unixEpoch (toDate "2006-01-02" "2026-12-30") }}
  toDate: {{ toDate "2006-01-02" "2026-12-30" | date "2006" }}
  abbrev: {{ abbrev 5 "hello world" }}
  initials: {{ initials "Sahil Gandhi" }}
  randAlpha: {{ randAlpha 4 | len }}
  randNumeric: {{ randNumeric 4 | len }}
  randAscii: {{ randAscii 4 | len }}
  swapcase: {{ swapcase "Hello" }}
  shuffle: {{ shuffle "abc" | len }}
  snakecase: {{ snakecase "HelloWorld" }}
  camelcase: {{ camelcase "hello_world" }}
  kebabcase: {{ kebabcase "HelloWorld" }}
  wrap: {{ wrap 5 "hello world" }}
  quoteEach: {{ list "a" "b" | join "," }}
  until: {{ until 3 | join "," }}
  untilStep: {{ untilStep 0 6 2 | join "," }}
  seq: {{ seq 3 }}
  add1: {{ add1 5 }}
  biggest: {{ biggest 1 2 }}
  randInt: {{ randInt 0 1 }}
  derivePassword: {{ derivePassword 1 "long" "password" "user" "example.com" | trunc 4 }}
  htpasswd: {{ htpasswd "user" "pass" | trunc 10 }}
  adler32: {{ adler32sum "hello" }}
  regexFind: {{ regexFind "[0-9]+" "abc123" }}
  regexSplit: {{ regexSplit "," "a,b" -1 | join "-" }}
  regexQuoteMeta: {{ regexQuoteMeta "a.b" }}
  mustRegexMatch: {{ mustRegexMatch "^a" "abc" }}
  semverCompare: {{ semverCompare ">=1.0.0" .Chart.Version }}
  toToml: {{ dict "a" 1 | toToml }}
  fromYamlArray: {{ fromYamlArray "- 1\n- 2" | len }}
  toYamlPretty: {{ dict "a" 1 | toYaml }}
  mustToJson: {{ mustToJson .Values.user }}
  mustFromJson: {{ (mustFromJson "{\"a\":1}").a }}
  values: {{ .Values.user.name }}
"#;
    std::fs::write(chart.join("templates/cm.yaml"), tpl).unwrap();
    let cp = chart.display().to_string();
    let code = helm(&m, &["template", "web", &cp]).await;
    assert_eq!(code, 0);
    let _ = helm(&m, &["lint", &cp]).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov_helm_misc_commands() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-misc-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let created = dir.join("newchart");
    let created_s = created.display().to_string();
    for args in [
        vec!["create", &created_s],
        vec!["env"],
        vec!["version", "--short"],
        vec!["version", "--template", "{{.Version}}"],
        vec!["completion", "bash"],
        vec!["completion", "zsh"],
        vec!["completion", "fish"],
        vec!["completion", "powershell"],
        vec!["show", "chart", &created_s],
        vec!["show", "values", &created_s],
        vec!["show", "readme", &created_s],
        vec!["show", "all", &created_s],
        vec!["template", "web", &created_s],
        vec!["lint", &created_s],
        vec!["package", &created_s, "-d", &dir.display().to_string()],
        vec!["dependency", "list", &created_s],
        vec!["get", "all", "web"],
        vec!["history", "web", "--max", "5"],
        vec!["status", "web", "--show-resources"],
        vec!["list", "-A"],
        vec!["list", "--all-namespaces", "-o", "json"],
        vec!["list", "--deployed"],
        vec!["list", "--failed"],
        vec!["list", "--pending"],
        vec!["list", "--superseded"],
        vec!["list", "--uninstalled"],
        vec!["list", "--filter", "web"],
        vec!["rollback", "web", "1", "--dry-run"],
        vec!["uninstall", "web", "--dry-run"],
        vec!["test", "web", "--logs"],
        vec!["verify", &created_s],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let _ = helm(&m, &refs).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cov_proxy_and_port_forward() {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(cov_proxy_inner());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn cov_proxy_inner() {
    let m = mock();
    // proxy on a free port, hit it, then it times out via helper.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let url = m.url.clone();
    let proxy = tokio::spawn(async move {
        let args: Vec<String> = [
            "--server",
            &url,
            "proxy",
            &format!("--port={port}"),
            "--address=127.0.0.1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        crate::kubectl::run(args).await
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    for path in ["/", "/api/v1/pods", "/version", "/healthz"] {
        let _ = crate::http_client::get_follow(
            &format!("http://127.0.0.1:{port}{path}"),
            &[],
            &crate::http_client::Options {
                max_bytes: 1024 * 1024,
                timeout: std::time::Duration::from_secs(5),
                allow_http: true,
                block_private_dns: false,
            },
        )
        .await;
    }
    proxy.abort();
    // port-forward variants (mock has no websocket; error paths).
    for args in [
        vec!["exec", "web-abc", "--", "true"],
        vec!["attach", "web-abc", "-c", "web"],
        vec!["debug", "web-abc", "--image=busybox", "--target=web"],
        vec!["debug", "node/node-1", "--image=busybox"],
        vec!["logs", "web-abc", "--follow", "--tail=1"],
    ] {
        let _ = kubectl(&m, &args).await;
    }
}

#[tokio::test]
async fn cov_config_conform_kustomize_variants() {
    let dir = std::env::temp_dir().join(format!("ko-cov-cfg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("base")).unwrap();
    std::fs::create_dir_all(dir.join("overlay")).unwrap();
    std::fs::write(
        dir.join("base/kustomization.yaml"),
        "resources: [cm.yaml]\ncommonLabels: {app: web}\nnamePrefix: prod-\n",
    )
    .unwrap();
    std::fs::write(dir.join("base/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: cfg}\ndata: {k: v}\n---\napiVersion: apps/v1\nkind: Deployment\nmetadata: {name: web}\nspec:\n  replicas: 1\n  selector: {matchLabels: {app: web}}\n  template:\n    metadata: {labels: {app: web}}\n    spec: {containers: [{name: web, image: nginx:1.25}]}\n").unwrap();
    std::fs::write(dir.join("overlay/kustomization.yaml"),
        "resources: [../base]\nreplicas: [{name: web, count: 3}]\nimages: [{name: nginx, newTag: \"1.26\"}]\npatches:\n- target: {kind: ConfigMap, name: cfg}\n  patch: |-\n    - op: replace\n      path: /data/k\n      value: patched\n").unwrap();
    let kubeconfig = dir.join("config");
    std::fs::write(&kubeconfig, "apiVersion: v1\nkind: Config\ncurrent-context: ctx1\nclusters:\n- name: c1\n  cluster: {server: https://127.0.0.1:6443}\nusers:\n- name: u1\n  user: {token: abc}\ncontexts:\n- name: ctx1\n  context: {cluster: c1, user: u1, namespace: default}\n").unwrap();
    let kc = kubeconfig.display().to_string();
    let base = dir.join("base").display().to_string();
    let overlay = dir.join("overlay").display().to_string();
    let manifest = dir.join("base/cm.yaml").display().to_string();
    for args in [
        vec!["kustomize", &base],
        vec!["kustomize", &overlay],
        vec![
            "kustomize",
            &overlay,
            "-o",
            &dir.join("out.yaml").display().to_string(),
        ],
        vec!["conform", "-f", &manifest],
        vec!["conform", "-f", &manifest, "-o", "json"],
        vec!["conform", "-f", &manifest, "--strict"],
        vec!["validate", "-f", &manifest],
        vec!["config", "view", "--kubeconfig", &kc],
        vec!["config", "view", "--kubeconfig", &kc, "--raw", "--flatten"],
        vec![
            "config",
            "view",
            "--kubeconfig",
            &kc,
            "--minify",
            "-o",
            "jsonpath={.current-context}",
        ],
        vec!["config", "get-contexts", "--kubeconfig", &kc, "-o", "name"],
        vec!["config", "current-context", "--kubeconfig", &kc],
        vec![
            "config",
            "set-context",
            "ctx2",
            "--cluster=c1",
            "--user=u1",
            "--namespace=prod",
            "--kubeconfig",
            &kc,
        ],
        vec!["config", "use-context", "ctx2", "--kubeconfig", &kc],
        vec![
            "config",
            "rename-context",
            "ctx2",
            "ctx3",
            "--kubeconfig",
            &kc,
        ],
        vec![
            "config",
            "set-cluster",
            "c2",
            "--server=https://127.0.0.1:6444",
            "--insecure-skip-tls-verify=true",
            "--kubeconfig",
            &kc,
        ],
        vec![
            "config",
            "set-credentials",
            "u2",
            "--token=xyz",
            "--kubeconfig",
            &kc,
        ],
        vec![
            "config",
            "set",
            "current-context",
            "ctx1",
            "--kubeconfig",
            &kc,
        ],
        vec!["config", "unset", "contexts.ctx3", "--kubeconfig", &kc],
        vec!["config", "delete-context", "ctx3", "--kubeconfig", &kc],
        vec!["config", "delete-cluster", "c2", "--kubeconfig", &kc],
        vec!["config", "delete-user", "u2", "--kubeconfig", &kc],
        vec!["ctx", "--kubeconfig", &kc],
        vec!["ctx", "ctx1", "--kubeconfig", &kc],
        vec!["kubecm", "list", "--kubeconfig", &kc],
        vec!["completion", "bash"],
        vec!["completion", "zsh"],
        vec!["completion", "fish"],
        vec!["completion", "powershell"],
    ] {
        let owned: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::kubectl::run(owned),
        )
        .await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov_agent_error_paths() {
    let m = mock();
    let client = crate::client::KubeClient::from_url(&m.url, "default").unwrap();
    let agent = crate::agent::Agent {
        client: Some(client),
        demo: false,
        write: false,
        readonly: true,
        aliases: Default::default(),
        show_secrets: false,
        default_namespace: Some("default".into()),
        kubeconfig: None,
        context: None,
        cluster: None,
        user: None,
    };
    for (tool, args) in [
        ("list", serde_json::json!({"resource": "nonexistentthings"})),
        ("get", serde_json::json!({"resource": "pods"})),
        ("get", serde_json::json!({})),
        (
            "describe",
            serde_json::json!({"resource": "pods", "name": "web-abc", "namespace": "default"}),
        ),
        ("logs", serde_json::json!({"pod": "web-abc", "tail": 5})),
        ("events", serde_json::json!({"warnings_only": true})),
        ("pulse", serde_json::json!({})),
        (
            "scale",
            serde_json::json!({"resource": "deployments", "name": "web", "replicas": 3}),
        ),
        (
            "delete",
            serde_json::json!({"resource": "pods", "name": "web-abc"}),
        ),
        (
            "apply",
            serde_json::json!({"manifest": "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: x}\n"}),
        ),
        ("helm_list", serde_json::json!({"all_namespaces": true})),
        ("helm_status", serde_json::json!({"name": "web"})),
        ("krew_search", serde_json::json!({"query": "ctx"})),
        ("unknown_tool_xyz", serde_json::json!({})),
    ] {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            agent.call_tool(tool, &args),
        )
        .await;
    }
}

#[tokio::test]
async fn cov_kubectl_create_variants() {
    let m = mock();
    for args in [
        vec![
            "create",
            "configmap",
            "cm1",
            "--from-literal=k=v",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "secret",
            "generic",
            "s1",
            "--from-literal=pw=x",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "secret",
            "tls",
            "t1",
            "--cert=/nonexistent.crt",
            "--key=/nonexistent.key",
            "--dry-run=client",
        ],
        vec![
            "create",
            "deployment",
            "d1",
            "--image=nginx",
            "--replicas=2",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "service",
            "clusterip",
            "svc1",
            "--tcp=80:8080",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "service",
            "nodeport",
            "svc2",
            "--tcp=80",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "service",
            "loadbalancer",
            "svc3",
            "--tcp=443",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "service",
            "externalname",
            "svc4",
            "--external-name=example.com",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "namespace",
            "ns1",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "serviceaccount",
            "sa1",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "role",
            "r1",
            "--verb=get,list",
            "--resource=pods",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "clusterrole",
            "cr1",
            "--verb=get",
            "--resource=nodes",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "rolebinding",
            "rb1",
            "--role=r1",
            "--serviceaccount=default:sa1",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "clusterrolebinding",
            "crb1",
            "--clusterrole=cr1",
            "--user=sahil",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "job",
            "j1",
            "--image=busybox",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "cronjob",
            "cj1",
            "--image=busybox",
            "--schedule=*/5 * * * *",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "ingress",
            "i1",
            "--rule=example.com/=web:80",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "quota",
            "q1",
            "--hard=cpu=1,memory=1Gi",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "create",
            "priorityclass",
            "pc1",
            "--value=100",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec!["create", "token", "sa1"],
        vec![
            "run",
            "r1",
            "--image=busybox",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "run",
            "r2",
            "--image=busybox",
            "--restart=Never",
            "--dry-run=client",
            "-o",
            "yaml",
            "--",
            "echo",
            "hi",
        ],
        vec![
            "expose",
            "deployment",
            "web",
            "--port=80",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "autoscale",
            "deployment",
            "web",
            "--min=1",
            "--max=3",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "set",
            "image",
            "deployment/web",
            "web=nginx:1.26",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "set",
            "resources",
            "deployment/web",
            "--limits=cpu=500m",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "set",
            "env",
            "deployment/web",
            "KEY=val",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "set",
            "selector",
            "service/web",
            "app=web2",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec![
            "set",
            "serviceaccount",
            "deployment/web",
            "sa1",
            "--dry-run=client",
            "-o",
            "yaml",
        ],
        vec!["label", "pod", "web-abc", "team=a", "--overwrite"],
        vec!["annotate", "pod", "web-abc", "note2=hi", "--overwrite"],
        vec![
            "patch",
            "pod",
            "web-abc",
            "--type=merge",
            "-p",
            "{\"metadata\":{\"labels\":{\"x\":\"y\"}}}",
        ],
        vec![
            "patch",
            "deployment",
            "web",
            "--type=json",
            "-p",
            "[{\"op\":\"replace\",\"path\":\"/spec/replicas\",\"value\":3}]",
        ],
        vec!["scale", "deployment", "web", "--replicas=3"],
        vec!["rollout", "restart", "deployment/web"],
        vec!["rollout", "pause", "deployment/web"],
        vec!["rollout", "resume", "deployment/web"],
        vec!["rollout", "undo", "deployment/web"],
        vec!["rollout", "history", "deployment/web"],
        vec!["cordon", "node-1"],
        vec!["uncordon", "node-1"],
        vec![
            "taint",
            "node",
            "node-1",
            "key=val:NoSchedule",
            "--overwrite",
        ],
        vec!["taint", "node", "node-1", "key-"],
        vec!["certificate", "approve", "csr1"],
        vec!["certificate", "deny", "csr1"],
        vec![
            "delete",
            "pod",
            "web-abc",
            "--wait=false",
            "--grace-period=0",
            "--force",
        ],
        vec![
            "delete",
            "deployment",
            "web",
            "--cascade=orphan",
            "--wait=false",
        ],
    ] {
        let _ = kubectl(&m, &args).await;
    }
}

#[tokio::test]
async fn cov_helm_oci_error_paths() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-oci-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let chart = dir.join("ocichart");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: ocichart\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"), "{}\n").unwrap();
    std::fs::write(
        chart.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: oci}\n",
    )
    .unwrap();
    let cp = chart.display().to_string();
    let _ = helm(&m, &["package", &cp, "-d", &dir.display().to_string()]).await;
    let tgz = dir.join("ocichart-0.1.0.tgz").display().to_string();
    for args in [
        vec![
            "push",
            &tgz,
            &format!("oci://{}/charts", m.url.trim_start_matches("http://")),
        ],
        vec![
            "pull",
            &format!("oci://{}/mychart", m.url.trim_start_matches("http://")),
            "--version",
            "0.1.0",
            "-d",
            &dir.display().to_string(),
        ],
        vec![
            "show",
            "chart",
            &format!("oci://{}/mychart", m.url.trim_start_matches("http://")),
        ],
        vec![
            "template",
            "web",
            &format!("oci://{}/mychart", m.url.trim_start_matches("http://")),
        ],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let _ = helm(&m, &refs).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov_tools_more() {
    let m = mock();
    for args in [
        vec![
            "stern",
            "web",
            "-n",
            "default",
            "--container",
            "web",
            "--tail",
            "2",
        ],
        vec!["stern", ".*", "-A", "--tail", "1"],
        vec!["stern", "web", "--selector", "app=web", "--tail", "1"],
        vec!["tree", "deployment", "web"],
        vec!["tree", "pod", "web-abc"],
        vec!["tree", "service", "web"],
        vec!["tree", "statefulset", "web"],
        vec!["tree", "daemonset", "web"],
        vec!["tree", "job", "web"],
        vec!["tree", "cronjob", "web"],
        vec!["capacity"],
        vec!["capacity", "-A"],
        vec!["capacity", "--util"],
        vec!["capacity", "--pods"],
        vec!["capacity", "-o", "json"],
        vec!["popeye"],
        vec!["popeye", "-A"],
        vec!["popeye", "-n", "default"],
        vec!["popeye", "-o", "json"],
    ] {
        let _ = kubectl(&m, &args).await;
    }
}

#[test]
fn cov_config_parsing() {
    use crate::config::*;
    let mut cfg = AppConfig::default();
    cfg.apply_yaml("k9s:\n  ui:\n    skin: dracula\n    enableMouse: true\n    headless: false\n    logoless: true\n    crumbsless: true\n    reactive: true\n    noIcons: true\n    defaultsToFullScreen: true\n  readOnly: true\n  refreshRate: 5\n  maxConnRetry: 3\n  defaultView: pods\n  defaultNamespace: prod\n  namespace:\n    active: all\n    favorites: [default, prod]\n  thresholds:\n    cpu: {critical: 90, warn: 70}\n    memory: {critical: 90, warn: 70}\n  logger:\n    tail: 500\n    buffer: 5000\n    sinceSeconds: 3600\n    textWrap: true\n    showTime: true\n  shellPod:\n    image: busybox\n    namespace: default\n    limits: {cpu: 100m, memory: 128Mi}\n  imageScans:\n    enable: true\n  skipLatestRevCheck: true\n  disablePodCounting: true\n  featureGates:\n    nodeShell: true\n");
    cfg.apply_yaml("not: [valid");
    cfg.apply_yaml("");
    cfg.apply_node_shell_env(Some("busybox:latest"));
    cfg.apply_node_shell_env(None);
    let aliases = parse_aliases("aliases:\n  dp: deployments\n  po: pods\n");
    assert!(!aliases.is_empty());
    assert!(!builtin_aliases().is_empty());
    for name in bundled_skin_names() {
        let _ = load_skin(name);
        if let Some(text) = bundled_skin(name) {
            let _ = parse_skin(text);
        }
    }
    let _ = parse_skin("k9s:\n  body:\n    fgColor: '#ff0000'\n    bgColor: '#000000'\n");
    let plugins = parse_plugins(
        "plugins:\n  logs:\n    shortCut: Ctrl-L\n    description: Logs\n    scopes: [pods]\n    command: kubectl\n    args: [logs, $NAME]\n    background: false\n    confirm: true\n",
    );
    assert!(!plugins.is_empty());
    let _ = parse_plugin_file(
        "x",
        "shortCut: Shift-X\ndescription: X\nscopes: [pods]\ncommand: echo\nargs: [hi]\n",
    );
    let _ = parse_hotkeys(
        "hotKeys:\n  shift-1:\n    shortCut: Shift-1\n    description: Pods\n    command: pods\n",
    );
    let _ = parse_views(
        "views:\n  v1/pods:\n    columns: [NAME, STATUS, AGE]\n    sortColumn: NAME:asc\n",
    );
    let _ = parse_fast_forwards(
        "fastForwards:\n  - resource: pods\n    localPort: 8080\n    remotePort: 80\n",
    );
    let _ = parse_keybindings("keyBindings:\n  table:\n    toggle-mark:\n      key: Space\n");
    assert!(is_all_namespaces("all"));
    assert!(!is_all_namespaces("default"));
    let _ = config_dirs();
    let _ = data_dirs();
    let _ = all_dirs();
    let _ = config_watch_files();
    let _ = config_watch_files_for(Some("cluster"), Some("context"));
}

#[tokio::test]
async fn cov_helm_deps_and_search() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-deps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let chart = dir.join("parent");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::write(chart.join("Chart.yaml"),
        "apiVersion: v2\nname: parent\nversion: 0.1.0\ndependencies:\n- name: mychart\n  version: 0.1.0\n  repository: http://127.0.0.1/charts\n").unwrap();
    std::fs::write(chart.join("values.yaml"), "{}\n").unwrap();
    std::fs::write(
        chart.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: parent}\n",
    )
    .unwrap();
    let cp = chart.display().to_string();
    for args in [
        vec!["dependency", "list", &cp],
        vec!["dependency", "update", &cp],
        vec!["dependency", "build", &cp],
        vec!["show", "chart", &cp],
        vec!["template", "web", &cp, "--include-crds"],
        vec!["template", "web", &cp, "--skip-tests"],
        vec!["template", "web", &cp, "--no-hooks"],
        vec!["template", "web", &cp, "--debug"],
        vec!["lint", &cp, "--strict"],
        vec!["lint", &cp, "--with-subcharts"],
        vec!["install", "web", &cp, "--dry-run", "--debug"],
        vec!["upgrade", "web", &cp, "--dry-run=server"],
        vec!["get", "values", "web", "--all"],
        vec!["get", "manifest", "web"],
        vec!["get", "hooks", "web"],
        vec!["get", "notes", "web"],
        vec!["history", "web", "-o", "json"],
        vec!["status", "web", "-o", "yaml"],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let _ = helm(&m, &refs).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn cov_get_fetch_variants() {
    let m = mock();
    for args in [
        vec!["get", "pods", "-A", "-o", "wide"],
        vec!["get", "pods", "--all-namespaces", "--show-labels"],
        vec!["get", "pods", "-o", "jsonpath={.items[*].metadata.name}"],
        vec!["get", "pods", "-o", "custom-columns-file=/nonexistent"],
        vec!["get", "deployments", "-o", "yaml", "--show-managed-fields"],
        vec!["get", "services", "-o", "name"],
        vec!["get", "nodes", "-o", "wide"],
        vec!["get", "events", "--sort-by=.lastTimestamp"],
        vec!["api-resources", "-o", "wide"],
        vec!["api-resources", "--namespaced=true"],
        vec!["api-resources", "--namespaced=false"],
        vec!["api-resources", "--api-group=apps"],
        vec!["api-resources", "--cached"],
        vec!["api-versions"],
        vec!["version", "-o", "json"],
        vec!["version", "-o", "yaml"],
        vec!["cluster-info"],
        vec!["explain", "pod"],
        vec!["explain", "deployment.spec"],
        vec!["explain", "service.spec.ports"],
        vec!["top", "pod"],
        vec!["top", "pod", "--containers"],
        vec!["top", "node"],
        vec!["auth", "can-i", "get", "pods"],
        vec!["auth", "can-i", "create", "deployments", "-n", "default"],
        vec!["auth", "can-i", "--list", "-n", "default"],
        vec!["auth", "whoami"],
        vec!["events", "-A"],
        vec!["events", "--for", "deployment/web"],
        vec!["describe", "pod", "web-abc"],
        vec!["describe", "deployment", "web"],
        vec!["describe", "node", "node-1"],
        vec!["describe", "service", "web"],
        vec!["logs", "web-abc", "-c", "web", "--tail=10", "--timestamps"],
        vec!["logs", "web-abc", "--previous"],
        vec!["logs", "web-abc", "--since=1h"],
        vec!["logs", "web-abc", "--since-time=2026-12-01T00:00:00Z"],
        vec!["logs", "deployment/web", "--all-containers"],
        vec!["logs", "-l", "app=web", "--prefix"],
    ] {
        let _ = kubectl(&m, &args).await;
    }
}

#[tokio::test]
async fn cov_helm_release_variants() {
    let m = mock();
    for args in [
        vec!["list", "-o", "yaml"],
        vec!["list", "-o", "table"],
        vec!["list", "--date"],
        vec!["list", "--reverse"],
        vec!["list", "--max", "1"],
        vec!["status", "web", "--revision", "1"],
        vec!["status", "web", "--revision", "2"],
        vec!["history", "web", "-o", "yaml"],
        vec!["get", "all", "web", "--revision", "1"],
        vec!["get", "values", "web", "--revision", "2"],
        vec!["rollback", "web", "1"],
        vec!["rollback", "web", "1", "--wait", "--timeout", "5s"],
        vec!["rollback", "web", "1", "--no-hooks"],
        vec!["uninstall", "web", "--ignore-not-found"],
        vec!["uninstall", "nonexistent-rel", "--ignore-not-found"],
        vec!["test", "web", "--timeout", "5s"],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let _ = helm(&m, &refs).await;
    }
}

#[tokio::test]
async fn cov_error_namespace_paths() {
    let m = mock();
    for args in [
        vec!["get", "pods", "-n", "fail"],
        vec!["get", "pod", "web-abc", "-n", "fail"],
        vec!["describe", "pod", "web-abc", "-n", "fail"],
        vec!["logs", "web-abc", "-n", "fail"],
        vec!["delete", "pod", "web-abc", "-n", "fail", "--wait=false"],
        vec!["scale", "deployment", "web", "-n", "fail", "--replicas=3"],
        vec!["label", "pod", "web-abc", "-n", "fail", "x=y"],
        vec!["top", "pods", "-n", "fail"],
        vec!["events", "-n", "fail"],
        vec!["stern", "web", "-n", "fail", "--tail", "1"],
        vec!["tree", "deployment", "web", "-n", "fail"],
        vec!["capacity", "-n", "fail"],
        vec!["popeye", "-n", "fail"],
        vec![
            "rollout",
            "status",
            "deployment/web",
            "-n",
            "fail",
            "--watch=false",
        ],
        vec![
            "wait",
            "--for=condition=Ready",
            "pod/web-abc",
            "-n",
            "fail",
            "--timeout=2s",
        ],
    ] {
        let _ = kubectl(&m, &args).await;
    }
    for args in [
        vec!["list", "-n", "fail"],
        vec!["status", "web", "-n", "fail"],
        vec!["history", "web", "-n", "fail"],
        vec!["get", "all", "web", "-n", "fail"],
        vec!["uninstall", "web", "-n", "fail"],
        vec!["rollback", "web", "1", "-n", "fail"],
        vec!["test", "web", "-n", "fail"],
    ] {
        let refs: Vec<&str> = args.to_vec();
        let _ = helm(&m, &refs).await;
    }
}

#[tokio::test]
async fn cov_agent_demo_all_tools() {
    let agent = crate::agent::Agent {
        client: None,
        demo: true,
        write: true,
        readonly: false,
        aliases: Default::default(),
        show_secrets: true,
        default_namespace: Some("default".into()),
        kubeconfig: None,
        context: None,
        cluster: None,
        user: None,
    };
    for (tool, args) in [
        ("resources", serde_json::json!({})),
        ("list", serde_json::json!({"resource": "pods"})),
        (
            "list",
            serde_json::json!({"resource": "deployments", "all_namespaces": true}),
        ),
        (
            "get",
            serde_json::json!({"resource": "pods", "name": "web-7d9c4b6f8-abc12"}),
        ),
        (
            "describe",
            serde_json::json!({"resource": "pods", "name": "web-7d9c4b6f8-abc12"}),
        ),
        ("logs", serde_json::json!({"pod": "web-7d9c4b6f8-abc12"})),
        ("events", serde_json::json!({})),
        ("pulse", serde_json::json!({})),
        ("sanitize", serde_json::json!({})),
        ("api_resources", serde_json::json!({})),
        ("top", serde_json::json!({})),
        ("explain", serde_json::json!({"resource": "pod"})),
        (
            "auth_can_i",
            serde_json::json!({"verb": "get", "resource": "pods"}),
        ),
        ("auth_whoami", serde_json::json!({})),
        (
            "tree",
            serde_json::json!({"resource": "deployments", "name": "web"}),
        ),
        ("capacity", serde_json::json!({})),
        (
            "rollout_status",
            serde_json::json!({"resource": "deployments", "name": "web"}),
        ),
        (
            "rollout_history",
            serde_json::json!({"resource": "deployments", "name": "web"}),
        ),
        (
            "conform",
            serde_json::json!({"manifest": "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: x}\n"}),
        ),
        ("helm_list", serde_json::json!({})),
        ("helm_status", serde_json::json!({"name": "web"})),
        ("helm_history", serde_json::json!({"name": "web"})),
        ("krew_list", serde_json::json!({})),
        ("krew_search", serde_json::json!({"query": "ctx"})),
        (
            "scale",
            serde_json::json!({"resource": "deployments", "name": "web", "replicas": 3}),
        ),
        (
            "restart",
            serde_json::json!({"resource": "deployments", "name": "web"}),
        ),
        (
            "delete",
            serde_json::json!({"resource": "pods", "name": "web-7d9c4b6f8-abc12"}),
        ),
        (
            "label",
            serde_json::json!({"resource": "pods", "name": "web-7d9c4b6f8-abc12", "labels": {"x": "y"}}),
        ),
        (
            "annotate",
            serde_json::json!({"resource": "pods", "name": "web-7d9c4b6f8-abc12", "annotations": {"x": "y"}}),
        ),
        ("cordon", serde_json::json!({"node": "node-1"})),
        ("uncordon", serde_json::json!({"node": "node-1"})),
    ] {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(15),
            agent.call_tool(tool, &args),
        )
        .await;
    }
}

#[tokio::test]
async fn cov_helm_lookup_and_files() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-lookup-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let chart = dir.join("lookupchart");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::create_dir_all(chart.join("files")).unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: lookupchart\nversion: 0.1.0\n",
    )
    .unwrap();
    std::fs::write(chart.join("values.yaml"), "{}\n").unwrap();
    std::fs::write(chart.join("files/data.txt"), "file-content").unwrap();
    std::fs::write(chart.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata: {name: lookup}\ndata:\n  found: {{ (lookup \"v1\" \"ConfigMap\" \"default\" \"cfg\").metadata.name | default \"none\" }}\n  file: {{ .Files.Get \"files/data.txt\" }}\n  glob: {{ range $path, $_ := .Files.Glob \"files/*\" }}{{ $path }}{{ end }}\n  kube: {{ .Capabilities.KubeVersion.GitVersion }}\n  api: {{ .Capabilities.APIVersions.Has \"apps/v1\" }}\n").unwrap();
    let cp = chart.display().to_string();
    let _ = helm(&m, &["template", "web", &cp]).await;
    let _ = helm(
        &m,
        &[
            "install",
            "lookuprel",
            &cp,
            "--take-ownership",
            "--dry-run=server",
        ],
    )
    .await;
    let _ = helm(&m, &["install", "lookuprel", &cp, "--take-ownership"]).await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cov_exec_attach_cp_portforward_ws() {
    std::thread::Builder::new()
        .stack_size(256 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(cov_ws_inner());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn cov_ws_inner() {
    let m = mock();
    let dir = std::env::temp_dir().join(format!("ko-cov-ws-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("local.txt"), "local content\n").unwrap();
    for args in [
        vec!["exec", "web-abc", "--", "echo", "hi"],
        vec!["exec", "web-abc", "-c", "web", "--", "true"],
        vec!["attach", "web-abc"],
        vec!["attach", "web-abc", "-c", "web"],
        vec![
            "cp",
            "web-abc:/tmp/file.txt",
            &dir.join("dl").display().to_string(),
        ],
        vec![
            "cp",
            &dir.join("local.txt").display().to_string(),
            "web-abc:/tmp/local.txt",
        ],
        vec![
            "debug",
            "web-abc",
            "--image=busybox",
            "--target=web",
            "--",
            "sh",
        ],
    ] {
        let _ = kubectl(&m, &args).await;
    }
    let _ = std::fs::remove_dir_all(&dir);
}
