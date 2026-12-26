const POSITIONALS_VALUE_FLAGS: &[&str] = &[
    "-p",
    "--patch",
    "--set",
    "--set-string",
    "--set-json",
    "--set-file",
    "--set-literal",
    "--values",
    "--show-only",
    "--output-dir",
    "--kube-version",
    "--api-versions",
    "--destination",
    "-d",
    "--history-max",
    "--keyring",
    "--username",
    "--password",
    "--ca-file",
    "--cert-file",
    "--key-file",
    "--timeout",
    "--version",
    "--repo",
    "--type",
    "--replicas",
    "--port",
    "--target-port",
    "--name",
    "--manifest",
    "--archive",
    "--image",
    "--restart",
    "--min",
    "--max",
    "--cpu-percent",
    "--for",
    "--timeout",
    "--to-revision",
    "--grace-period",
    "--limits",
    "--requests",
    "--from-literal",
    "--from-file",
    "-c",
    "--container",
    "--tail",
    "--since",
    "--selector",
    "-l",
    "--field-selector",
    "--include",
    "--exclude",
    "--output",
    "-output",
    "--kubernetes-version",
    "-kubernetes-version",
    "--schema-location",
    "--api-version",
    "--cert",
    "--key",
    "--docker-server",
    "--docker-username",
    "--docker-password",
    "--docker-email",
    "--duration",
    "--address",
    "--include",
    "--exclude",
    "--from-env-file",
    "--tcp",
    "--external-name",
    "--clusterip",
    "--schedule",
    "--limits",
    "--requests",
    "--certificate-authority",
    "--tls-server-name",
    "--proxy-url",
    "--field-manager",
    "--prune-allowlist",
    "--api-group",
    "--verbs",
    "--categories",
    "--kustomize",
    "-k",
    "--cascade",
    "--description",
    "--node-port",
    "--from",
    "-d",
    "--patch-file",
    "--subresource",
    "--current-replicas",
    "--protocol",
    "--env",
    "--overrides",
    "--labels",
    "--group",
    "--serviceaccount",
    "--revision",
    "--since-time",
    "--limit-bytes",
    "--chunk-size",
    "--raw",
    "--audience",
    "--rule",
    "--class",
    "--annotation",
    "--verb",
    "--resource",
    "--resource-name",
    "--role",
    "--clusterrole",
    "--hard",
    "--value",
    "--preemption-policy",
    "--min-available",
    "--max-unavailable",
    "--copy-to",
    "--target",
    "--reject-paths",
    "--api-prefix",
];

/// Positionals from rest, skipping flags and their values.
pub fn positionals(rest: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if arg == "--" {
            out.extend_from_slice(&rest[i + 1..]);
            break;
        }
        if POSITIONALS_VALUE_FLAGS.contains(&arg.as_str()) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') && arg != "-" {
            i += 1;
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    out
}

pub fn flag_value(rest: &[String], flag: &str) -> Option<String> {
    // pflag semantics: last occurrence wins.
    let mut result = None;
    let mut iter = rest.iter().take_while(|a| a.as_str() != "--");
    while let Some(arg) = iter.next() {
        if arg == flag {
            if let Some(value) = iter.next() {
                result = Some(value.clone());
            }
        } else if let Some(v) = arg.strip_prefix(&format!("{flag}=")) {
            result = Some(v.to_string());
        }
    }
    result
}
