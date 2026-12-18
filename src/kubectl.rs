// SPDX-License-Identifier: Apache-2.0
//! kubectl port: `kubectl-oxide` binary and `ko kubectl`.
//!
//! Parity tracked in KUBECTL_PARITY.md; differential-tested against
//! real kubectl on the envtest cluster. Shares the resource registry
//! and dynamic client with the TUI.

use anyhow::{Result, bail};
use clap::Parser;
use serde_json::{Value, json};

use crate::cli::Cli;
use crate::client::KubeClient;
use crate::resource::{
    Gvr, Resolved, ResourceDef, columns_for, now_unix, obj_name, obj_namespace, registry, resolve,
    row_for,
};

#[derive(Default, Debug, Clone)]
pub struct GlobalOpts {
    pub namespace: Option<String>,
    pub all_namespaces: bool,
    pub output: Option<String>,
    pub selector: Option<String>,
    pub field_selector: Option<String>,
    pub sort_by: Option<String>,
    pub show_labels: bool,
    pub no_headers: bool,
    pub watch: bool,
    pub watch_only: bool,
    pub color: bool,
    pub show_managed_fields: bool,
    pub ignore_not_found: bool,
    pub filename: Vec<String>,
    pub dry_run: Option<String>,
    pub context: Option<String>,
    pub kubeconfig: Option<String>,
    pub cluster: Option<String>,
    pub user: Option<String>,
    pub impersonate: Option<String>,
    pub impersonate_groups: Vec<String>,
    pub token: Option<String>,
    pub insecure: bool,
    pub server: Option<String>,
    pub rest: Vec<String>,
    /// Verbatim argv after `--` (exec/run/debug command).
    pub after_dashdash: Vec<String>,
}

/// Split kubectl-style args into global options and positionals.
/// Flags may appear anywhere, like kubectl.
pub fn parse_args(args: &[String]) -> Result<GlobalOpts> {
    parse_args_for("", args)
}

pub fn parse_args_for(command: &str, args: &[String]) -> Result<GlobalOpts> {
    let mut opts = GlobalOpts::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let (flag, inline_val) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with('-') => (f.to_string(), Some(v.to_string())),
            _ => (arg.clone(), None),
        };
        let mut take = |opts: &GlobalOpts| -> Result<String> {
            let _ = opts;
            if let Some(v) = &inline_val {
                return Ok(v.clone());
            }
            i += 1;
            args.get(i)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("flag {flag} needs a value"))
        };
        match flag.as_str() {
            "-n" | "--namespace" => opts.namespace = Some(take(&opts)?),
            "-A" | "--all-namespaces" => opts.all_namespaces = true,
            "-o" | "--output" => opts.output = Some(take(&opts)?),
            "-l" | "--selector" => opts.selector = Some(take(&opts)?),
            "--field-selector" => opts.field_selector = Some(take(&opts)?),
            "--sort-by" => opts.sort_by = Some(take(&opts)?),
            "--show-labels" => opts.show_labels = true,
            "--no-headers" => opts.no_headers = true,
            "-w" | "--watch" => opts.watch = true,
            "--show-managed-fields" => opts.show_managed_fields = true,
            "--ignore-not-found" => opts.ignore_not_found = true,
            "--color" => {
                // --color[=always|never|auto|true|false]; space form
                // `--color always` also accepted (kubecolor style).
                let value = match &inline_val {
                    Some(v) => Some(v.clone()),
                    None => match args.get(i + 1).map(|s| s.as_str()) {
                        Some(v @ ("always" | "never" | "auto")) => {
                            i += 1;
                            Some(v.to_string())
                        }
                        _ => None,
                    },
                };
                opts.color = match value.as_deref() {
                    None | Some("always" | "true" | "yes" | "1") => true,
                    Some("never" | "false" | "no" | "0") => false,
                    Some("auto") => std::io::IsTerminal::is_terminal(&std::io::stdout()),
                    Some(other) => {
                        bail!("error: invalid --color value \"{other}\" (always|never|auto)")
                    }
                };
            }
            "--watch-only" => {
                opts.watch = true;
                opts.watch_only = true;
            }
            "-f" if command == "logs" || command == "stern" => opts.rest.push("--follow".into()),
            "-f" | "--filename" => opts.filename.push(take(&opts)?),
            "--dry-run" => {
                let value = inline_val.clone().unwrap_or_else(|| "client".into());
                if value != "none" && value != "false" {
                    opts.dry_run = Some(value);
                }
            }
            "--context" | "--kube-context" => opts.context = Some(take(&opts)?),
            "--kubeconfig" => opts.kubeconfig = Some(take(&opts)?),
            "--cluster" => opts.cluster = Some(take(&opts)?),
            "--user" => opts.user = Some(take(&opts)?),
            "--as" => opts.impersonate = Some(take(&opts)?),
            "--as-group" => opts.impersonate_groups.push(take(&opts)?),
            "--token" => opts.token = Some(take(&opts)?),
            "--server" | "-s" => opts.server = Some(take(&opts)?),
            "--insecure-skip-tls-verify" => {
                opts.insecure = !matches!(inline_val.as_deref(), Some("false" | "0" | "no"))
            }
            "--" => {
                opts.after_dashdash.extend_from_slice(&args[i + 1..]);
                break;
            }
            "-output" => opts.output = Some(take(&opts)?),
            _ if flag.starts_with("-o") && flag.len() > 2 => {
                opts.output = Some(flag[2..].to_string())
            }
            _ if flag.starts_with("-n") && flag.len() > 2 && command != "exec" => {
                opts.namespace = Some(flag[2..].to_string())
            }
            _ if flag.starts_with("-l") && flag.len() > 2 => {
                opts.selector = Some(flag[2..].to_string())
            }
            _ if flag.starts_with('-')
                && !flag.starts_with("--")
                && flag.len() > 2
                && flag[1..].chars().all(|c| "Awipt".contains(c)) =>
            {
                for c in flag[1..].chars() {
                    match c {
                        'A' => opts.all_namespaces = true,
                        'w' => opts.watch = true,
                        _ => opts.rest.push(format!("-{c}")),
                    }
                }
            }
            _ if flag.starts_with('-') && flag.len() > 1 => {
                opts.rest.push(arg.clone());
            }
            _ => opts.rest.push(arg.clone()),
        }
        i += 1;
    }
    validate_flags(&opts.rest)?;
    Ok(opts)
}

/// Strict flag validation (#29): unknown flags error instead of being
/// silently ignored / treated as positionals. Values of known
/// value-flags are skipped. Returns the offending flag.
fn validate_flags(rest: &[String]) -> Result<()> {
    const KNOWN: &[&str] = &[
        "--address",
        "--all",
        "--all-containers",
        "--all-namespaces",
        "--api-version",
        "--api-versions",
        "--as",
        "--as-group",
        "--atomic",
        "--burst-limit",
        "--ca-file",
        "--cache-dir",
        "--cascade",
        "--cert",
        "--cert-file",
        "--certificate-authority",
        "--chunk-size",
        "--client",
        "--client-certificate",
        "--client-key",
        "--cluster",
        "--clusterip",
        "--color",
        "--command",
        "--container",
        "--context",
        "--cpu-percent",
        "--create-namespace",
        "--current",
        "--delete",
        "--delete-emptydir-data",
        "--depth",
        "--destination",
        "--disable-compression",
        "--docker-email",
        "--docker-password",
        "--docker-server",
        "--docker-username",
        "--dry-run",
        "--duration",
        "--embed-certs",
        "--exclude",
        "--external-name",
        "--ff-only",
        "--field-selector",
        "--filename",
        "--flatten",
        "--follow",
        "--for",
        "--force",
        "--force-conflicts",
        "--force-update",
        "--from-env-file",
        "--from-file",
        "--from-literal",
        "--generate-name",
        "--grace-period",
        "--help",
        "--history-max",
        "--ignore-daemonsets",
        "--ignore-missing-schemas",
        "--ignore-not-found",
        "--image",
        "--include",
        "--include-crds",
        "--insecure-skip-tls-verify",
        "--install",
        "--keep-history",
        "--key",
        "--key-file",
        "--keyring",
        "--kube-context",
        "--kube-version",
        "--kubeconfig",
        "--kubernetes-version",
        "--kustomize",
        "--limits",
        "--list",
        "--live",
        "--local",
        "--manifest",
        "--match-server-version",
        "--max",
        "--max-time",
        "--min",
        "--minify",
        "--name",
        "--namespace",
        "--no-follow",
        "--no-headers",
        "--no-hooks",
        "--output",
        "--output-dir",
        "--output-version",
        "--overwrite",
        "--password",
        "--patch",
        "--pod-running-timeout",
        "--pods",
        "--port",
        "--post-renderer",
        "--prefix",
        "--previous",
        "--profile",
        "--profile-output",
        "--proto",
        "--proxy-url",
        "--prune",
        "--qps",
        "--raw",
        "--record",
        "--recursive",
        "--render-subchart-notes",
        "--replace",
        "--replicas",
        "--repo",
        "--request-timeout",
        "--requests",
        "--reset-values",
        "--resource-version",
        "--restart",
        "--reuse-values",
        "--rollback-on-failure",
        "--schedule",
        "--schema-location",
        "--selector",
        "--server",
        "--server-side",
        "--set",
        "--set-file",
        "--set-json",
        "--set-literal",
        "--set-string",
        "--show-kind",
        "--show-labels",
        "--show-managed-fields",
        "--show-namespaces",
        "--show-only",
        "--show-server-fields",
        "--since",
        "--skip-crds",
        "--skip-tests",
        "--sort-by",
        "--stdin",
        "--subresource",
        "--summary",
        "--tail",
        "--target-port",
        "--tcp",
        "--template",
        "--timeout",
        "--timestamps",
        "--tls-server-name",
        "--to-revision",
        "--token",
        "--token-file",
        "--tty",
        "--type",
        "--unset",
        "--untar",
        "--upgrade",
        "--use-protocol-buffers",
        "--user",
        "--username",
        "--util",
        "--validate",
        "--values",
        "--verify",
        "--version",
        "--wait",
        "--wait-for-delete",
        "--warnings-as-errors",
        "--watch",
        "--watch-only",
    ];
    const VALUE: &[&str] = &[
        "--address",
        "--api-version",
        "--api-versions",
        "--as",
        "--as-group",
        "--burst-limit",
        "--ca-file",
        "--cache-dir",
        "--cascade",
        "--cert",
        "--cert-file",
        "--certificate-authority",
        "--chunk-size",
        "--client-certificate",
        "--client-key",
        "--cluster",
        "--clusterip",
        "--color",
        "--container",
        "--context",
        "--cpu-percent",
        "--destination",
        "--docker-email",
        "--docker-password",
        "--docker-server",
        "--docker-username",
        "--duration",
        "--exclude",
        "--external-name",
        "--field-selector",
        "--filename",
        "--for",
        "--from-env-file",
        "--from-file",
        "--from-literal",
        "--grace-period",
        "--history-max",
        "--image",
        "--include",
        "--key",
        "--key-file",
        "--keyring",
        "--kube-context",
        "--kube-version",
        "--kubeconfig",
        "--kubernetes-version",
        "--kustomize",
        "--limits",
        "--manifest",
        "--max",
        "--min",
        "--name",
        "--namespace",
        "--output",
        "--output-dir",
        "--output-version",
        "--password",
        "--patch",
        "--pod-running-timeout",
        "--port",
        "--post-renderer",
        "--profile",
        "--profile-output",
        "--proxy-url",
        "--qps",
        "--replicas",
        "--repo",
        "--request-timeout",
        "--requests",
        "--resource-version",
        "--restart",
        "--schedule",
        "--schema-location",
        "--selector",
        "--server",
        "--set",
        "--set-file",
        "--set-json",
        "--set-literal",
        "--set-string",
        "--show-only",
        "--since",
        "--sort-by",
        "--subresource",
        "--tail",
        "--target-port",
        "--tcp",
        "--template",
        "--timeout",
        "--tls-server-name",
        "--to-revision",
        "--token",
        "--token-file",
        "--type",
        "--user",
        "--username",
        "--validate",
        "--values",
        "--version",
    ];
    const SHORT: &str = "AacCdDfFhiklLnoPpRstTuvw";
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if arg == "--" || arg == "-" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let name = format!("--{}", long.split('=').next().unwrap_or(""));
            if !KNOWN.contains(&name.as_str()) {
                bail!("error: unknown flag: {name}");
            }
            if VALUE.contains(&name.as_str()) && !arg.contains('=') {
                i += 1;
            }
        } else if arg.starts_with('-')
            && arg.len() > 1
            && !arg[1..].starts_with(|c: char| c.is_ascii_digit())
        {
            // single-dash long flags (conform: -output, -summary)
            let body = arg[1..].split('=').next().unwrap_or("");
            if body.len() > 1 && !body.chars().all(|c| SHORT.contains(c)) {
                let name = format!("--{body}");
                if !KNOWN.contains(&name.as_str()) {
                    bail!("error: unknown shorthand flag: -{body}");
                }
                if VALUE.contains(&name.as_str()) && !arg.contains('=') {
                    i += 1;
                }
            } else {
                for c in body.chars() {
                    if !SHORT.contains(c) {
                        bail!("error: unknown shorthand flag: -{c}");
                    }
                }
                if body
                    .chars()
                    .last()
                    .map(|c| "cCdFklnoPpst".contains(c))
                    .unwrap_or(false)
                    && !arg.contains('=')
                    && body.len() == 1
                {
                    i += 1;
                }
            }
        }
        i += 1;
    }
    Ok(())
}

impl GlobalOpts {
    fn has(&self, flag: &str) -> bool {
        let mut result = false;
        for a in &self.rest {
            if a == flag {
                result = true;
            } else if let Some(v) = a.strip_prefix(&format!("{flag}=")) {
                result = !matches!(v, "false" | "0" | "no" | "");
            }
        }
        result
    }
    fn flag_all(&self, name: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut iter = self.rest.iter();
        while let Some(arg) = iter.next() {
            if arg == name {
                if let Some(value) = iter.next() {
                    out.push(value.clone());
                }
            } else if let Some(value) = arg.strip_prefix(&format!("{name}=")) {
                out.push(value.to_string());
            }
        }
        out
    }
    fn flag(&self, name: &str) -> Option<String> {
        flag_value(&self.rest, name)
    }
}

fn make_cli(opts: &GlobalOpts) -> Cli {
    let mut cli = Cli::parse_from(["kube-oxide"]);
    cli.namespace = opts.namespace.clone();
    cli.all_namespaces = opts.all_namespaces;
    cli.context = opts.context.clone();
    cli.kubeconfig = opts.kubeconfig.clone();
    cli.cluster = opts.cluster.clone();
    cli.user = opts.user.clone();
    cli.impersonate = opts.impersonate.clone();
    cli.impersonate_group = opts.impersonate_groups.clone();
    cli.token = opts.token.clone();
    cli.insecure_skip_tls_verify = opts.insecure;
    cli
}

async fn connect(opts: &GlobalOpts) -> Result<KubeClient> {
    if let Some(server) = &opts.server {
        return KubeClient::from_url(server, opts.namespace.as_deref().unwrap_or("default"));
    }
    KubeClient::connect(&make_cli(opts)).await
}

async fn resolve_def(client: &KubeClient, resource: &str) -> Result<ResourceDef> {
    if resource.is_empty() {
        bail!("error: You must specify the type of resource.");
    }
    match resolve(resource, &[]) {
        Some(Resolved::Resource(def)) => Ok(def),
        Some(Resolved::Dynamic(gvr)) => Ok(ResourceDef {
            kind: gvr.resource.clone(),
            namespaced: true,
            aliases: &[],
            gvr,
        }),
        _ => {
            // Discovery fallback for CRDs and full names.
            let discovered = client.discover().await.unwrap_or_default();
            for (gvr, namespaced, kind) in &discovered {
                let (gvr, namespaced, kind) = (gvr.clone(), *namespaced, kind.clone());
                // `widgets.example.com` = plural.group
                let qualified = resource
                    .split_once('.')
                    .map(|(plural, group)| plural == gvr.resource && group == gvr.group)
                    .unwrap_or(false);
                if gvr.resource == resource || kind.eq_ignore_ascii_case(resource) || qualified {
                    return Ok(ResourceDef {
                        kind,
                        namespaced,
                        aliases: &[],
                        gvr,
                    });
                }
            }
            // CRD shortNames / singular names aren't in discovery.
            let crd_gvr = Gvr::new("apiextensions.k8s.io", "v1", "customresourcedefinitions");
            if let Ok(crds) = client.list(&crd_gvr, None).await {
                for crd in &crds {
                    let names = crd.pointer("/spec/names");
                    let plural = names
                        .and_then(|n| n.get("plural"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let group = crd
                        .pointer("/spec/group")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let hit = plural == resource
                        || format!("{plural}.{group}") == resource
                        || names
                            .and_then(|n| n.get("singular"))
                            .and_then(|v| v.as_str())
                            == Some(resource)
                        || names
                            .and_then(|n| n.get("shortNames"))
                            .and_then(|v| v.as_array())
                            .map(|ss| ss.iter().any(|s| s.as_str() == Some(resource)))
                            .unwrap_or(false);
                    if hit {
                        let version = crd
                            .pointer("/spec/versions")
                            .and_then(|v| v.as_array())
                            .and_then(|vs| {
                                vs.iter()
                                    .find(|v| {
                                        v.get("storage").and_then(|s| s.as_bool()) == Some(true)
                                    })
                                    .or_else(|| vs.first())
                            })
                            .and_then(|v| v.get("name"))
                            .and_then(|v| v.as_str())
                            .unwrap_or("v1")
                            .to_string();
                        return Ok(ResourceDef {
                            kind: names
                                .and_then(|n| n.get("kind"))
                                .and_then(|v| v.as_str())
                                .unwrap_or(plural)
                                .to_string(),
                            namespaced: crd.pointer("/spec/scope").and_then(|v| v.as_str())
                                == Some("Namespaced"),
                            aliases: &[],
                            gvr: Gvr::new(group, &version, plural),
                        });
                    }
                }
            }
            bail!("error: the server doesn't have a resource type \"{resource}\"")
        }
    }
}

fn scope_ns<'a>(opts: &'a GlobalOpts, def: &ResourceDef) -> Option<&'a str> {
    if !def.namespaced || opts.all_namespaces {
        None
    } else {
        Some(opts.namespace.as_deref().unwrap_or("default"))
    }
}

/// Label selector match: k=v, k!=v, k, !k, k in (a,b), comma = AND.
pub fn selector_matches(selector: &str, labels: &Value) -> bool {
    let get = |k: &str| labels.get(k).and_then(|v| v.as_str());
    // Split on commas not inside parentheses.
    let mut parts = Vec::new();
    let mut depth = 0;
    let mut cur = String::new();
    for c in selector.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(cur.clone());
                cur.clear();
                continue;
            }
            _ => {}
        }
        cur.push(c);
    }
    if !cur.trim().is_empty() {
        parts.push(cur);
    }
    // Validate keys: malformed selector parts match nothing
    // (kubectl rejects them; matching everything would mass-delete).
    let valid_key = |k: &str| {
        !k.is_empty()
            && k.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_./".contains(c))
            && k.chars()
                .next()
                .map(|c| c.is_ascii_alphanumeric())
                .unwrap_or(false)
    };
    if parts.is_empty() {
        return selector.trim().is_empty();
    }
    parts.iter().all(|part| {
        let part = part.trim();
        if part.is_empty() {
            return false;
        }
        if let Some((k, rest)) = part.split_once(" in ") {
            if !valid_key(k.trim()) {
                return false;
            }
            let vals: Vec<&str> = rest
                .trim()
                .trim_start_matches('(')
                .trim_end_matches(')')
                .split(',')
                .map(|s| s.trim())
                .collect();
            return get(k.trim()).map(|v| vals.contains(&v)).unwrap_or(false);
        }
        if let Some((k, rest)) = part.split_once(" notin ") {
            if !valid_key(k.trim()) {
                return false;
            }
            let vals: Vec<&str> = rest
                .trim()
                .trim_start_matches('(')
                .trim_end_matches(')')
                .split(',')
                .map(|s| s.trim())
                .collect();
            return get(k.trim()).map(|v| !vals.contains(&v)).unwrap_or(true);
        }
        if let Some((k, v)) = part.split_once("!=") {
            return valid_key(k.trim()) && get(k.trim()) != Some(v.trim());
        }
        if let Some((k, v)) = part.split_once("==").or_else(|| part.split_once('=')) {
            return valid_key(k.trim()) && get(k.trim()) == Some(v.trim());
        }
        if let Some(k) = part.strip_prefix('!') {
            return valid_key(k.trim()) && get(k.trim()).is_none();
        }
        valid_key(part) && get(part).is_some()
    })
}

fn field_matches(selector: &str, obj: &Value) -> bool {
    selector.split(',').all(|part| {
        let part = part.trim();
        let (k, v, neg) = if let Some((k, v)) = part.split_once("!=") {
            (k, v, true)
        } else if let Some((k, v)) = part.split_once('=') {
            (k, v, false)
        } else {
            return false; // malformed part matches nothing
        };
        let actual = match k.trim() {
            "metadata.name" => obj_name(obj).to_string(),
            "metadata.namespace" => obj_namespace(obj).to_string(),
            "status.phase" => obj
                .pointer("/status/phase")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            "spec.nodeName" => obj
                .pointer("/spec/nodeName")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string(),
            _ => return false, // unknown key matches nothing
        };
        (actual == v.trim()) != neg
    })
}

fn filter_objects(opts: &GlobalOpts, objects: Vec<Value>) -> Vec<Value> {
    objects
        .into_iter()
        .filter(|obj| {
            if let Some(sel) = &opts.selector {
                let labels = obj
                    .pointer("/metadata/labels")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                if !selector_matches(sel, &labels) {
                    return false;
                }
            }
            if let Some(fs) = &opts.field_selector
                && !field_matches(fs, obj)
            {
                return false;
            }
            true
        })
        .collect()
}

fn sort_objects(opts: &GlobalOpts, objects: &mut [Value]) {
    if let Some(sort_by) = &opts.sort_by {
        let path = sort_by.trim_start_matches('.').replace('.', "/");
        objects.sort_by(|a, b| {
            let av = a
                .pointer(&format!("/{path}"))
                .cloned()
                .unwrap_or(Value::Null);
            let bv = b
                .pointer(&format!("/{path}"))
                .cloned()
                .unwrap_or(Value::Null);
            match (&av, &bv) {
                (Value::Null, Value::Null) => std::cmp::Ordering::Equal,
                (Value::Null, _) => std::cmp::Ordering::Less,
                (_, Value::Null) => std::cmp::Ordering::Greater,
                _ => av.to_string().cmp(&bv.to_string()),
            }
        });
    } else {
        objects
            .sort_by(|a, b| (obj_namespace(a), obj_name(a)).cmp(&(obj_namespace(b), obj_name(b))));
    }
}

fn print_table(headers: &[String], rows: &[Vec<String>], no_headers: bool) {
    let mut widths: Vec<usize> = headers.iter().map(|h| h.len()).collect();
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            if i < widths.len() {
                widths[i] = widths[i].max(cell.chars().count());
            }
        }
    }
    let render = |cells: &[String]| {
        let color = std::env::var_os("NO_COLOR").is_none()
            && std::env::var("KUBECTL_OXIDE_COLOR")
                .map(|v| !v.is_empty() && v != "0" && v != "false")
                .unwrap_or(false);
        let cells: Vec<String> = cells
            .iter()
            .map(|c| {
                let clean = crate::ui::clean_text(c);
                if !color {
                    return clean;
                }
                match clean.as_str() {
                    "Running" | "Ready" | "Active" | "Bound" | "Available" => {
                        format!("\x1b[32m{clean}\x1b[0m")
                    }
                    "Pending" | "Terminating" | "ContainerCreating" => {
                        format!("\x1b[33m{clean}\x1b[0m")
                    }
                    s if s.contains("CrashLoop")
                        || s.contains("Error")
                        || s.contains("Failed")
                        || s.contains("NotReady") =>
                    {
                        format!("\x1b[31m{clean}\x1b[0m")
                    }
                    _ => clean,
                }
            })
            .collect();
        let visible: Vec<usize> = cells
            .iter()
            .map(|c| {
                // Width without ANSI color escapes.
                let mut n = 0;
                let mut chars = c.chars();
                while let Some(ch) = chars.next() {
                    if ch == '\x1b' {
                        for c2 in chars.by_ref() {
                            if c2 == 'm' {
                                break;
                            }
                        }
                    } else {
                        n += 1;
                    }
                }
                n
            })
            .collect();
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                line.push_str(cell);
            } else {
                line.push_str(cell);
                line.push_str(&" ".repeat(widths[i].saturating_sub(visible[i]) + 3));
            }
        }
        println!("{}", line.trim_end());
    };
    if !no_headers {
        render(headers);
    }
    for row in rows {
        render(row);
    }
}

fn join_strs(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

fn labels_string(obj: &Value) -> String {
    match obj.pointer("/metadata/labels").and_then(|v| v.as_object()) {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
            .collect::<Vec<_>>()
            .join(","),
        _ => "<none>".into(),
    }
}

/// jsonpath: {.metadata.name}, {.items[*].metadata.name},
/// {.status.conditions[?(@.type=="Ready")].status},
/// {.metadata.annotations['note']}, escaped dots
/// {.metadata.annotations.kubectl\.kubernetes\.io/last-applied-configuration},
/// {range .items[*]}{.metadata.name}{"\n"}{end}
pub fn jsonpath(expr: &str, value: &Value) -> Vec<String> {
    fn eval_path(path: &str, value: &Value) -> Vec<Value> {
        // Split on unescaped dots outside brackets/quotes.
        let mut segments: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut chars = path.chars().peekable();
        let mut depth = 0usize;
        let mut quote: Option<char> = None;
        while let Some(c) = chars.next() {
            match c {
                '\\' if depth == 0 && quote.is_none() => {
                    if let Some(n) = chars.next() {
                        cur.push(n);
                    }
                }
                '\'' | '"' if depth > 0 => {
                    if quote == Some(c) {
                        quote = None;
                    } else if quote.is_none() {
                        quote = Some(c);
                    }
                    cur.push(c);
                }
                '[' if quote.is_none() => {
                    depth += 1;
                    cur.push(c);
                }
                ']' if quote.is_none() => {
                    depth = depth.saturating_sub(1);
                    cur.push(c);
                }
                '.' if depth == 0 && quote.is_none() => {
                    segments.push(std::mem::take(&mut cur));
                }
                _ => cur.push(c),
            }
        }
        segments.push(cur);
        let mut current: Vec<Value> = vec![value.clone()];
        for segment in segments.iter().filter(|s| !s.is_empty()) {
            let mut next = Vec::new();
            // A segment may be `field`, `field[...]`, `[...]` or `*`,
            // with repeated brackets: items[0]['key'].
            let (field, mut rest) = match segment.find('[') {
                Some(i) => (&segment[..i], &segment[i..]),
                None => (segment.as_str(), ""),
            };
            if !field.is_empty() {
                for item in &current {
                    if field == "*" {
                        match item {
                            Value::Array(arr) => next.extend(arr.iter().cloned()),
                            Value::Object(map) => next.extend(map.values().cloned()),
                            _ => {}
                        }
                    } else if let Some(v) = item.get(field) {
                        next.push(v.clone());
                    }
                }
                current = next;
                next = Vec::new();
            }
            while rest.starts_with('[') {
                let Some(close) = rest.find(']') else { break };
                let bracket = rest[1..close].trim();
                rest = &rest[close + 1..];
                for item in &current {
                    if bracket == "*" {
                        match item {
                            Value::Array(arr) => next.extend(arr.iter().cloned()),
                            Value::Object(map) => next.extend(map.values().cloned()),
                            _ => {}
                        }
                    } else if let Some(filter) =
                        bracket.strip_prefix("?(").and_then(|f| f.strip_suffix(')'))
                    {
                        let filter = filter.trim().trim_start_matches('@');
                        let (fpath, op, want) = if let Some((a, b)) = filter.split_once("==") {
                            (a, "==", Some(b))
                        } else if let Some((a, b)) = filter.split_once("!=") {
                            (a, "!=", Some(b))
                        } else {
                            (filter, "", None)
                        };
                        let want =
                            want.map(|w| w.trim().trim_matches('"').trim_matches('\'').to_string());
                        let entries: Vec<Value> = match item {
                            Value::Array(arr) => arr.clone(),
                            Value::Object(map) => map.values().cloned().collect(),
                            _ => Vec::new(),
                        };
                        for entry in entries {
                            let got = eval_path(fpath.trim_start_matches('.'), &entry);
                            let matched = match (op, &want) {
                                ("", _) => !got.is_empty(),
                                ("==", Some(w)) => got.iter().any(|g| {
                                    g.as_str().map(|s| s == w).unwrap_or(false)
                                        || g.to_string().as_str() == w.as_str()
                                }),
                                ("!=", Some(w)) => !got
                                    .iter()
                                    .any(|g| g.as_str().map(|s| s == w).unwrap_or(false)),
                                _ => false,
                            };
                            if matched {
                                next.push(entry);
                            }
                        }
                    } else if let Ok(idx) = bracket.parse::<usize>() {
                        if let Some(v) = item.as_array().and_then(|a| a.get(idx)) {
                            next.push(v.clone());
                        }
                    } else {
                        let key = bracket.trim_matches('"').trim_matches('\'');
                        if let Some(v) = item.get(key) {
                            next.push(v.clone());
                        }
                    }
                }
                current = next;
                next = Vec::new();
            }
        }
        current
    }
    let expr = expr.trim();
    // {range <path>}...{end}
    if let Some(rest) = expr.strip_prefix("{range ") {
        if let Some((path, body)) = rest.split_once('}') {
            let body = body.strip_suffix("{end}").unwrap_or(body);
            let mut out = Vec::new();
            for item in eval_path(path.trim().trim_start_matches('.'), value) {
                out.extend(jsonpath(body, &item));
            }
            return out;
        }
    }
    // Multiple {..} blocks with literal text between them.
    if expr.matches('{').count() > 1 || (expr.starts_with('{') && !expr.ends_with('}')) {
        let mut out = String::new();
        let mut rest = expr;
        while let Some(start) = rest.find('{') {
            out.push_str(&rest[..start]);
            let Some(end) = rest[start..].find('}') else {
                break;
            };
            let inner = &rest[start + 1..start + end];
            if let Some(lit) = inner.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
                out.push_str(&lit.replace("\\n", "\n").replace("\\t", "\t"));
            } else {
                out.push_str(&jsonpath(&format!("{{{inner}}}"), value).join(" "));
            }
            rest = &rest[start + end + 1..];
        }
        out.push_str(rest);
        return vec![out];
    }
    let path = expr.trim_start_matches('{').trim_end_matches('}');
    if let Some(lit) = path.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        return vec![lit.replace("\\n", "\n").replace("\\t", "\t")];
    }
    eval_path(path.trim().trim_start_matches('.'), value)
        .iter()
        .map(|v| match v {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        })
        .collect()
}

fn list_value(objects: &[Value]) -> Value {
    json!({
        "apiVersion": "v1",
        "kind": "List",
        "items": objects,
        "metadata": {"resourceVersion": ""},
    })
}

fn print_objects(
    opts: &GlobalOpts,
    def: &ResourceDef,
    objects: &[Value],
    single: bool,
) -> Result<()> {
    let output = opts.output.as_deref().unwrap_or("");
    let stripped: Vec<Value>;
    let objects: &[Value] = if opts.show_managed_fields || !matches!(output, "json" | "yaml") {
        objects
    } else {
        stripped = objects
            .iter()
            .map(|obj| {
                let mut obj = obj.clone();
                if let Some(meta) = obj.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    meta.remove("managedFields");
                }
                obj
            })
            .collect();
        &stripped
    };
    match output {
        "json" => {
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        "yaml" => {
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            print!("{}", serde_yaml_ng::to_string(&value)?);
        }
        "name" => {
            for obj in objects {
                println!(
                    "{}/{}",
                    def.gvr.resource.trim_end_matches('s'),
                    obj_name(obj)
                );
            }
        }
        "wide" | "" => {
            let all_ns = opts.all_namespaces && def.namespaced;
            let mut cols: Vec<String> = columns_for(def, all_ns)
                .iter()
                .filter(|c| **c != "CPU" && **c != "MEM")
                .map(|c| c.to_string())
                .collect();
            if output == "wide" {
                match def.gvr.resource.as_str() {
                    "pods" => cols.extend([
                        "IP".into(),
                        "NODE".into(),
                        "NOMINATED NODE".into(),
                        "READINESS GATES".into(),
                    ]),
                    "nodes" => cols.extend([
                        "INTERNAL-IP".into(),
                        "EXTERNAL-IP".into(),
                        "OS-IMAGE".into(),
                        "KERNEL-VERSION".into(),
                        "CONTAINER-RUNTIME".into(),
                    ]),
                    "services" => cols.push("SELECTOR".into()),
                    _ => {}
                }
            }
            if opts.show_labels {
                cols.push("LABELS".into());
            }
            let now = now_unix();
            let full_cols = columns_for(def, all_ns);
            let mut rows: Vec<Vec<String>> = objects
                .iter()
                .map(|obj| {
                    let full = row_for(def, obj, all_ns, now);
                    let row: Vec<String> = cols
                        .iter()
                        .map(|col| match col.as_str() {
                            "IP" => obj
                                .pointer("/status/podIP")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "NODE" => obj
                                .pointer("/spec/nodeName")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "INTERNAL-IP" => obj
                                .pointer("/status/addresses")
                                .and_then(|v| v.as_array())
                                .and_then(|addrs| {
                                    addrs.iter().find(|a| {
                                        a.get("type").and_then(|t| t.as_str()) == Some("InternalIP")
                                    })
                                })
                                .and_then(|a| a.get("address"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "EXTERNAL-IP" => obj
                                .pointer("/status/addresses")
                                .and_then(|v| v.as_array())
                                .and_then(|addrs| {
                                    addrs.iter().find(|a| {
                                        a.get("type").and_then(|t| t.as_str()) == Some("ExternalIP")
                                    })
                                })
                                .and_then(|a| a.get("address"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "KERNEL-VERSION" => obj
                                .pointer("/status/nodeInfo/kernelVersion")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unknown>")
                                .to_string(),
                            "CONTAINER-RUNTIME" => obj
                                .pointer("/status/nodeInfo/containerRuntimeVersion")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unknown>")
                                .to_string(),
                            "OS-IMAGE" => obj
                                .pointer("/status/nodeInfo/osImage")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unknown>")
                                .to_string(),
                            "SELECTOR" => match obj.pointer("/spec/selector") {
                                Some(Value::Object(map)) => map
                                    .iter()
                                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                                    .collect::<Vec<_>>()
                                    .join(","),
                                _ => "<none>".into(),
                            },
                            "NOMINATED NODE" => obj
                                .pointer("/status/nominatedNodeName")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                            "READINESS GATES" => "<none>".into(),
                            "LABELS" => labels_string(obj),
                            _ => full_cols
                                .iter()
                                .position(|c| c == col)
                                .and_then(|idx| full.get(idx).cloned())
                                .unwrap_or_default(),
                        })
                        .collect();
                    row
                })
                .collect();
            if def.gvr.resource == "pods" {
                // kubectl counts native sidecars in READY, shows
                // Completed (not Succeeded) and restart age.
                for (obj, row) in objects.iter().zip(rows.iter_mut()) {
                    let sidecars: Vec<&str> = obj
                        .pointer("/spec/initContainers")
                        .and_then(|v| v.as_array())
                        .map(|cs| {
                            cs.iter()
                                .filter(|c| {
                                    c.get("restartPolicy").and_then(|v| v.as_str())
                                        == Some("Always")
                                })
                                .filter_map(|c| c.get("name").and_then(|v| v.as_str()))
                                .collect()
                        })
                        .unwrap_or_default();
                    let total = obj
                        .pointer("/spec/containers")
                        .and_then(|v| v.as_array())
                        .map(|a| a.len())
                        .unwrap_or(0)
                        + sidecars.len();
                    let ready_of = |ptr: &str, only: Option<&Vec<&str>>| -> usize {
                        obj.pointer(ptr)
                            .and_then(|v| v.as_array())
                            .map(|ss| {
                                ss.iter()
                                    .filter(|s| {
                                        only.map(|names| {
                                            s.get("name")
                                                .and_then(|v| v.as_str())
                                                .map(|n| names.contains(&n))
                                                .unwrap_or(false)
                                        })
                                        .unwrap_or(true)
                                            && s.get("ready").and_then(|v| v.as_bool())
                                                == Some(true)
                                    })
                                    .count()
                            })
                            .unwrap_or(0)
                    };
                    let ready = ready_of("/status/containerStatuses", None)
                        + ready_of("/status/initContainerStatuses", Some(&sidecars));
                    let mut restarts: i64 = 0;
                    let mut last_restart: Option<i64> = None;
                    for ptr in ["/status/containerStatuses", "/status/initContainerStatuses"] {
                        if let Some(ss) = obj.pointer(ptr).and_then(|v| v.as_array()) {
                            for s in ss {
                                restarts +=
                                    s.get("restartCount").and_then(|v| v.as_i64()).unwrap_or(0);
                                if let Some(ts) = s
                                    .pointer("/lastState/terminated/finishedAt")
                                    .and_then(|v| v.as_str())
                                    .and_then(crate::resource::parse_rfc3339_unix)
                                {
                                    last_restart = Some(last_restart.map_or(ts, |p| p.max(ts)));
                                }
                            }
                        }
                    }
                    for (col, cell) in cols.iter().zip(row.iter_mut()) {
                        match col.as_str() {
                            "READY" => *cell = format!("{ready}/{total}"),
                            "STATUS" if cell == "Succeeded" => *cell = "Completed".into(),
                            "RESTARTS" => {
                                *cell = match (restarts, last_restart) {
                                    (r, Some(ts)) if r > 0 => format!(
                                        "{r} ({} ago)",
                                        crate::resource::format_age(now - ts)
                                    ),
                                    (r, _) => r.to_string(),
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            if objects.is_empty() && !opts.no_headers {
                let ns_msg = if opts.all_namespaces {
                    "No resources found".to_string()
                } else {
                    format!(
                        "No resources found in {} namespace.",
                        opts.namespace.as_deref().unwrap_or("default")
                    )
                };
                eprintln!("{ns_msg}");
                return Ok(());
            }
            print_table(&cols, &rows, opts.no_headers);
        }
        other if other.starts_with("jsonpath=") => {
            let expr = &other["jsonpath=".len()..];
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            print!("{}", jsonpath(expr, &value).join(" "));
        }
        other if other.starts_with("jsonpath-as-json=") => {
            let expr = &other["jsonpath-as-json=".len()..];
            let value = list_value(objects);
            println!("{}", json!(jsonpath(expr, &value)));
        }
        other if other.starts_with("go-template=") => {
            let template = &other["go-template=".len()..];
            let value = if single && objects.len() == 1 {
                objects[0].clone()
            } else {
                list_value(objects)
            };
            print!("{}", go_template(template, &value));
        }
        other if other.starts_with("custom-columns=") => {
            let spec = &other["custom-columns=".len()..];
            let mut headers = Vec::new();
            let mut paths = Vec::new();
            for pair in spec.split(',') {
                if let Some((name, path)) = pair.split_once(':') {
                    headers.push(name.to_string());
                    paths.push(path.to_string());
                }
            }
            let rows: Vec<Vec<String>> = objects
                .iter()
                .map(|obj| {
                    paths
                        .iter()
                        .map(|p| {
                            let vals = jsonpath(&format!("{{{p}}}"), obj);
                            if vals.is_empty() {
                                "<none>".into()
                            } else {
                                vals.join(",")
                            }
                        })
                        .collect()
                })
                .collect();
            print_table(&headers, &rows, opts.no_headers);
        }
        other => bail!("error: output format \"{other}\" not recognized"),
    }
    Ok(())
}

async fn cmd_get(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    if opts.rest.is_empty() {
        bail!("error: You must specify the type of resource to get.");
    }
    // `get all` = pods, services, daemonsets, deployments, replicasets,
    // statefulsets, jobs, cronjobs (kubectl's list).
    let mut targets: Vec<(String, Vec<String>)> = Vec::new();
    for arg in &opts.rest {
        if let Some((ty, name)) = arg.split_once('/') {
            // `get cm/a cm/b` is one combined table.
            if let Some(existing) = targets.iter_mut().find(|(t, _)| t == ty) {
                existing.1.push(name.to_string());
            } else {
                targets.push((ty.to_string(), vec![name.to_string()]));
            }
        } else if arg.contains(',') {
            for ty in arg.split(',') {
                targets.push((ty.to_string(), Vec::new()));
            }
        } else if arg == "all" {
            for ty in [
                "pods",
                "services",
                "daemonsets",
                "deployments",
                "replicasets",
                "statefulsets",
                "jobs",
                "cronjobs",
            ] {
                targets.push((ty.to_string(), Vec::new()));
            }
        } else if let Some(last) = targets.last_mut() {
            last.1.push(arg.clone());
        } else {
            targets.push((arg.clone(), Vec::new()));
        }
    }
    let multiple_types = targets.len() > 1;
    let mut first_type = true;
    let mut any_objects = false;
    for (ty, names) in &targets {
        let def = resolve_def(&client, ty).await?;
        let ns = scope_ns(opts, &def);
        let mut objects = if names.is_empty() {
            client.list(&def.gvr, ns).await?
        } else {
            let mut found = Vec::new();
            for name in names {
                match client.get(&def.gvr, ns, name).await {
                    Ok(obj) => found.push(obj),
                    Err(e)
                        if opts.ignore_not_found
                            && (e.to_string().contains("NotFound")
                                || e.to_string().contains("404")) => {}
                    Err(e) => return Err(e),
                }
            }
            found
        };
        objects = filter_objects(opts, objects);
        any_objects |= !objects.is_empty();
        sort_objects(opts, &mut objects);
        if multiple_types && opts.output.is_none() {
            // kubectl prefixes NAME with kind/ when several types.
            for obj in &mut objects {
                if let Some(name) = obj
                    .pointer_mut("/metadata/name")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                {
                    obj["metadata"]["name"] =
                        Value::String(format!("{}/{name}", def.kind.to_lowercase()));
                }
            }
            if !first_type {
                println!();
            }
        }
        first_type = false;
        if !opts.watch_only && !(multiple_types && objects.is_empty() && opts.output.is_none()) {
            print_objects(opts, &def, &objects, names.len() == 1)?;
        }
        if opts.watch {
            watch_objects(&client, opts, &def).await?;
        }
    }
    if multiple_types && !any_objects && opts.output.is_none() && !opts.watch {
        eprintln!("No resources found");
    }
    Ok(())
}

async fn watch_objects(client: &KubeClient, opts: &GlobalOpts, def: &ResourceDef) -> Result<()> {
    let ns = scope_ns(opts, def);
    let (_, rv) = client.list_with_rv(&def.gvr, ns).await?;
    let stream = client
        .watch_stream(&def.gvr, ns, rv.as_deref().unwrap_or("0"))
        .await?;
    use futures::StreamExt;
    use futures::io::AsyncBufReadExt;
    let mut lines = stream.lines();
    let mut first = true;
    while let Some(Ok(line)) = lines.next().await {
        let Ok(event) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(obj) = event.get("object") {
            let objects = filter_objects(opts, vec![obj.clone()]);
            if !objects.is_empty() {
                // Header once: with --watch the initial table had it;
                // with --watch-only the first event carries it.
                let mut event_opts = opts.clone();
                if !(first && opts.watch_only) {
                    event_opts.no_headers = true;
                }
                first = false;
                print_objects(&event_opts, def, &objects, false)?;
            }
        }
    }
    Ok(())
}

async fn cmd_describe(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    if opts.rest.is_empty() {
        bail!("error: You must specify the type of resource to describe.");
    }
    let (ty, names) = parse_type_names(&opts.rest);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def);
    let objects = if names.is_empty() {
        filter_objects(opts, client.list(&def.gvr, ns).await?)
    } else {
        let mut found = Vec::new();
        for name in &names {
            found.push(client.get(&def.gvr, ns, name).await?);
        }
        found
    };
    for (i, obj) in objects.iter().enumerate() {
        if i > 0 {
            println!("\n\n");
        }
        for line in describe_kubectl(&def, obj) {
            for part in line.split('\n') {
                println!("{}", crate::ui::clean_text(part));
            }
        }
        if def.gvr.resource == "services" {
            let ep_gvr = Gvr::new("", "v1", "endpoints");
            let addrs = client
                .get(&ep_gvr, Some(obj_namespace(obj)), obj_name(obj))
                .await
                .ok()
                .and_then(|ep| {
                    ep.get("subsets").and_then(|v| v.as_array()).map(|subsets| {
                        subsets
                            .iter()
                            .flat_map(|subset| {
                                let ports: Vec<String> = subset
                                    .get("ports")
                                    .and_then(|v| v.as_array())
                                    .map(|ps| {
                                        ps.iter()
                                            .filter_map(|p| p.get("port").and_then(|v| v.as_i64()))
                                            .map(|p| p.to_string())
                                            .collect()
                                    })
                                    .unwrap_or_default();
                                subset
                                    .get("addresses")
                                    .and_then(|v| v.as_array())
                                    .map(|addrs| {
                                        addrs
                                            .iter()
                                            .filter_map(|a| a.get("ip").and_then(|v| v.as_str()))
                                            .flat_map(|ip| {
                                                ports
                                                    .iter()
                                                    .map(move |port| format!("{ip}:{port}"))
                                                    .collect::<Vec<_>>()
                                            })
                                            .collect::<Vec<_>>()
                                    })
                                    .unwrap_or_default()
                            })
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                })
                .unwrap_or_default();
            println!(
                "Endpoints:         {}",
                if addrs.is_empty() {
                    "<none>".into()
                } else {
                    addrs
                }
            );
        }
        // Events for this object.
        let events_gvr = Gvr::new("", "v1", "events");
        if let Ok(events) = client
            .list_field_selector(
                &events_gvr,
                Some(obj_namespace(obj)),
                &format!("involvedObject.name={}", obj_name(obj)),
            )
            .await
            && !events.is_empty()
        {
            println!("\nEvents:");
            println!("  Type\tReason\tAge\tFrom\tMessage");
            for event in &events {
                println!(
                    "  {}\t{}\t{}\t{}\t{}",
                    event.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                    event.get("reason").and_then(|v| v.as_str()).unwrap_or(""),
                    crate::resource::obj_age(event, now_unix()),
                    event
                        .pointer("/source/component")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    crate::ui::clean_text(
                        event.get("message").and_then(|v| v.as_str()).unwrap_or(""),
                    ),
                );
            }
        }
    }
    Ok(())
}

pub fn parse_type_names(rest: &[String]) -> (String, Vec<String>) {
    if rest.is_empty() {
        return (String::new(), Vec::new());
    }
    if let Some((ty, name)) = rest[0].split_once('/') {
        let mut names = vec![name.to_string()];
        names.extend_from_slice(&rest[1..]);
        (ty.to_string(), names)
    } else {
        (rest[0].clone(), rest[1..].to_vec())
    }
}

async fn cmd_api_resources(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let discovered = client.discover().await?;
    let mut rows: Vec<Vec<String>> = discovered
        .iter()
        .map(|(gvr, namespaced, kind)| {
            let shortnames = registry()
                .iter()
                .find(|def| def.gvr.resource == gvr.resource && def.gvr.group == gvr.group)
                .map(|def| {
                    def.aliases
                        .iter()
                        .filter(|a| {
                            **a != def.kind.to_lowercase()
                                && gvr.resource.trim_end_matches('s') != **a
                        })
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            vec![
                gvr.resource.clone(),
                shortnames,
                if gvr.group.is_empty() {
                    gvr.version.clone()
                } else {
                    format!("{}/{}", gvr.group, gvr.version)
                },
                if *namespaced { "true" } else { "false" }.into(),
                kind.clone(),
            ]
        })
        .collect();
    if rows.is_empty() {
        rows = registry()
            .iter()
            .map(|def| {
                vec![
                    def.gvr.resource.clone(),
                    def.aliases.join(","),
                    if def.gvr.group.is_empty() {
                        def.gvr.version.clone()
                    } else {
                        format!("{}/{}", def.gvr.group, def.gvr.version)
                    },
                    if def.namespaced { "true" } else { "false" }.into(),
                    def.kind.clone(),
                ]
            })
            .collect();
    }
    // kubectl order: core group first, then groups, name within.
    rows.sort_by(|a, b| {
        let group_of = |row: &Vec<String>| {
            if row[2].contains('/') {
                row[2].clone()
            } else {
                String::new()
            }
        };
        group_of(a)
            .cmp(&group_of(b))
            .then_with(|| a[0].cmp(&b[0]))
            .then_with(|| a[2].cmp(&b[2]))
    });
    rows.dedup();
    print_table(
        &[
            "NAME".into(),
            "SHORTNAMES".into(),
            "APIVERSION".into(),
            "NAMESPACED".into(),
            "KIND".into(),
        ],
        &rows,
        opts.no_headers,
    );
    Ok(())
}

async fn cmd_api_versions(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    for v in client.api_versions().await? {
        println!("{v}");
    }
    Ok(())
}

async fn cmd_version(opts: &GlobalOpts) -> Result<()> {
    let client_only = opts.has("--client");
    println!("Client Version: kube-oxide {}", env!("CARGO_PKG_VERSION"));
    println!(
        "Kustomize Version: kube-oxide {}",
        env!("CARGO_PKG_VERSION")
    );
    if !client_only {
        match connect(opts).await {
            Ok(client) => match client.server_version().await {
                Ok(v) => println!("Server Version: {v}"),
                Err(e) => eprintln!("error: {e}"),
            },
            Err(e) => eprintln!("error: {e}"),
        }
    }
    Ok(())
}

async fn cmd_cluster_info(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    println!(
        "Kubernetes control plane is running at {}",
        client.cluster_url.trim_end_matches('/')
    );
    let _ = client.server_version().await;
    println!("\nTo further debug and diagnose cluster problems, use 'kubectl cluster-info dump'.");
    Ok(())
}

async fn cmd_events(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let gvr = Gvr::new("", "v1", "events");
    let ns = if opts.all_namespaces {
        None
    } else {
        Some(opts.namespace.as_deref().unwrap_or("default"))
    };
    let mut events = filter_objects(opts, client.list(&gvr, ns).await?);
    events.sort_by(|a, b| {
        let ta = a
            .pointer("/metadata/creationTimestamp")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let tb = b
            .pointer("/metadata/creationTimestamp")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        ta.cmp(tb)
    });
    let now = now_unix();
    let rows: Vec<Vec<String>> = events
        .iter()
        .map(|e| {
            let count = e.get("count").and_then(|v| v.as_u64()).unwrap_or(1);
            let age = crate::resource::obj_age(e, now);
            let last = if count > 1 {
                format!("{age} (x{count} over {age})")
            } else {
                age
            };
            vec![
                last,
                e.get("type").and_then(|v| v.as_str()).unwrap_or("").into(),
                e.get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .into(),
                format!(
                    "{}/{}",
                    e.pointer("/involvedObject/kind")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                    e.pointer("/involvedObject/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                ),
                e.get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .into(),
            ]
        })
        .collect();
    print_table(
        &[
            "LAST SEEN".into(),
            "TYPE".into(),
            "REASON".into(),
            "OBJECT".into(),
            "MESSAGE".into(),
        ],
        &rows,
        opts.no_headers,
    );
    Ok(())
}

fn top_cpu(text: &str) -> String {
    // kubectl always millicores: 1001m, never unitless 1.0.
    format!("{}m", crate::client::parse_cpu_millis(text).round() as i64)
}

fn top_mem(text: &str) -> String {
    // kubectl top: consistent Mi.
    format!(
        "{}Mi",
        (crate::client::parse_memory_bytes(text) / 1048576.0).round() as i64
    )
}

async fn cmd_top(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let what = opts.rest.first().map(|s| s.as_str()).unwrap_or("pods");
    let ns = if opts.all_namespaces {
        None
    } else {
        Some(opts.namespace.as_deref().unwrap_or("default"))
    };
    match what {
        "pods" | "pod" | "po" => {
            let metrics = client.metrics("pods", ns).await;
            if metrics.is_empty() {
                bail!("error: Metrics API not available");
            }
            let mut rows: Vec<Vec<String>> = metrics
                .iter()
                .map(|(key, (cpu, mem))| {
                    let (ns, name) = key.split_once('/').unwrap_or(("", key));
                    if opts.all_namespaces {
                        vec![ns.into(), name.into(), top_cpu(cpu), top_mem(mem)]
                    } else {
                        vec![name.into(), top_cpu(cpu), top_mem(mem)]
                    }
                })
                .collect();
            rows.sort();
            let headers: Vec<String> = if opts.all_namespaces {
                vec![
                    "NAMESPACE".into(),
                    "NAME".into(),
                    "CPU(cores)".into(),
                    "MEMORY(bytes)".into(),
                ]
            } else {
                vec!["NAME".into(), "CPU(cores)".into(), "MEMORY(bytes)".into()]
            };
            print_table(&headers, &rows, opts.no_headers);
        }
        "nodes" | "node" | "no" => {
            let metrics = client.metrics("nodes", None).await;
            if metrics.is_empty() {
                bail!("error: Metrics API not available");
            }
            let nodes = client
                .list(&Gvr::new("", "v1", "nodes"), None)
                .await
                .unwrap_or_default();
            let quantity = |node: &Value, ptr: &str| -> String {
                match node.pointer(ptr) {
                    Some(Value::String(s)) => s.clone(),
                    Some(Value::Number(n)) => n.to_string(),
                    _ => "0".into(),
                }
            };
            let mut rows: Vec<Vec<String>> = metrics
                .iter()
                .map(|(name, (cpu, mem))| {
                    let node = nodes.iter().find(|n| obj_name(n) == name);
                    let pct = |used: f64, cap: f64| {
                        if cap > 0.0 {
                            format!("{}%", (used / cap * 100.0).round() as i64)
                        } else {
                            "<unknown>".into()
                        }
                    };
                    let (cpu_pct, mem_pct) = match node {
                        Some(node) => (
                            pct(
                                crate::client::parse_cpu_millis(cpu),
                                crate::client::parse_cpu_millis(&quantity(
                                    node,
                                    "/status/allocatable/cpu",
                                )),
                            ),
                            pct(
                                crate::client::parse_memory_bytes(mem),
                                crate::client::parse_memory_bytes(&quantity(
                                    node,
                                    "/status/allocatable/memory",
                                )),
                            ),
                        ),
                        None => ("<unknown>".into(), "<unknown>".into()),
                    };
                    vec![name.clone(), top_cpu(cpu), cpu_pct, top_mem(mem), mem_pct]
                })
                .collect();
            rows.sort();
            print_table(
                &[
                    "NAME".into(),
                    "CPU(cores)".into(),
                    "CPU(%)".into(),
                    "MEMORY(bytes)".into(),
                    "MEMORY(%)".into(),
                ],
                &rows,
                opts.no_headers,
            );
        }
        other => bail!("error: unknown resource type \"{other}\" for top (pods|nodes)"),
    }
    Ok(())
}

async fn cmd_auth(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    match opts.rest.first().map(|s| s.as_str()) {
        Some("can-i") if opts.has("--list") && positionals(&opts.rest).len() <= 1 => {
            let ns = opts.namespace.clone().unwrap_or_else(|| "default".into());
            let body = json!({
                "apiVersion": "authorization.k8s.io/v1",
                "kind": "SelfSubjectRulesReview",
                "spec": {"namespace": ns}
            });
            let resp = client
                .raw_request(
                    "POST",
                    "/apis/authorization.k8s.io/v1/selfsubjectrulesreviews",
                    Some(body),
                )
                .await?;
            let mut rows = vec![vec![
                "Resources".into(),
                "Non-Resource URLs".into(),
                "Resource Names".into(),
                "Verbs".into(),
            ]];
            for (key, is_resource) in [("resourceRules", true), ("nonResourceRules", false)] {
                if let Some(rules) = resp
                    .pointer(&format!("/status/{key}"))
                    .and_then(|v| v.as_array())
                {
                    for rule in rules {
                        rows.push(vec![
                            if is_resource {
                                join_strs(rule, "resources")
                            } else {
                                String::new()
                            },
                            if is_resource {
                                String::new()
                            } else {
                                join_strs(rule, "nonResourceURLs")
                            },
                            join_strs(rule, "resourceNames"),
                            join_strs(rule, "verbs"),
                        ]);
                    }
                }
            }
            let (header, body) = rows.split_first().unwrap();
            print_table(header, body, false);
            Ok(())
        }
        Some("can-i") => {
            // kubectl auth can-i VERB RESOURCE [NAME]
            let verb = opts.rest.get(1).cloned().unwrap_or_default();
            let resource = opts.rest.get(2).cloned().unwrap_or_default();
            let name = opts.rest.get(3).cloned().unwrap_or_default();
            let def = resolve_def(&client, &resource).await?;
            let body = json!({
                "apiVersion": "authorization.k8s.io/v1",
                "kind": "SelfSubjectAccessReview",
                "spec": {"resourceAttributes": {
                    "namespace": if def.namespaced && !opts.all_namespaces {
                        opts.namespace.as_deref().unwrap_or("default")
                    } else { "" },
                    "verb": verb,
                    "group": def.gvr.group,
                    "resource": def.gvr.resource,
                    "name": name,
                }}
            });
            let resp = client
                .raw_request(
                    "POST",
                    "/apis/authorization.k8s.io/v1/selfsubjectaccessreviews",
                    Some(body),
                )
                .await?;
            let allowed = resp
                .pointer("/status/allowed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            println!("{}", if allowed { "yes" } else { "no" });
            if !allowed {
                std::process::exit(1);
            }
            Ok(())
        }
        Some("whoami") => {
            let body = json!({
                "apiVersion": "authentication.k8s.io/v1",
                "kind": "SelfSubjectReview"
            });
            let resp = client
                .raw_request(
                    "POST",
                    "/apis/authentication.k8s.io/v1/selfsubjectreviews",
                    Some(body),
                )
                .await?;
            let user = resp
                .pointer("/status/userInfo")
                .cloned()
                .unwrap_or(json!({}));
            let mut rows = vec![
                vec![
                    "Username".into(),
                    user.get("username")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                ],
                vec![
                    "Groups".into(),
                    format!(
                        "[{}]",
                        user.get("groups")
                            .and_then(|v| v.as_array())
                            .map(|g| g
                                .iter()
                                .filter_map(|x| x.as_str())
                                .collect::<Vec<_>>()
                                .join(" "))
                            .unwrap_or_default()
                    ),
                ],
            ];
            if let Some(extra) = user.get("extra").and_then(|v| v.as_object()) {
                for (key, values) in extra {
                    let vals = values
                        .as_array()
                        .map(|a| {
                            a.iter()
                                .filter_map(|x| x.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default();
                    rows.push(vec![format!("Extra: {key}"), format!("[{vals}]")]);
                }
            }
            print_table(&["ATTRIBUTE".into(), "VALUE".into()], &rows, false);
            Ok(())
        }
        _ => bail!("error: auth subcommands: can-i, whoami"),
    }
}

async fn cmd_explain(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let Some(target) = positional.first() else {
        bail!("error: You must specify the type of resource to explain.");
    };
    let recursive = opts.has("--recursive");
    let parts: Vec<&str> = target.split('.').collect();
    // Fully-qualified CRD: <plural>.<group>[.field...]; otherwise the
    // first segment is the resource and the rest is a field path.
    let (def, field_path): (ResourceDef, Vec<&str>) =
        if resolve(parts[0], &[]).is_some() || parts.len() == 1 {
            (resolve_def(&client, parts[0]).await?, parts[1..].to_vec())
        } else {
            let mut found = None;
            for take in (1..=parts.len()).rev() {
                if let Ok(def) = resolve_def(&client, &parts[..take].join(".")).await {
                    found = Some((def, parts[take..].to_vec()));
                    break;
                }
            }
            match found {
                Some(pair) => pair,
                None => (resolve_def(&client, parts[0]).await?, parts[1..].to_vec()),
            }
        };
    let openapi = client.raw_request("GET", "/openapi/v2", None).await?;
    let definitions = openapi
        .get("definitions")
        .and_then(|v| v.as_object())
        .cloned()
        .unwrap_or_default();
    // Find definition by kind + group.
    let mut current: Option<Value> = definitions
        .values()
        .find(|d| {
            d.pointer("/x-kubernetes-group-version-kind")
                .and_then(|v| v.as_array())
                .map(|gvks| {
                    gvks.iter().any(|g| {
                        g.get("kind").and_then(|v| v.as_str()) == Some(def.kind.as_str())
                            && g.get("group").and_then(|v| v.as_str())
                                == Some(def.gvr.group.as_str())
                    })
                })
                .unwrap_or(false)
        })
        .cloned();
    let Some(mut schema) = current.take() else {
        bail!("error: couldn't find resource for \"{target}\"");
    };
    if !def.gvr.group.is_empty() {
        println!("GROUP:      {}", def.gvr.group);
    }
    println!("KIND:       {}", def.kind);
    println!("VERSION:    {}", def.gvr.version);
    // Walk field path through $ref/properties.
    let resolve_ref = |schema: &Value, definitions: &serde_json::Map<String, Value>| -> Value {
        if let Some(r) = schema.get("$ref").and_then(|v| v.as_str()) {
            let key = r.trim_start_matches("#/definitions/");
            if let Some(def) = definitions.get(key) {
                return def.clone();
            }
        }
        schema.clone()
    };
    for field in &field_path {
        let mut resolved = resolve_ref(&schema, &definitions);
        // Traverse array items: pod.spec.containers.image
        if resolved.get("type").and_then(|v| v.as_str()) == Some("array")
            && let Some(items) = resolved.get("items").cloned()
        {
            resolved = resolve_ref(&items, &definitions);
        }
        let prop = resolved
            .pointer(&format!("/properties/{field}"))
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("error: field \"{field}\" does not exist"))?;
        schema = prop;
    }
    let mut resolved = resolve_ref(&schema, &definitions);
    if resolved.get("type").and_then(|v| v.as_str()) == Some("array")
        && let Some(items) = resolved.get("items").cloned()
    {
        // `explain pod.spec.containers` lists the item fields.
        let item_schema = resolve_ref(&items, &definitions);
        if item_schema.get("properties").is_some() {
            resolved = item_schema;
        }
    }
    if let Some(last) = field_path.last() {
        let ty = resolved
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("object");
        println!("\nFIELD: {last} <{ty}>\n");
    }
    if let Some(desc) = resolved.get("description").and_then(|v| v.as_str()) {
        println!("\nDESCRIPTION:\n    {}", desc.replace('\n', "\n    "));
    }
    if let Some(props) = resolved.get("properties").and_then(|v| v.as_object()) {
        println!("\nFIELDS:");
        let required: Vec<&str> = resolved
            .get("required")
            .and_then(|v| v.as_array())
            .map(|r| r.iter().filter_map(|x| x.as_str()).collect())
            .unwrap_or_default();
        for (name, prop) in props {
            let prop = resolve_ref(prop, &definitions);
            let ty = prop
                .get("type")
                .and_then(|v| v.as_str())
                .unwrap_or("object");
            let req = if required.contains(&name.as_str()) {
                " -required-"
            } else {
                ""
            };
            println!("  {name}\t<{ty}>{req}");
            if let Some(desc) = prop.get("description").and_then(|v| v.as_str()) {
                for line in desc.lines() {
                    println!("    {line}");
                }
                println!();
            }
            if recursive && let Some(sub) = prop.get("properties").and_then(|v| v.as_object()) {
                for (sub_name, sub_prop) in sub {
                    let sub_prop = resolve_ref(sub_prop, &definitions);
                    let sub_ty = sub_prop
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("object");
                    println!("    {sub_name} <{sub_ty}>");
                }
            }
        }
    }
    Ok(())
}

// ---- write commands ----

fn load_manifests(opts: &GlobalOpts) -> Result<Vec<Value>> {
    let mut docs = Vec::new();
    let mut sources: Vec<String> = Vec::new();
    for file in &opts.filename {
        if file == "-" {
            use std::io::Read;
            let mut buf = String::new();
            std::io::stdin().read_to_string(&mut buf)?;
            sources.push(buf);
        } else {
            let path = std::path::Path::new(file);
            if path.is_dir() {
                let recursive = opts.has("--recursive") || opts.has("-R");
                fn collect(
                    dir: &std::path::Path,
                    recursive: bool,
                    out: &mut Vec<std::path::PathBuf>,
                ) -> Result<()> {
                    for entry in std::fs::read_dir(dir)?.filter_map(|e| e.ok()) {
                        let entry_path = entry.path();
                        if entry_path.is_dir() {
                            if recursive {
                                collect(&entry_path, recursive, out)?;
                            }
                        } else if entry_path
                            .extension()
                            .map(|e| e == "yaml" || e == "yml" || e == "json")
                            .unwrap_or(false)
                        {
                            out.push(entry_path);
                        }
                    }
                    Ok(())
                }
                let mut entries = Vec::new();
                collect(path, recursive, &mut entries)?;
                entries.sort();
                for entry in entries {
                    sources.push(std::fs::read_to_string(entry)?);
                }
            } else {
                sources.push(std::fs::read_to_string(path)?);
            }
        }
    }
    for source in sources {
        for doc in serde_yaml_ng::Deserializer::from_str(&source) {
            let value = Value::deserialize(doc)?;
            if value.is_null() {
                continue;
            }
            if !value.is_object() {
                bail!("error: manifest document is not an object");
            }
            if let Some(metadata) = value.get("metadata")
                && !metadata.is_object()
            {
                bail!("error: manifest metadata is not an object");
            }
            if value.get("kind").and_then(|v| v.as_str()) == Some("List") {
                if let Some(items) = value.get("items").and_then(|v| v.as_array()) {
                    docs.extend(items.iter().cloned());
                }
            } else {
                docs.push(value);
            }
        }
    }
    Ok(docs)
}

use serde::Deserialize;

async fn def_for_object(client: &KubeClient, obj: &Value) -> Result<ResourceDef> {
    let kind = obj
        .get("kind")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow::anyhow!("error: object has no kind"))?;
    let api_version = obj
        .get("apiVersion")
        .and_then(|v| v.as_str())
        .unwrap_or("v1");
    let (group, version) = match api_version.split_once('/') {
        Some((g, v)) => (g.to_string(), v.to_string()),
        None => (String::new(), api_version.to_string()),
    };
    for def in registry() {
        if def.kind == kind && def.gvr.group == group && def.gvr.version == version {
            return Ok(def);
        }
    }
    let discovered = client.discover().await.unwrap_or_default();
    for (gvr, namespaced, k) in discovered {
        if k == kind && gvr.group == group && gvr.version == version {
            return Ok(ResourceDef {
                kind: k,
                namespaced,
                aliases: &[],
                gvr,
            });
        }
    }
    bail!("error: no matches for kind \"{kind}\" in version \"{api_version}\"")
}

fn object_ns(opts: &GlobalOpts, def: &ResourceDef, obj: &Value) -> Option<String> {
    if !def.namespaced {
        return None;
    }
    obj.pointer("/metadata/namespace")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .or_else(|| opts.namespace.clone())
        .or_else(|| Some("default".into()))
}

fn result_line(def: &ResourceDef, obj: &Value, verb: &str, opts: &GlobalOpts) {
    match opts.output.as_deref() {
        Some("name") => println!("{}/{}", def.kind.to_lowercase(), obj_name(obj)),
        Some("json") => println!("{}", serde_json::to_string_pretty(obj).unwrap_or_default()),
        Some("yaml") => print!("{}", serde_yaml_ng::to_string(obj).unwrap_or_default()),
        _ => println!("{}/{} {verb}", def.kind.to_lowercase(), obj_name(obj)),
    }
}

async fn create_maybe_dry(
    opts: &GlobalOpts,
    client: &KubeClient,
    def: &ResourceDef,
    ns: Option<&str>,
    mut obj: Value,
) -> Result<Value> {
    if let Some(ns) = ns {
        obj["metadata"]["namespace"] = Value::String(ns.to_string());
    }
    match opts.dry_run.as_deref() {
        Some("server") => {
            client
                .raw_request(
                    "POST",
                    &format!("{}?dryRun=All", def.gvr.collection_path(ns)),
                    Some(obj),
                )
                .await
        }
        Some(_) => Ok(obj),
        None => client.create(&def.gvr, ns, obj).await,
    }
}

async fn cmd_create(opts: &GlobalOpts) -> Result<()> {
    // create -f, plus generators: namespace/configmap/secret/serviceaccount
    if let Some(kind) = opts.rest.first() {
        match kind.as_str() {
            "namespace" | "ns" => {
                let client = connect(opts).await?;
                let name = opts.rest.get(1).cloned().unwrap_or_default();
                let obj = json!({"apiVersion":"v1","kind":"Namespace","metadata":{"name":name}});
                let def = resolve_def(&client, "namespaces").await?;
                let created = create_maybe_dry(opts, &client, &def, None, obj).await?;
                result_line(
                    &def,
                    &created,
                    if opts.dry_run.is_some() {
                        "created (dry run)"
                    } else {
                        "created"
                    },
                    opts,
                );
                return Ok(());
            }
            "configmap" | "cm" | "secret" | "serviceaccount" | "sa" => {
                return cmd_create_generator(opts, kind).await;
            }
            "deployment" | "deploy" | "job" | "cronjob" | "cj" | "service" | "svc" => {
                return cmd_create_workload(opts, kind).await;
            }
            "token" => {
                let client = connect(opts).await?;
                let sa = opts
                    .rest
                    .get(1)
                    .cloned()
                    .unwrap_or_else(|| "default".into());
                let ns = opts.namespace.as_deref().unwrap_or("default");
                let duration = opts
                    .flag("--duration")
                    .and_then(|v| crate::client::parse_duration_secs(&v))
                    .unwrap_or(3600.0) as i64;
                let body = json!({
                    "apiVersion": "authentication.k8s.io/v1", "kind": "TokenRequest",
                    "spec": {"expirationSeconds": duration}
                });
                let resp = client
                    .raw_request(
                        "POST",
                        &format!("/api/v1/namespaces/{ns}/serviceaccounts/{sa}/token"),
                        Some(body),
                    )
                    .await?;
                println!(
                    "{}",
                    resp.pointer("/status/token")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                );
                return Ok(());
            }
            _ => {}
        }
    }
    let client = connect(opts).await?;
    for mut obj in load_manifests(opts)? {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &def, &obj);
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let created = create_maybe_dry(opts, &client, &def, ns.as_deref(), obj).await?;
        result_line(
            &def,
            &created,
            if opts.dry_run.is_some() {
                "created (dry run)"
            } else {
                "created"
            },
            opts,
        );
    }
    Ok(())
}

async fn cmd_create_generator(opts: &GlobalOpts, kind: &str) -> Result<()> {
    let client = connect(opts).await?;
    // create secret generic|tls|docker-registry NAME ...
    let (subtype, name_idx) = if kind == "secret"
        && matches!(
            opts.rest.get(1).map(|s| s.as_str()),
            Some("generic" | "tls" | "docker-registry")
        ) {
        (opts.rest[1].clone(), 2)
    } else {
        (String::new(), 1)
    };
    let name = opts.rest.get(name_idx).cloned().unwrap_or_default();
    let mut data = serde_json::Map::new();
    let mut i = name_idx + 1;
    while i < opts.rest.len() {
        let arg = opts.rest[i].clone();
        let value_of = |arg: &str, flag: &str, i: &mut usize| -> Option<String> {
            if let Some(v) = arg.strip_prefix(&format!("{flag}=")) {
                Some(v.to_string())
            } else if arg == flag {
                *i += 1;
                opts.rest.get(*i).cloned()
            } else {
                None
            }
        };
        if let Some(lit) = value_of(&arg, "--from-literal", &mut i) {
            if let Some((k, v)) = lit.split_once('=') {
                data.insert(k.into(), Value::String(v.into()));
            }
        } else if let Some(file) = value_of(&arg, "--from-file", &mut i) {
            let (key, path) = match file.split_once('=') {
                Some((k, p)) => (k.to_string(), p.to_string()),
                None => (
                    std::path::Path::new(&file)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    file.clone(),
                ),
            };
            data.insert(key, Value::String(std::fs::read_to_string(path)?));
        } else if let Some(file) = value_of(&arg, "--from-env-file", &mut i) {
            for line in std::fs::read_to_string(&file)?.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if let Some((k, v)) = line.split_once('=') {
                    let v = v.trim().trim_matches(|c| c == '"' || c == '\'');
                    data.insert(k.trim().into(), Value::String(v.into()));
                }
            }
        }
        i += 1;
    }
    let (resource, obj) = match kind {
        "configmap" | "cm" => (
            "configmaps",
            json!({"apiVersion":"v1","kind":"ConfigMap","metadata":{"name":name},"data":data}),
        ),
        "secret" => {
            let (secret_type, raw): (&str, serde_json::Map<String, Value>) = match subtype.as_str()
            {
                "tls" => {
                    let cert = opts
                        .flag("--cert")
                        .ok_or_else(|| anyhow::anyhow!("error: --cert is required"))?;
                    let key = opts
                        .flag("--key")
                        .ok_or_else(|| anyhow::anyhow!("error: --key is required"))?;
                    let mut raw = serde_json::Map::new();
                    raw.insert(
                        "tls.crt".into(),
                        Value::String(std::fs::read_to_string(cert)?),
                    );
                    raw.insert(
                        "tls.key".into(),
                        Value::String(std::fs::read_to_string(key)?),
                    );
                    ("kubernetes.io/tls", raw)
                }
                "docker-registry" => {
                    let server = opts.flag("--docker-server").unwrap_or_default();
                    let username = opts.flag("--docker-username").unwrap_or_default();
                    let password = opts.flag("--docker-password").unwrap_or_default();
                    let email = opts.flag("--docker-email").unwrap_or_default();
                    let auth = base64_encode(format!("{username}:{password}").as_bytes());
                    let config = json!({"auths": {server: {
                            "username": username, "password": password,
                            "email": email, "auth": auth}}});
                    let mut raw = serde_json::Map::new();
                    raw.insert(
                        ".dockerconfigjson".into(),
                        Value::String(config.to_string()),
                    );
                    ("kubernetes.io/dockerconfigjson", raw)
                }
                _ => ("Opaque", data),
            };
            let encoded: serde_json::Map<String, Value> = raw
                .into_iter()
                .map(|(k, v)| {
                    (
                        k,
                        Value::String(base64_encode(v.as_str().unwrap_or("").as_bytes())),
                    )
                })
                .collect();
            (
                "secrets",
                json!({"apiVersion":"v1","kind":"Secret","metadata":{"name":name},"type":secret_type,"data":encoded}),
            )
        }
        _ => (
            "serviceaccounts",
            json!({"apiVersion":"v1","kind":"ServiceAccount","metadata":{"name":name}}),
        ),
    };
    let def = resolve_def(&client, resource).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let created = create_maybe_dry(opts, &client, &def, ns.as_deref(), obj).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}

pub fn base64_encode(bytes: &[u8]) -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        out.push(CHARS[(b[0] >> 2) as usize] as char);
        out.push(CHARS[(((b[0] & 3) << 4) | (b[1] >> 4)) as usize] as char);
        out.push(if chunk.len() > 1 {
            CHARS[(((b[1] & 15) << 2) | (b[2] >> 6)) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            CHARS[(b[2] & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

async fn cmd_apply(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let server_side = opts.has("--server-side");
    let prune = opts.has("--prune");
    if prune
        && opts
            .selector
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
    {
        bail!("error: --prune requires a non-empty -l/--selector");
    }
    let manifests = if let Some(dir) = opts.flag("-k").or_else(|| opts.flag("--kustomize")) {
        kustomize_build(std::path::Path::new(&dir))?
    } else {
        load_manifests(opts)?
    };
    for mut obj in manifests.clone() {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &def, &obj);
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let name = obj_name(&obj).to_string();
        if opts.dry_run.as_deref() == Some("server") {
            let path = format!(
                "{}?fieldManager=kubectl-oxide&dryRun=All",
                def.gvr.object_path(ns.as_deref(), &name)
            );
            let applied = client
                .patch_typed(
                    &path,
                    "application/apply-patch+yaml",
                    serde_yaml_ng::to_string(&obj)?.into_bytes(),
                )
                .await?;
            result_line(&def, &applied, "configured (dry run)", opts);
            continue;
        }
        if opts.dry_run.is_some() {
            result_line(&def, &obj, "configured (dry run)", opts);
            continue;
        }
        let existing = client.get(&def.gvr, ns.as_deref(), &name).await.ok();
        if server_side {
            let force = if opts.has("--force-conflicts") {
                "&force=true"
            } else {
                ""
            };
            let path = format!(
                "{}?fieldManager=kubectl-oxide{force}",
                def.gvr.object_path(ns.as_deref(), &name)
            );
            let applied = client
                .patch_typed(
                    &path,
                    "application/apply-patch+yaml",
                    serde_yaml_ng::to_string(&obj)?.into_bytes(),
                )
                .await?;
            result_line(
                &def,
                &applied,
                if existing.is_some() {
                    "configured"
                } else {
                    "created"
                },
                opts,
            );
            continue;
        }
        // Client-side apply: three-way merge against the
        // last-applied-configuration annotation, like kubectl.
        let manifest_json = serde_json::to_string(&obj)?;
        obj["metadata"]["annotations"]["kubectl.kubernetes.io/last-applied-configuration"] =
            Value::String(manifest_json);
        match existing {
            None => {
                let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
                result_line(&def, &created, "created", opts);
            }
            Some(current) => {
                let original: Value = current
                    .pointer(
                        "/metadata/annotations/kubectl.kubernetes.io~1last-applied-configuration",
                    )
                    .and_then(|v| v.as_str())
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or(json!({}));
                let mut patch = three_way_patch(&original, &obj, &current);
                // Never patch server-owned fields.
                if let Some(meta) = patch.get_mut("metadata").and_then(|m| m.as_object_mut()) {
                    for key in [
                        "uid",
                        "resourceVersion",
                        "creationTimestamp",
                        "generation",
                        "managedFields",
                    ] {
                        meta.remove(key);
                    }
                }
                if let Some(map) = patch.as_object_mut() {
                    map.remove("status");
                }
                let patched = client
                    .merge_patch(&def.gvr, ns.as_deref(), &name, patch)
                    .await?;
                result_line(&def, &patched, "configured", opts);
            }
        }
    }
    if prune {
        prune_applied(&client, opts, &manifests).await?;
    }
    Ok(())
}

async fn prune_applied(client: &KubeClient, opts: &GlobalOpts, manifests: &[Value]) -> Result<()> {
    // Delete objects matching the selector whose kind/name/namespace
    // is not in the applied set, per resource type present.
    let mut kinds: Vec<ResourceDef> = Vec::new();
    let mut keep: std::collections::HashSet<String> = std::collections::HashSet::new();
    for manifest in manifests {
        if let Ok(def) = def_for_object(client, manifest).await {
            keep.insert(format!(
                "{}/{}/{}",
                def.gvr.resource,
                object_ns(opts, &def, manifest).unwrap_or_default(),
                obj_name(manifest)
            ));
            if !kinds
                .iter()
                .any(|k: &ResourceDef| k.gvr.resource == def.gvr.resource)
            {
                kinds.push(def);
            }
        }
    }
    const PRUNE_ALLOWLIST: &[&str] = &[
        "configmaps",
        "services",
        "deployments",
        "daemonsets",
        "statefulsets",
        "replicasets",
        "jobs",
        "cronjobs",
        "ingresses",
        "persistentvolumeclaims",
        "serviceaccounts",
        "roles",
        "rolebindings",
        "horizontalpodautoscalers",
        "poddisruptionbudgets",
        "networkpolicies",
    ];
    for def in kinds {
        if !PRUNE_ALLOWLIST.contains(&def.gvr.resource.as_str()) {
            eprintln!(
                "warning: skipping prune for {} (not in allowlist)",
                def.gvr.resource
            );
            continue;
        }
        let ns = scope_ns(opts, &def).map(|s| s.to_string());
        let objects = filter_objects(opts, client.list(&def.gvr, ns.as_deref()).await?);
        for obj in objects {
            let key = format!(
                "{}/{}/{}",
                def.gvr.resource,
                obj_namespace(&obj),
                obj_name(&obj)
            );
            if !keep.contains(&key) {
                if opts.dry_run.is_some() {
                    println!(
                        "{}/{name} pruned (dry run)",
                        def.kind.to_lowercase(),
                        name = obj_name(&obj)
                    );
                } else {
                    let delete_ns = if def.namespaced {
                        Some(obj_namespace(&obj))
                    } else {
                        None
                    };
                    client.delete(&def.gvr, delete_ns, obj_name(&obj)).await?;
                    println!("{}/{} pruned", def.kind.to_lowercase(), obj_name(&obj));
                }
            }
        }
    }
    Ok(())
}

async fn cmd_replace(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let force = opts.has("--force");
    for mut obj in load_manifests(opts)? {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &def, &obj);
        if let Some(ns) = &ns {
            obj["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let name = obj_name(&obj).to_string();
        if opts.dry_run.is_some() {
            result_line(&def, &obj, "replaced (dry run)", opts);
            continue;
        }
        if force {
            let _ = client.delete(&def.gvr, ns.as_deref(), &name).await;
            let created = client.create(&def.gvr, ns.as_deref(), obj).await?;
            result_line(&def, &created, "replaced", opts);
            continue;
        }
        if let Ok(existing) = client.get(&def.gvr, ns.as_deref(), &name).await
            && let Some(rv) = existing.pointer("/metadata/resourceVersion")
        {
            obj["metadata"]["resourceVersion"] = rv.clone();
        }
        let replaced = client.replace(&def.gvr, ns.as_deref(), &name, obj).await?;
        result_line(&def, &replaced, "replaced", opts);
    }
    Ok(())
}

async fn cmd_delete(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let ignore_not_found = opts.has("--ignore-not-found");
    let grace = opts.flag("--grace-period");
    let force = opts.has("--force");
    let mut targets: Vec<(ResourceDef, Option<String>, String)> = Vec::new();
    if !opts.filename.is_empty() {
        for obj in load_manifests(opts)? {
            let def = def_for_object(&client, &obj).await?;
            let ns = object_ns(opts, &def, &obj);
            targets.push((def, ns, obj_name(&obj).to_string()));
        }
    } else if !opts.rest.is_empty() {
        let positional = positionals(&opts.rest);
        if positional.is_empty() {
            bail!("error: You must specify the type of resource to delete.");
        }
        let (ty, names) = parse_type_names(&positional);
        let def = resolve_def(&client, &ty).await?;
        let ns = scope_ns(opts, &def).map(|s| s.to_string());
        if names.is_empty() {
            // kubectl requires --all or a selector; never delete a
            // whole collection on a bare `delete <type>`.
            let has_selector = opts
                .selector
                .as_deref()
                .map(|s| !s.trim().is_empty())
                .unwrap_or(false)
                || opts
                    .field_selector
                    .as_deref()
                    .map(|s| !s.trim().is_empty())
                    .unwrap_or(false);
            if !has_selector && !opts.has("--all") {
                bail!(
                    "error: resource(s) were provided, but no name, label selector, or --all flag specified"
                );
            }
            let objects = filter_objects(opts, client.list(&def.gvr, ns.as_deref()).await?);
            for obj in objects {
                targets.push((
                    def.clone(),
                    Some(obj_namespace(&obj).to_string()),
                    obj_name(&obj).to_string(),
                ));
            }
        } else {
            for name in names {
                targets.push((def.clone(), ns.clone(), name));
            }
        }
    }
    if targets.is_empty() {
        bail!("error: You must specify the type of resource to delete.");
    }
    for (def, ns, name) in targets {
        if opts.dry_run.is_some() {
            println!("{}/{name} deleted (dry run)", def.kind.to_lowercase());
            continue;
        }
        let result = if force || grace.as_deref() == Some("0") {
            client.kill(&def.gvr, ns.as_deref(), &name).await
        } else {
            client.delete(&def.gvr, ns.as_deref(), &name).await
        };
        match result {
            Ok(()) => println!("{}/{name} deleted", def.kind.to_lowercase()),
            Err(e) => {
                if ignore_not_found && format!("{e}").contains("not found") {
                    continue;
                }
                return Err(e);
            }
        }
    }
    Ok(())
}

/// Positionals from rest, skipping flags and their values.
pub fn positionals(rest: &[String]) -> Vec<String> {
    const VALUE_FLAGS: &[&str] = &[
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
    ];
    let mut out = Vec::new();
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if arg == "--" {
            out.extend_from_slice(&rest[i + 1..]);
            break;
        }
        if VALUE_FLAGS.contains(&arg.as_str()) {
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
    let mut iter = rest.iter();
    while let Some(arg) = iter.next() {
        if arg == flag {
            return iter.next().cloned();
        }
        if let Some(v) = arg.strip_prefix(&format!("{flag}=")) {
            return Some(v.to_string());
        }
    }
    None
}

async fn cmd_patch(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let patch_text = opts
        .flag("-p")
        .or_else(|| opts.flag("--patch"))
        .ok_or_else(|| anyhow::anyhow!("error: must specify --patch"))?;
    let patch_type = opts.flag("--type").unwrap_or_else(|| "strategic".into());
    let content_type = match patch_type.as_str() {
        "merge" => "application/merge-patch+json",
        "json" => "application/json-patch+json",
        _ => "application/strategic-merge-patch+json",
    };
    for name in names {
        if opts.dry_run.is_some() {
            println!("{}/{name} patched (dry run)", def.kind.to_lowercase());
            continue;
        }
        let patched = client
            .patch_typed(
                &def.gvr.object_path(ns.as_deref(), &name),
                content_type,
                patch_text.clone().into_bytes(),
            )
            .await?;
        result_line(&def, &patched, "patched", opts);
    }
    Ok(())
}

async fn cmd_scale(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let replicas: i64 = opts
        .flag("--replicas")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("error: --replicas is required"))?;
    for name in names {
        let patched = client
            .merge_patch(
                &def.gvr,
                ns.as_deref(),
                &name,
                json!({"spec": {"replicas": replicas}}),
            )
            .await?;
        result_line(&def, &patched, "scaled", opts);
    }
    Ok(())
}

async fn cmd_label_annotate(opts: &GlobalOpts, annotate: bool) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, rest) = parse_type_names(&positional);
    // rest = names..., then k=v / k- pairs (contain = or end with -)
    let (names, pairs): (Vec<String>, Vec<String>) = rest
        .into_iter()
        .partition(|a| !a.contains('=') && !a.ends_with('-'));
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let field = if annotate { "annotations" } else { "labels" };
    let mut patch_map = serde_json::Map::new();
    for pair in &pairs {
        if let Some((k, v)) = pair.split_once('=') {
            patch_map.insert(k.into(), Value::String(v.into()));
        } else if let Some(k) = pair.strip_suffix('-') {
            patch_map.insert(k.into(), Value::Null);
        }
    }
    for name in names {
        if !opts.has("--overwrite") {
            let current = client.get(&def.gvr, ns.as_deref(), &name).await?;
            let existing = current.pointer(&format!("/metadata/{field}"));
            for (k, v) in &patch_map {
                if v.is_null() {
                    continue;
                }
                if let Some(old) = existing.and_then(|m| m.get(k)).and_then(|v| v.as_str())
                    && Some(old) != v.as_str()
                {
                    bail!("error: '{k}' already has a value ({old}), and --overwrite is false");
                }
            }
        }
        let patched = client
            .merge_patch(
                &def.gvr,
                ns.as_deref(),
                &name,
                json!({"metadata": {field: patch_map}}),
            )
            .await?;
        result_line(
            &def,
            &patched,
            if annotate { "annotated" } else { "labeled" },
            opts,
        );
    }
    Ok(())
}

async fn cmd_rollout(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let positional = positionals(opts.rest.get(1..).unwrap_or(&[]));
    if positional.is_empty() {
        bail!("error: You must specify the type of resource to rollout.");
    }
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    for name in &names {
        match sub.as_str() {
            "status" => {
                let watch = opts.rest.iter().any(|a| a == "-w" || a == "--watch");
                let timeout_secs: u64 = opts
                    .flag("--timeout")
                    .and_then(|v| v.trim_end_matches('s').parse().ok())
                    .unwrap_or(0);
                let deadline = if timeout_secs > 0 {
                    Some(std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs))
                } else {
                    None
                };
                loop {
                    let obj = client.get(&def.gvr, ns.as_deref(), name).await?;
                    let desired = obj
                        .pointer("/spec/replicas")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(1);
                    let ready = obj
                        .pointer("/status/readyReplicas")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    let updated = obj
                        .pointer("/status/updatedReplicas")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                    if ready == desired && updated == desired {
                        println!("{}/{name} successfully rolled out", def.kind.to_lowercase());
                        break;
                    } else {
                        println!(
                            "Waiting for {}/{name} rollout to finish: {updated} out of {desired} new replicas have been updated...",
                            def.kind.to_lowercase()
                        );
                        if !watch {
                            break;
                        }
                        if let Some(deadline) = deadline
                            && std::time::Instant::now() > deadline
                        {
                            bail!("error: timed out waiting for rollout");
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    }
                }
            }
            "history" => {
                let rs_gvr = Gvr::new("apps", "v1", "replicasets");
                let sets = client
                    .list(&rs_gvr, ns.as_deref())
                    .await
                    .unwrap_or_default();
                println!("REVISION  CHANGE-CAUSE");
                let mut revisions: Vec<(i64, String)> = sets
                    .iter()
                    .filter(|rs| {
                        rs.pointer("/metadata/ownerReferences")
                            .and_then(|v| v.as_array())
                            .map(|owners| {
                                owners.iter().any(|o| {
                                    o.get("name").and_then(|v| v.as_str()) == Some(name.as_str())
                                })
                            })
                            .unwrap_or(false)
                    })
                    .map(|rs| {
                        (
                            rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0),
                            rs.pointer("/metadata/annotations/kubernetes.io~1change-cause")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<none>")
                                .to_string(),
                        )
                    })
                    .collect();
                revisions.sort();
                for (rev, cause) in revisions {
                    println!("{rev}         {cause}");
                }
            }
            "restart" => {
                let now = chrono_now();
                let patched = client
                    .merge_patch(
                        &def.gvr,
                        ns.as_deref(),
                        name,
                        json!({"spec": {"template": {"metadata": {"annotations": {
                            "kubectl.kubernetes.io/restartedAt": now
                        }}}}}),
                    )
                    .await?;
                result_line(&def, &patched, "restarted", opts);
            }
            "pause" | "resume" => {
                let patched = client
                    .merge_patch(
                        &def.gvr,
                        ns.as_deref(),
                        name,
                        json!({"spec": {"paused": sub == "pause"}}),
                    )
                    .await?;
                result_line(
                    &def,
                    &patched,
                    if sub == "pause" { "paused" } else { "resumed" },
                    opts,
                );
            }
            "undo" => {
                // Roll back to previous ReplicaSet template.
                let rs_gvr = Gvr::new("apps", "v1", "replicasets");
                let sets = client
                    .list(&rs_gvr, ns.as_deref())
                    .await
                    .unwrap_or_default();
                let mut owned: Vec<&Value> = sets
                    .iter()
                    .filter(|rs| {
                        rs.pointer("/metadata/ownerReferences")
                            .and_then(|v| v.as_array())
                            .map(|owners| {
                                owners.iter().any(|o| {
                                    o.get("name").and_then(|v| v.as_str()) == Some(name.as_str())
                                })
                            })
                            .unwrap_or(false)
                    })
                    .collect();
                owned.sort_by_key(|rs| {
                    rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                        .and_then(|v| v.as_str())
                        .and_then(|s| s.parse::<i64>().ok())
                        .unwrap_or(0)
                });
                let target_rev = opts
                    .flag("--to-revision")
                    .and_then(|v| v.parse::<i64>().ok());
                let target = match target_rev {
                    Some(rev) => owned.iter().find(|rs| {
                        rs.pointer("/metadata/annotations/deployment.kubernetes.io~1revision")
                            .and_then(|v| v.as_str())
                            .and_then(|s| s.parse::<i64>().ok())
                            == Some(rev)
                    }),
                    None => owned.iter().rev().nth(1),
                }
                .ok_or_else(|| anyhow::anyhow!("error: no rollout history found"))?;
                let template = target
                    .pointer("/spec/template")
                    .cloned()
                    .unwrap_or(json!({}));
                let patched = client
                    .merge_patch(
                        &def.gvr,
                        ns.as_deref(),
                        name,
                        json!({"spec": {"template": template}}),
                    )
                    .await?;
                result_line(&def, &patched, "rolled back", opts);
            }
            other => bail!("error: unknown rollout subcommand \"{other}\""),
        }
    }
    Ok(())
}

pub fn chrono_now() -> String {
    // RFC3339 UTC from unix time without a chrono dependency.
    let secs = now_unix();
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!("{year:04}-{month:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

async fn cmd_set(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let positional = positionals(opts.rest.get(1..).unwrap_or(&[]));
    if positional.is_empty() {
        bail!("error: You must specify the type of resource to set.");
    }
    let (ty, rest) = parse_type_names(&positional);
    let (names, pairs): (Vec<String>, Vec<String>) =
        rest.into_iter().partition(|a| !a.contains('='));
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    for name in &names {
        let mut obj = client.get(&def.gvr, ns.as_deref(), name).await?;
        // Pod spec location: spec.template.spec for workloads, spec for pods.
        let pod_spec_ptr = if def.gvr.resource == "pods" {
            "/spec"
        } else {
            "/spec/template/spec"
        };
        match sub.as_str() {
            "image" => {
                for pair in &pairs {
                    let (container, image) = pair.split_once('=').unwrap();
                    if let Some(containers) = obj
                        .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                        .and_then(|v| v.as_array_mut())
                    {
                        for c in containers.iter_mut() {
                            if container == "*"
                                || c.get("name").and_then(|v| v.as_str()) == Some(container)
                            {
                                c["image"] = Value::String(image.into());
                            }
                        }
                    }
                }
            }
            "env" => {
                for pair in &pairs {
                    let (key, value) = pair.split_once('=').unwrap();
                    if let Some(containers) = obj
                        .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                        .and_then(|v| v.as_array_mut())
                    {
                        for c in containers.iter_mut() {
                            let env = c
                                .as_object_mut()
                                .unwrap()
                                .entry("env")
                                .or_insert_with(|| json!([]));
                            if let Some(arr) = env.as_array_mut() {
                                arr.retain(|e| e.get("name").and_then(|v| v.as_str()) != Some(key));
                                arr.push(json!({"name": key, "value": value}));
                            }
                        }
                    }
                }
            }
            "resources" => {
                // --limits=cpu=500m,memory=512Mi --requests=...
                for flag in ["--limits", "--requests"] {
                    if let Some(spec) = flag_value(&opts.rest, flag) {
                        let field = flag.trim_start_matches('-');
                        if let Some(containers) = obj
                            .pointer_mut(&format!("{pod_spec_ptr}/containers"))
                            .and_then(|v| v.as_array_mut())
                        {
                            for c in containers.iter_mut() {
                                for pair in spec.split(',') {
                                    if let Some((k, v)) = pair.split_once('=') {
                                        c["resources"][field][k] = Value::String(v.into());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            other => bail!("error: unknown set subcommand \"{other}\" (image|env|resources)"),
        }
        let patch = if def.gvr.resource == "pods" {
            json!({"spec": obj.get("spec").cloned().unwrap_or(json!({}))})
        } else {
            json!({"spec": {"template": {"spec": obj
                .pointer("/spec/template/spec")
                .cloned()
                .unwrap_or(json!({}))}}})
        };
        let replaced = client
            .merge_patch(&def.gvr, ns.as_deref(), name, patch)
            .await?;
        result_line(&def, &replaced, &format!("{sub} updated"), opts);
    }
    Ok(())
}

async fn cmd_expose(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let port: i64 = opts
        .flag("--port")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("error: --port is required"))?;
    let target_port = opts
        .flag("--target-port")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(port);
    let svc_type = opts.flag("--type").unwrap_or_else(|| "ClusterIP".into());
    for name in &names {
        let source = client.get(&def.gvr, ns.as_deref(), name).await?;
        let selector = source
            .pointer("/spec/template/metadata/labels")
            .or_else(|| source.pointer("/metadata/labels"))
            .cloned()
            .unwrap_or(json!({}));
        if selector.as_object().map(|m| m.is_empty()).unwrap_or(true) {
            bail!("error: couldn't find selector for {name}; refusing to expose all pods");
        }
        let svc_name = opts.flag("--name").unwrap_or_else(|| name.clone());
        let svc = json!({
            "apiVersion": "v1", "kind": "Service",
            "metadata": {"name": svc_name, "labels": {"run": name}},
            "spec": {"type": svc_type, "selector": selector,
                     "ports": [{"port": port, "targetPort": target_port}]}
        });
        let svc_def = resolve_def(&client, "services").await?;
        let created = client.create(&svc_def.gvr, ns.as_deref(), svc).await?;
        result_line(&svc_def, &created, "exposed", opts);
    }
    Ok(())
}

async fn cmd_run(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let name = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let image = opts
        .flag("--image")
        .ok_or_else(|| anyhow::anyhow!("error: --image is required"))?;
    let restart = opts.flag("--restart").unwrap_or_else(|| "Always".into());
    let command: Vec<String> = if !opts.after_dashdash.is_empty() {
        opts.after_dashdash.clone()
    } else {
        positional[1..].to_vec()
    };
    let mut container = json!({"name": name, "image": image});
    if !command.is_empty() {
        if opts.has("--command") {
            container["command"] = json!(command);
        } else {
            container["args"] = json!(command);
        }
    }
    if let Some(port) = opts.flag("--port").and_then(|v| v.parse::<i64>().ok()) {
        container["ports"] = json!([{"containerPort": port}]);
    }
    let pod = json!({
        "apiVersion": "v1", "kind": "Pod",
        "metadata": {"name": name, "labels": {"run": name}},
        "spec": {"restartPolicy": restart, "containers": [container]}
    });
    let def = resolve_def(&client, "pods").await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let created = create_maybe_dry(opts, &client, &def, ns.as_deref(), pod).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}

async fn cmd_autoscale(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let min: i64 = opts.flag("--min").and_then(|v| v.parse().ok()).unwrap_or(1);
    let max: i64 = opts
        .flag("--max")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| anyhow::anyhow!("error: --max is required"))?;
    let cpu: i64 = opts
        .flag("--cpu-percent")
        .and_then(|v| v.parse().ok())
        .unwrap_or(80);
    for name in &names {
        let hpa = json!({
            "apiVersion": "autoscaling/v2", "kind": "HorizontalPodAutoscaler",
            "metadata": {"name": name},
            "spec": {
                "scaleTargetRef": {"apiVersion": format!("{}/{}", def.gvr.group, def.gvr.version).trim_start_matches('/').to_string(),
                                   "kind": def.kind, "name": name},
                "minReplicas": min, "maxReplicas": max,
                "metrics": [{"type": "Resource", "resource": {"name": "cpu",
                    "target": {"type": "Utilization", "averageUtilization": cpu}}}]
            }
        });
        let hpa_def = resolve_def(&client, "hpa").await?;
        let created = client.create(&hpa_def.gvr, ns.as_deref(), hpa).await?;
        result_line(&hpa_def, &created, "autoscaled", opts);
    }
    Ok(())
}

async fn cmd_wait(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    if names.is_empty() {
        bail!("error: You must specify a resource name to wait on.");
    }
    let condition = opts
        .flag("--for")
        .unwrap_or_else(|| "condition=Ready".into());
    let timeout_secs: u64 = opts
        .flag("--timeout")
        .and_then(|v| crate::client::parse_duration_secs(&v))
        .map(|s| s as u64)
        .unwrap_or(30);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        let mut all_met = true;
        for name in &names {
            let obj = match client.get(&def.gvr, ns.as_deref(), name).await {
                Ok(obj) => obj,
                Err(_) if condition == "delete" => continue,
                Err(e) => return Err(e),
            };
            let met = if let Some(cond) = condition.strip_prefix("condition=") {
                let (cond, want) = match cond.split_once('=') {
                    Some((c, w)) => (c, w),
                    None => (cond, "True"),
                };
                obj.pointer("/status/conditions")
                    .and_then(|v| v.as_array())
                    .map(|conds| {
                        conds.iter().any(|c| {
                            c.get("type").and_then(|v| v.as_str()) == Some(cond)
                                && c.get("status").and_then(|v| v.as_str()) == Some(want)
                        })
                    })
                    .unwrap_or(false)
            } else if let Some(expr) = condition.strip_prefix("jsonpath=") {
                // --for=jsonpath='{.status.phase}'=Running
                match expr.rsplit_once('=') {
                    Some((path, want)) => {
                        jsonpath(path, &obj).first().map(|v| v.as_str()) == Some(want)
                    }
                    None => !jsonpath(expr, &obj).is_empty(),
                }
            } else {
                false // delete: get succeeded, so not deleted yet
            };
            if !met {
                all_met = false;
            }
        }
        if all_met {
            for name in &names {
                println!("{}/{name} condition met", def.kind.to_lowercase());
            }
            return Ok(());
        }
        if std::time::Instant::now() > deadline {
            bail!(
                "error: timed out waiting for the condition on {}/{:?}",
                def.kind.to_lowercase(),
                names
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}

async fn cmd_diff(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let mut exit = 0;
    fn normalize(value: &Value) -> Value {
        let mut clean = value.clone();
        if let Some(meta) = clean.get_mut("metadata").and_then(|m| m.as_object_mut()) {
            for key in [
                "managedFields",
                "uid",
                "creationTimestamp",
                "generation",
                "resourceVersion",
                "selfLink",
            ] {
                meta.remove(key);
            }
            if let Some(ann) = meta.get_mut("annotations").and_then(|a| a.as_object_mut()) {
                ann.remove("kubectl.kubernetes.io/last-applied-configuration");
                ann.remove("deployment.kubernetes.io/revision");
            }
            for key in ["annotations", "labels"] {
                if meta
                    .get(key)
                    .and_then(|v| v.as_object())
                    .map(|m| m.is_empty())
                    .unwrap_or(false)
                {
                    meta.remove(key);
                }
            }
        }
        if let Some(map) = clean.as_object_mut() {
            map.remove("status");
        }
        clean
    }
    for obj in load_manifests(opts)? {
        let def = def_for_object(&client, &obj).await?;
        let ns = object_ns(opts, &def, &obj);
        let name = obj_name(&obj).to_string();
        let live = client.get(&def.gvr, ns.as_deref(), &name).await.ok();
        let live_yaml = live
            .as_ref()
            .map(|v| serde_yaml_ng::to_string(&normalize(v)).unwrap_or_default())
            .unwrap_or_default();
        let mut desired = normalize(&obj);
        if let Some(ns) = &ns {
            desired["metadata"]["namespace"] = Value::String(ns.clone());
        }
        let desired_yaml = serde_yaml_ng::to_string(&desired)?;
        if live_yaml == desired_yaml {
            continue;
        }
        exit = 1;
        println!(
            "diff -u -N {}/{name} {}/{name}",
            def.kind.to_lowercase(),
            def.kind.to_lowercase()
        );
        // Simple line diff.
        let live_lines: Vec<&str> = live_yaml.lines().collect();
        let desired_lines: Vec<&str> = desired_yaml.lines().collect();
        for line in &live_lines {
            if !desired_lines.contains(line) {
                println!("-{line}");
            }
        }
        for line in &desired_lines {
            if !live_lines.contains(line) {
                println!("+{line}");
            }
        }
    }
    std::process::exit(exit);
}
async fn cmd_edit(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let editor = std::env::var("KUBE_EDITOR")
        .or_else(|_| std::env::var("EDITOR"))
        .unwrap_or_else(|_| "vi".into());
    for name in &names {
        let obj = client.get(&def.gvr, ns.as_deref(), name).await?;
        let mut clean = obj.clone();
        if let Some(meta) = clean.get_mut("metadata").and_then(|v| v.as_object_mut()) {
            meta.remove("managedFields");
        }
        let dir = std::env::temp_dir().join(format!(
            "kubectl-oxide-edit-{}-{}",
            std::process::id(),
            now_unix() % 1_000_000
        ));
        std::fs::create_dir(&dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
        }
        let file = dir.join("edit.yaml");
        std::fs::write(&file, serde_yaml_ng::to_string(&clean)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
        }
        let mut editor_parts = editor.split_whitespace();
        let editor_bin = editor_parts.next().unwrap_or("vi");
        let editor_args: Vec<&str> = editor_parts.collect();
        let status = std::process::Command::new(editor_bin)
            .args(&editor_args)
            .arg(&file)
            .env_remove("KUBE_OXIDE_TOKEN")
            .status();
        let edited_text = std::fs::read_to_string(&file);
        let _ = std::fs::remove_dir_all(&dir);
        let status = status?;
        if !status.success() {
            bail!("error: editor exited with {status}");
        }
        let edited: Value = serde_yaml_ng::from_str(&edited_text?)?;
        if edited == clean {
            println!("Edit cancelled, no changes made.");
            continue;
        }
        let replaced = client
            .replace(&def.gvr, ns.as_deref(), name, edited)
            .await?;
        result_line(&def, &replaced, "edited", opts);
    }
    Ok(())
}

// ---- debug commands ----

async fn resolve_pod(
    client: &KubeClient,
    opts: &GlobalOpts,
    target: &str,
) -> Result<(String, String)> {
    // pod name, or deploy/name, svc/name, job/name -> a pod behind it.
    let ns = opts.namespace.as_deref().unwrap_or("default").to_string();
    if let Some((ty, name)) = target.split_once('/') {
        let def = resolve_def(client, ty).await?;
        if def.gvr.resource == "pods" {
            return Ok((ns, name.to_string()));
        }
        let obj = client.get(&def.gvr, Some(&ns), name).await?;
        let selector = obj
            .pointer("/spec/selector/matchLabels")
            .or_else(|| obj.pointer("/spec/selector"))
            .cloned()
            .unwrap_or(json!({}));
        let sel = selector
            .as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        let pods = client
            .list_field_selector(&Gvr::new("", "v1", "pods"), Some(&ns), "")
            .await
            .unwrap_or_default();
        if sel.is_empty() {
            bail!("error: {target} has no selector; specify a pod directly");
        }
        let pod = pods
            .iter()
            .find(|p| {
                let labels = p.pointer("/metadata/labels").cloned().unwrap_or(json!({}));
                selector_matches(&sel, &labels)
                    && p.pointer("/metadata/deletionTimestamp").is_none()
                    && p.pointer("/status/phase").and_then(|v| v.as_str()) == Some("Running")
            })
            .ok_or_else(|| anyhow::anyhow!("error: no pods found for {target}"))?;
        return Ok((ns, obj_name(pod).to_string()));
    }
    Ok((ns, target.to_string()))
}

async fn default_container(
    client: &KubeClient,
    ns: &str,
    pod: &str,
    container: Option<String>,
) -> Result<Option<String>> {
    if container.is_some() {
        return Ok(container);
    }
    let pod_obj = client
        .get(&Gvr::new("", "v1", "pods"), Some(ns), pod)
        .await?;
    // kubectl honors the default-container annotation, else first container.
    if let Some(name) = pod_obj
        .pointer("/metadata/annotations/kubectl.kubernetes.io~1default-container")
        .and_then(|v| v.as_str())
    {
        return Ok(Some(name.to_string()));
    }
    let names: Vec<String> = pod_obj
        .pointer("/spec/containers")
        .and_then(|v| v.as_array())
        .map(|cs| {
            cs.iter()
                .filter_map(|c| c.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    if names.len() > 1 {
        eprintln!(
            "Defaulted container \"{}\" out of: {}",
            names[0],
            names.join(", ")
        );
    }
    Ok(names.into_iter().next())
}

fn pod_container_names(pod: &Value) -> Vec<String> {
    pod.pointer("/spec/containers")
        .and_then(|v| v.as_array())
        .map(|cs| {
            cs.iter()
                .filter_map(|c| c.get("name").and_then(|n| n.as_str()).map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

async fn cmd_logs(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    if let Some(selector) = &opts.selector {
        // kubectl logs -l app=web [--all-containers] [--prefix]
        let ns = opts
            .namespace
            .as_deref()
            .unwrap_or(&client.default_namespace)
            .to_string();
        let pods = client.list(&Gvr::new("", "v1", "pods"), Some(&ns)).await?;
        let tail: u32 = opts
            .flag("--tail")
            .and_then(|v| v.parse().ok())
            .unwrap_or(u32::MAX);
        let all_containers = opts.has("--all-containers");
        let prefix = opts.has("--prefix");
        let container = opts.flag("-c").or_else(|| opts.flag("--container"));
        let previous = opts.has("-p") || opts.has("--previous");
        let since = opts
            .flag("--since")
            .and_then(|v| crate::client::parse_duration_secs(&v).map(|s| s as u64));
        for pod in pods {
            let labels = pod
                .pointer("/metadata/labels")
                .cloned()
                .unwrap_or(json!({}));
            if !selector_matches(selector, &labels) {
                continue;
            }
            let name = obj_name(&pod).to_string();
            let containers = if all_containers {
                pod_container_names(&pod)
            } else if let Some(c) = &container {
                vec![c.clone()]
            } else {
                pod_container_names(&pod).into_iter().take(1).collect()
            };
            for c in containers {
                let text = client
                    .pod_logs(&ns, &name, Some(&c), tail, previous, since)
                    .await
                    .unwrap_or_default();
                for line in text.lines() {
                    if prefix {
                        println!("[pod/{name}/{c}] {line}");
                    } else {
                        println!("{line}");
                    }
                }
            }
        }
        return Ok(());
    }
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    let container = opts.flag("-c").or_else(|| opts.flag("--container"));
    let tail: u32 = opts
        .flag("--tail")
        .and_then(|v| {
            if v == "-1" {
                Some(u32::MAX)
            } else {
                v.parse().ok()
            }
        })
        .unwrap_or(u32::MAX);
    let previous = opts.rest.iter().any(|a| a == "-p" || a == "--previous");
    let follow = opts.rest.iter().any(|a| a == "-f" || a == "--follow");
    let timestamps = opts.has("--timestamps");
    let since = opts
        .flag("--since")
        .and_then(|v| crate::client::parse_duration_secs(&v).map(|s| s as u64));
    let all_containers = opts.has("--all-containers");
    let prefix = opts.has("--prefix");
    if all_containers {
        let pod_obj = client
            .get(&Gvr::new("", "v1", "pods"), Some(&ns), &pod)
            .await?;
        let containers: Vec<String> = pod_obj
            .pointer("/spec/containers")
            .and_then(|v| v.as_array())
            .map(|cs| {
                cs.iter()
                    .filter_map(|c| {
                        c.get("name")
                            .and_then(|n| n.as_str())
                            .map(|s| s.to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        for c in containers {
            let text = client
                .pod_logs(&ns, &pod, Some(&c), tail, previous, since)
                .await?;
            for line in text.lines() {
                if prefix {
                    println!("[pod/{pod}/{c}] {line}");
                } else {
                    println!("{line}");
                }
            }
        }
        return Ok(());
    }
    if follow {
        let container = default_container(&client, &ns, &pod, container.clone()).await?;
        use futures::StreamExt;
        use futures::io::AsyncBufReadExt;
        let stream = client
            .pod_logs_stream(&ns, &pod, container.as_deref(), tail, timestamps, since)
            .await?;
        let mut lines = stream.lines();
        while let Some(Ok(line)) = lines.next().await {
            println!("{line}");
        }
        return Ok(());
    }
    let container = default_container(&client, &ns, &pod, container).await?;
    let text = client
        .pod_logs(&ns, &pod, container.as_deref(), tail, previous, since)
        .await?;
    print!("{text}");
    if !text.ends_with('\n') && !text.is_empty() {
        println!();
    }
    Ok(())
}

fn status_exit_code(
    status: &k8s_openapi::apimachinery::pkg::apis::meta::v1::Status,
) -> Option<i32> {
    status.details.as_ref().and_then(|d| {
        d.causes.as_ref().and_then(|causes| {
            causes
                .iter()
                .find(|c| c.reason.as_deref() == Some("ExitCode"))
                .and_then(|c| c.message.as_deref())
                .and_then(|m| m.parse::<i32>().ok())
        })
    })
}

async fn run_attached(
    mut attached: kube::api::AttachedProcess,
    stdin_enabled: bool,
) -> Result<i32> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stdin = attached.stdin();
    let mut stdout = attached.stdout();
    let mut stderr = attached.stderr();
    let status = attached.take_status();
    let stdin_task = tokio::spawn(async move {
        if !stdin_enabled {
            if let Some(mut s) = stdin {
                let _ = s.shutdown().await;
            }
            return;
        }
        let mut input = tokio::io::stdin();
        let mut buf = [0u8; 4096];
        loop {
            match input.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if let Some(s) = stdin.as_mut() {
                        let _ = s.write_all(&buf[..n]).await;
                        let _ = s.flush().await;
                    }
                }
            }
        }
        if let Some(mut s) = stdin {
            // Dropping does not close stdin in kube-rs; shutdown signals EOF.
            let _ = s.shutdown().await;
        }
    });
    let stdout_task = tokio::spawn(async move {
        if let Some(mut out) = stdout.take() {
            let mut buf = [0u8; 8192];
            let mut sink = tokio::io::stdout();
            loop {
                match out.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let _ = sink.write_all(&buf[..n]).await;
                        let _ = sink.flush().await;
                    }
                }
            }
        }
    });
    let stderr_task = tokio::spawn(async move {
        if let Some(mut err) = stderr.take() {
            let mut buf = [0u8; 8192];
            let mut sink = tokio::io::stderr();
            loop {
                match err.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let _ = sink.write_all(&buf[..n]).await;
                        let _ = sink.flush().await;
                    }
                }
            }
        }
    });
    let _ = stdout_task.await;
    let _ = stderr_task.await;
    stdin_task.abort();
    if let Some(status) = status
        && let Some(status) = status.await
        && status.status.as_deref() == Some("Failure")
    {
        if let Some(code) = status_exit_code(&status) {
            eprintln!("command terminated with exit code {code}");
            return Ok(code);
        }
        if let Some(message) = &status.message
            && !message.is_empty()
        {
            eprintln!("{message}");
        }
        return Ok(1);
    }
    Ok(0)
}

async fn cmd_exec(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    let container = opts.flag("-c").or_else(|| opts.flag("--container"));
    let tty = opts
        .rest
        .iter()
        .any(|a| a == "-t" || a == "--tty" || a == "-it" || a == "-ti");
    let command: Vec<String> = if !opts.after_dashdash.is_empty() {
        opts.after_dashdash.clone()
    } else {
        positional[1..].to_vec()
    };
    if command.is_empty() {
        bail!("error: You must specify a command to execute. Use \"--\" to separate.");
    }
    let container = default_container(&client, &ns, &pod, container).await?;
    let attached = client
        .exec_command(&ns, &pod, container.as_deref(), &command, tty)
        .await?;
    let stdin_enabled = tty
        || opts.rest.iter().any(|a| {
            matches!(a.as_str(), "-i" | "--stdin" | "-it" | "-ti") || a.starts_with("--stdin=")
        });
    let code = run_attached(attached, stdin_enabled).await?;
    std::process::exit(code);
}

async fn cmd_attach(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    let container = opts.flag("-c").or_else(|| opts.flag("--container"));
    let container = default_container(&client, &ns, &pod, container).await?;
    let attached = client.attach(&ns, &pod, container.as_deref()).await?;
    let code = run_attached(attached, true).await?;
    std::process::exit(code);
}

async fn cmd_port_forward(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a resource to forward to."))?;
    // For a Service, the requested port is the service port; resolve
    // targetPort (numeric or named) before forwarding to the pod.
    let mut service_ports: Vec<Value> = Vec::new();
    if let Some((ty, name)) = target.split_once('/')
        && matches!(ty, "svc" | "service" | "services")
    {
        let ns = opts.namespace.as_deref().unwrap_or("default");
        let svc = client
            .get(&Gvr::new("", "v1", "services"), Some(ns), name)
            .await?;
        service_ports = svc
            .pointer("/spec/ports")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
    }
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    // Named pod ports, for targetPort names and local:name specs.
    let pod_obj = client
        .get(&Gvr::new("", "v1", "pods"), Some(&ns), &pod)
        .await
        .unwrap_or(json!({}));
    let named_port = |name: &str| -> Option<u16> {
        pod_obj
            .pointer("/spec/containers")
            .and_then(|v| v.as_array())
            .and_then(|cs| {
                cs.iter().find_map(|c| {
                    c.get("ports").and_then(|v| v.as_array()).and_then(|ports| {
                        ports.iter().find_map(|port| {
                            if port.get("name").and_then(|v| v.as_str()) == Some(name) {
                                port.get("containerPort")
                                    .and_then(|v| v.as_u64())
                                    .map(|p| p as u16)
                            } else {
                                None
                            }
                        })
                    })
                })
            })
    };
    let resolve_remote = |spec: &str| -> Result<u16> {
        if !service_ports.is_empty() {
            // Match by service port number or port name.
            for port in &service_ports {
                let svc_port = port.get("port").and_then(|v| v.as_u64());
                let svc_name = port.get("name").and_then(|v| v.as_str());
                if svc_port.map(|p| p.to_string()).as_deref() == Some(spec)
                    || svc_name == Some(spec)
                {
                    return match port.get("targetPort") {
                        Some(Value::Number(n)) => Ok(n.as_u64().unwrap_or(0) as u16),
                        Some(Value::String(name)) => named_port(name).ok_or_else(|| {
                            anyhow::anyhow!("error: targetPort \"{name}\" not found on pod")
                        }),
                        _ => Ok(svc_port.unwrap_or(0) as u16),
                    };
                }
            }
            bail!("error: service does not have a port \"{spec}\"");
        }
        if let Ok(port) = spec.parse::<u16>() {
            return Ok(port);
        }
        named_port(spec).ok_or_else(|| anyhow::anyhow!("error: port \"{spec}\" not found on pod"))
    };
    let mut forwards: Vec<(u16, u16)> = Vec::new();
    for spec in &positional[1..] {
        match spec.split_once(':') {
            // ":8080" and "0:8080": ephemeral local port.
            Some(("", remote)) => forwards.push((0, resolve_remote(remote)?)),
            Some((local, remote)) => forwards.push((local.parse()?, resolve_remote(remote)?)),
            None => {
                let remote = resolve_remote(spec)?;
                let local = spec.parse::<u16>().unwrap_or(remote);
                forwards.push((local, remote));
            }
        }
    }
    if forwards.is_empty() {
        bail!("error: You must specify at least one port to forward.");
    }
    let mut tasks = Vec::new();
    for (local, remote) in forwards {
        let client = client.clone();
        let ns = ns.clone();
        let pod = pod.clone();
        tasks.push(tokio::spawn(async move {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", local)).await?;
            let bound = listener.local_addr()?.port();
            println!("Forwarding from 127.0.0.1:{bound} -> {remote}");
            loop {
                let (mut socket, _) = listener.accept().await?;
                let client = client.clone();
                let ns = ns.clone();
                let pod = pod.clone();
                tokio::spawn(async move {
                    if let Ok(mut forwarder) = client.portforward(&ns, &pod, remote).await
                        && let Some(mut stream) = forwarder.take_stream(remote)
                    {
                        let _ = tokio::io::copy_bidirectional(&mut socket, &mut stream).await;
                    }
                });
            }
            #[allow(unreachable_code)]
            Ok::<(), anyhow::Error>(())
        }));
    }
    for task in tasks {
        task.await??;
    }
    Ok(())
}

/// Run exec, feeding stdin bytes, collecting stdout/stderr/status.
/// Returns (stdout, exit_code, stderr).
async fn exec_collect(
    client: &KubeClient,
    ns: &str,
    pod: &str,
    container: Option<&str>,
    command: &[String],
    input: Vec<u8>,
) -> Result<(Vec<u8>, i32, String)> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut attached = client
        .exec_command(ns, pod, container, command, false)
        .await?;
    let status = attached.take_status();
    let mut stdin = attached.stdin();
    let mut stdout = attached.stdout();
    let mut stderr = attached.stderr();
    let write_task = tokio::spawn(async move {
        if let Some(mut s) = stdin.take() {
            let _ = s.write_all(&input).await;
            let _ = s.flush().await;
            // Dropping does not close stdin in kube-rs; shutdown is EOF.
            let _ = s.shutdown().await;
        }
    });
    let out_task = tokio::spawn(async move {
        let mut data = Vec::new();
        if let Some(mut out) = stdout.take() {
            let _ = out.read_to_end(&mut data).await;
        }
        data
    });
    let err_task = tokio::spawn(async move {
        let mut data = Vec::new();
        if let Some(mut err) = stderr.take() {
            let _ = err.read_to_end(&mut data).await;
        }
        data
    });
    let data = out_task.await.unwrap_or_default();
    let err = err_task.await.unwrap_or_default();
    let _ = write_task.await;
    let mut code = 0;
    if let Some(status) = status
        && let Some(status) = status.await
        && status.status.as_deref() == Some("Failure")
    {
        code = status_exit_code(&status).unwrap_or(1);
    }
    Ok((data, code, String::from_utf8_lossy(&err).to_string()))
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

async fn cmd_cp(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    if positional.len() < 2 {
        bail!("error: You must specify source and destination.");
    }
    let container = opts.flag("-c").or_else(|| opts.flag("--container"));
    let (src, dst) = (&positional[0], &positional[1]);
    // pod:path forms, optionally ns/pod:path. A local path with a colon
    // only counts as remote if the part before ':' has no '.' or '/'
    // beyond ns/pod (so ./a:b and file.txt:x stay local-ish; kubectl
    // uses the same heuristic).
    let parse_remote = |s: &str| -> Option<(String, String, String)> {
        let (left, path) = s.split_once(':')?;
        if left.is_empty() || left.starts_with('.') || left.starts_with('/') {
            return None;
        }
        match left.split_once('/') {
            Some((ns, pod)) if !pod.contains('/') => Some((ns.into(), pod.into(), path.into())),
            Some(_) => None,
            None => Some((
                opts.namespace
                    .as_deref()
                    .unwrap_or(&client.default_namespace)
                    .into(),
                left.into(),
                path.into(),
            )),
        }
    };
    if let Some((ns, pod, remote_path)) = parse_remote(src) {
        // Download: tar the basename from its parent so members are
        // relative (real-remote.txt, rdir/sub/f.txt), like kubectl.
        let container = default_container(&client, &ns, &pod, container.clone()).await?;
        let trimmed = remote_path.trim_end_matches('/');
        let (parent, base) = match trimmed.rsplit_once('/') {
            Some((p, b)) if !b.is_empty() => (
                if p.is_empty() {
                    "/".to_string()
                } else {
                    p.to_string()
                },
                b.to_string(),
            ),
            _ => (".".to_string(), trimmed.to_string()),
        };
        let command = vec![
            "tar".into(),
            "cf".into(),
            "-".into(),
            "-C".into(),
            parent,
            base.clone(),
        ];
        let (data, code, err) = exec_collect(
            &client,
            &ns,
            &pod,
            container.as_deref(),
            &command,
            Vec::new(),
        )
        .await?;
        if code != 0 || data.is_empty() {
            bail!(
                "error: {}",
                if err.trim().is_empty() {
                    format!("tar: {remote_path}: not found in container")
                } else {
                    err.trim().to_string()
                }
            );
        }
        // Extract to a temp dir, validating members, then move into place.
        let tmp = std::env::temp_dir().join(format!(
            "kube-oxide-cp-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&tmp)?;
        let extract = (|| -> Result<()> {
            let mut archive = tar::Archive::new(std::io::Cursor::new(&data));
            for entry in archive.entries()? {
                let mut entry = entry?;
                let path = entry.path()?.into_owned();
                if path.is_absolute()
                    || path
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    bail!("error: refusing unsafe tar member {}", path.display());
                }
                let kind = entry.header().entry_type();
                if !kind.is_file() && !kind.is_dir() {
                    bail!("error: refusing non-regular tar member {}", path.display());
                }
                entry.unpack_in(&tmp)?;
            }
            Ok(())
        })();
        if let Err(e) = extract {
            let _ = std::fs::remove_dir_all(&tmp);
            return Err(e);
        }
        let extracted = tmp.join(&base);
        if !extracted.exists() {
            let _ = std::fs::remove_dir_all(&tmp);
            bail!("error: {remote_path} not found in container");
        }
        let dst_path = std::path::Path::new(dst);
        let target = if dst_path.is_dir() || dst.ends_with('/') {
            std::fs::create_dir_all(dst_path)?;
            dst_path.join(&base)
        } else {
            if let Some(parent) = dst_path.parent()
                && !parent.as_os_str().is_empty()
            {
                std::fs::create_dir_all(parent)?;
            }
            dst_path.to_path_buf()
        };
        if target.exists() {
            if target.is_dir() {
                std::fs::remove_dir_all(&target)?;
            } else {
                std::fs::remove_file(&target)?;
            }
        }
        std::fs::rename(&extracted, &target).or_else(|_| -> Result<()> {
            // Cross-filesystem fallback.
            if extracted.is_dir() {
                copy_dir(&extracted, &target)
            } else {
                std::fs::copy(&extracted, &target)?;
                Ok(())
            }
        })?;
        let _ = std::fs::remove_dir_all(&tmp);
        println!("copied {remote_path} to {dst}");
    } else if let Some((ns, pod, remote_path)) = parse_remote(dst) {
        // Upload: tar basename from local parent, extract into remote
        // parent (or into remote_path itself if it ends with '/').
        let container = default_container(&client, &ns, &pod, container.clone()).await?;
        let src_path = std::path::Path::new(src);
        if !src_path.exists() {
            bail!("error: {src}: no such file or directory");
        }
        let base = src_path
            .file_name()
            .ok_or_else(|| anyhow::anyhow!("error: invalid source path {src}"))?
            .to_string_lossy()
            .to_string();
        let parent = src_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_else(|| ".".into());
        let output = std::process::Command::new("tar")
            .args(["cf", "-", "-C", &parent, &base])
            .output()?;
        if !output.status.success() {
            bail!(
                "error: tar: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        let remote_dir = if remote_path.ends_with('/') {
            remote_path.trim_end_matches('/').to_string()
        } else {
            match remote_path.rsplit_once('/') {
                Some((p, _)) if !p.is_empty() => p.to_string(),
                Some(_) => "/".to_string(),
                None => ".".to_string(),
            }
        };
        // If dest is an explicit file path with a different name, rename
        // after extract; kubectl cp does the same via tar member naming.
        let dest_name = if remote_path.ends_with('/') {
            base.clone()
        } else {
            remote_path.rsplit('/').next().unwrap_or(&base).to_string()
        };
        let script = format!(
            "mkdir -p {dir} && tar xf - -C {dir}{rename}",
            dir = shell_quote(&remote_dir),
            rename = if dest_name != base {
                format!(
                    " && mv {}/{} {}/{}",
                    shell_quote(&remote_dir),
                    shell_quote(&base),
                    shell_quote(&remote_dir),
                    shell_quote(&dest_name)
                )
            } else {
                String::new()
            }
        );
        let command = vec!["sh".into(), "-c".into(), script];
        let (_, code, err) = exec_collect(
            &client,
            &ns,
            &pod,
            container.as_deref(),
            &command,
            output.stdout,
        )
        .await?;
        if code != 0 {
            bail!(
                "error: {}",
                if err.trim().is_empty() {
                    "remote tar extract failed".to_string()
                } else {
                    err.trim().to_string()
                }
            );
        }
        println!("copied {src} to {remote_path}");
    } else {
        bail!("error: one of source/destination must be pod:path");
    }
    Ok(())
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

async fn cmd_debug(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod or node."))?;
    let image = opts
        .flag("--image")
        .unwrap_or_else(|| "busybox:1.37".into());
    let command: Vec<String> = if !opts.after_dashdash.is_empty() {
        opts.after_dashdash.clone()
    } else {
        positional[1..].to_vec()
    };
    let command = if command.is_empty() {
        vec!["sh".into()]
    } else {
        command
    };
    if let Some(node) = target.strip_prefix("node/") {
        // Node debug pod like kubectl debug node/X.
        let name = format!("node-debugger-{}-{:x}", node, now_unix() % 0xffffff);
        let pod = json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": {"name": name, "namespace": "default"},
            "spec": {
                "hostNetwork": true, "hostPID": true, "hostIPC": true,
                "nodeName": node, "restartPolicy": "Never",
                "tolerations": [{"operator": "Exists"}],
                "containers": [{"name": "debugger", "image": image,
                    "command": command, "stdin": true, "tty": true,
                    "securityContext": {"privileged": true},
                    "volumeMounts": [{"name": "host-root", "mountPath": "/host"}]}],
                "volumes": [{"name": "host-root", "hostPath": {"path": "/"}}]
            }
        });
        let def = resolve_def(&client, "pods").await?;
        client.create(&def.gvr, Some("default"), pod).await?;
        println!("Creating debugging pod {name} with container debugger on node {node}.");
        println!("Attach with: kubectl-oxide attach {name} -n default -it");
        println!("Delete when done: kubectl-oxide delete pod {name} -n default");
        return Ok(());
    }
    // Ephemeral container on a pod.
    let (ns, pod_name) = resolve_pod(&client, opts, &target).await?;
    let patch = json!({"spec": {"ephemeralContainers": [{
        "name": format!("debugger-{}", now_unix() % 100000),
        "image": image, "command": command, "stdin": true, "tty": true
    }]}});
    let path = format!("/api/v1/namespaces/{ns}/pods/{pod_name}/ephemeralcontainers");
    client
        .patch_typed(
            &path,
            "application/strategic-merge-patch+json",
            serde_json::to_vec(&patch)?,
        )
        .await?;
    println!(
        "Targeting container \"debugger\". If you don't see a command prompt, try pressing enter."
    );
    Ok(())
}

async fn cmd_proxy(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let port: u16 = opts
        .flag("--port")
        .and_then(|v| v.parse().ok())
        .unwrap_or(8001);
    let address = opts.flag("--address").unwrap_or_else(|| "127.0.0.1".into());
    if address != "127.0.0.1" && address != "localhost" && address != "::1" {
        eprintln!(
            "WARNING: proxy on {address} exposes cluster credentials to the network without authentication"
        );
    }
    let listener = tokio::net::TcpListener::bind((address.as_str(), port)).await?;
    println!("Starting to serve on {address}:{port}");
    loop {
        let (mut socket, _) = listener.accept().await?;
        let client = client.clone();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = vec![0u8; 16384];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            // DNS-rebinding guard: only localhost Host headers, like
            // kubectl's default --accept-hosts.
            let header_block = request.split("\r\n\r\n").next().unwrap_or("");
            let hosts: Vec<String> = header_block
                .lines()
                .filter_map(|line| {
                    let lower = line.to_lowercase();
                    lower
                        .strip_prefix("host:")
                        .map(|host| host.trim().to_string())
                })
                .collect();
            let host_ok = hosts.len() == 1 && {
                let host = hosts[0].trim();
                let host = if let Some(rest) = host.strip_prefix('[') {
                    rest.split(']').next().unwrap_or("")
                } else {
                    host.split(':').next().unwrap_or("")
                };
                matches!(host, "127.0.0.1" | "localhost" | "::1")
            };
            let csrf = header_block.lines().any(|line| {
                let lower = line.to_lowercase();
                lower.starts_with("origin:")
                    || (lower.starts_with("sec-fetch-site:")
                        && !lower.contains("same-origin")
                        && !lower.contains("none"))
            });
            if csrf {
                let payload = "{\"error\": \"forbidden origin\"}";
                let response = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = socket.write_all(response.as_bytes()).await;
                return;
            }
            if !host_ok {
                let payload = "{\"error\": \"forbidden host\"}";
                let response = format!(
                    "HTTP/1.1 403 Forbidden\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = socket.write_all(response.as_bytes()).await;
                return;
            }
            let mut parts = request.split_whitespace();
            let method = parts.next().unwrap_or("GET").to_string();
            let path = parts.next().unwrap_or("/").to_string();
            if !path.starts_with('/') || path.starts_with("//") {
                let payload = "{\"error\": \"bad path\"}";
                let response = format!(
                    "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                );
                let _ = socket.write_all(response.as_bytes()).await;
                return;
            }
            let body = request
                .split_once("\r\n\r\n")
                .map(|(_, b)| b.to_string())
                .unwrap_or_default();
            let body_json = if body.is_empty() {
                None
            } else {
                serde_json::from_str(&body).ok()
            };
            match client.raw_request(&method, &path, body_json).await {
                Ok(value) => {
                    let payload = serde_json::to_string(&value).unwrap_or_default();
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
                Err(e) => {
                    let payload = serde_json::json!({"error": format!("{e}")}).to_string();
                    let response = format!(
                        "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                        payload.len(),
                        payload
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                }
            }
        });
    }
}

// ---- cluster / config commands ----

async fn cmd_cordon(opts: &GlobalOpts, cordon: bool) -> Result<()> {
    let client = connect(opts).await?;
    let def = resolve_def(&client, "nodes").await?;
    for name in positionals(&opts.rest) {
        let patched = client
            .merge_patch(
                &def.gvr,
                None,
                &name,
                json!({"spec": {"unschedulable": cordon}}),
            )
            .await?;
        result_line(
            &def,
            &patched,
            if cordon { "cordoned" } else { "uncordoned" },
            opts,
        );
    }
    Ok(())
}

async fn cmd_drain(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let node_def = resolve_def(&client, "nodes").await?;
    for node in positionals(&opts.rest) {
        client
            .merge_patch(
                &node_def.gvr,
                None,
                &node,
                json!({"spec": {"unschedulable": true}}),
            )
            .await?;
        println!("node/{node} cordoned");
        let mut evicted: Vec<(String, String)> = Vec::new();
        let pods = client
            .list_field_selector(
                &Gvr::new("", "v1", "pods"),
                None,
                &format!("spec.nodeName={node}"),
            )
            .await?;
        for pod in pods {
            let ns = obj_namespace(&pod).to_string();
            let name = obj_name(&pod).to_string();
            let owner_kind = pod
                .pointer("/metadata/ownerReferences/0/kind")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if owner_kind == "DaemonSet" && !opts.has("--ignore-daemonsets") {
                bail!(
                    "error: DaemonSet-managed Pods (use --ignore-daemonsets to ignore): {ns}/{name}"
                );
            }
            if owner_kind == "DaemonSet" {
                continue;
            }
            client.evict_pod(&ns, &name).await?;
            println!("evicting pod {ns}/{name}");
            evicted.push((ns, name));
        }
        // Wait for evicted pods to actually terminate.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
        for (ns, name) in &evicted {
            loop {
                match client
                    .get(&Gvr::new("", "v1", "pods"), Some(ns), name)
                    .await
                {
                    Err(_) => break,
                    Ok(pod)
                        if pod.pointer("/metadata/deletionTimestamp").is_some()
                            && pod.pointer("/status/phase").and_then(|v| v.as_str())
                                == Some("Succeeded") =>
                    {
                        break;
                    }
                    Ok(_) => {
                        if std::time::Instant::now() > deadline {
                            bail!("error: timed out waiting for pod {ns}/{name} to terminate");
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    }
                }
            }
            println!("pod/{name} evicted");
        }
        println!("node/{node} drained");
    }
    Ok(())
}

async fn cmd_taint(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let def = resolve_def(&client, "nodes").await?;
    let mut positional = positionals(&opts.rest);
    if positional.first().map(|s| s.as_str()) == Some("nodes")
        || positional.first().map(|s| s.as_str()) == Some("node")
    {
        positional.remove(0);
    }
    let (nodes, taints): (Vec<String>, Vec<String>) = positional
        .into_iter()
        .partition(|a| !a.contains('=') && !a.contains(':') && !a.ends_with('-'));
    for node in &nodes {
        let mut obj = client.get(&def.gvr, None, node).await?;
        let mut current: Vec<Value> = obj
            .pointer("/spec/taints")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        for taint in &taints {
            if let Some(stripped) = taint.strip_suffix('-') {
                // key- or key=value:effect- removal forms
                let key = stripped.split(['=', ':']).next().unwrap_or("");
                current.retain(|t| t.get("key").and_then(|v| v.as_str()) != Some(key));
            } else if let Some((kv, effect)) = taint.split_once(':') {
                let (key, value) = kv.split_once('=').unwrap_or((kv, ""));
                current.retain(|t| {
                    !(t.get("key").and_then(|v| v.as_str()) == Some(key)
                        && t.get("effect").and_then(|v| v.as_str()) == Some(effect))
                });
                current.push(json!({"key": key, "value": value, "effect": effect}));
            }
        }
        obj["spec"]["taints"] = json!(current);
        let replaced = client.replace(&def.gvr, None, node, obj).await?;
        result_line(&def, &replaced, "tainted", opts);
    }
    Ok(())
}

async fn cmd_certificate(opts: &GlobalOpts) -> Result<()> {
    let client = connect(opts).await?;
    let sub = opts.rest.first().cloned().unwrap_or_default();
    if sub != "approve" && sub != "deny" {
        bail!("error: certificate subcommands: approve, deny");
    }
    let def = resolve_def(&client, "certificatesigningrequests").await?;
    for name in positionals(opts.rest.get(1..).unwrap_or(&[])) {
        let mut csr = client.get(&def.gvr, None, &name).await?;
        let condition = json!({
            "type": if sub == "approve" { "Approved" } else { "Denied" },
            "status": "True",
            "reason": if sub == "approve" { "KubectlApprove" } else { "KubectlDeny" },
            "message": format!("This CSR was {} by kubectl-oxide", sub),
            "lastUpdateTime": chrono_now(),
        });
        csr["status"]["conditions"] = json!([condition]);
        let path =
            format!("/apis/certificates.k8s.io/v1/certificatesigningrequests/{name}/approval");
        let updated = client.raw_request("PUT", &path, Some(csr)).await?;
        result_line(&def, &updated, &format!("{sub}d"), opts);
    }
    Ok(())
}

async fn cmd_config(opts: &GlobalOpts) -> Result<()> {
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let paths = kubeconfig_paths(opts);
    let path = paths.first().cloned().unwrap_or_default();
    // Merge all KUBECONFIG files like kubectl (first definition wins).
    let mut config = json!({});
    let mut per_file: Vec<(String, Value)> = Vec::new();
    for file_path in &paths {
        let file_config = load_kubeconfig(file_path)?;
        if let Some(map) = file_config.as_object() {
            for (key, value) in map {
                if ["clusters", "contexts", "users"].contains(&key.as_str()) {
                    let existing = config
                        .as_object_mut()
                        .unwrap()
                        .entry(key.clone())
                        .or_insert_with(|| json!([]));
                    if let (Some(existing), Some(incoming)) =
                        (existing.as_array_mut(), value.as_array())
                    {
                        for entry in incoming {
                            let name = entry.get("name").and_then(|v| v.as_str());
                            if !existing
                                .iter()
                                .any(|e| e.get("name").and_then(|v| v.as_str()) == name)
                            {
                                existing.push(entry.clone());
                            }
                        }
                    }
                } else if config.get(key).is_none() {
                    config[key] = value.clone();
                }
            }
        }
        per_file.push((file_path.clone(), file_config));
    }
    // Mutations go to the file defining the entry, else the first file;
    // reload that file alone so merged entries aren't duplicated into it.
    let mutating = matches!(
        sub.as_str(),
        "use-context"
            | "set-context"
            | "delete-context"
            | "rename-context"
            | "set-cluster"
            | "set-credentials"
            | "unset"
    );
    let mut save_path = path.clone();
    if mutating && paths.len() > 1 {
        let section = match sub.as_str() {
            "set-cluster" => Some("clusters"),
            "set-credentials" => Some("users"),
            "use-context" | "set-context" | "delete-context" | "rename-context" => Some("contexts"),
            _ => None,
        };
        let entry_name = if sub == "set-context" && opts.has("--current") {
            config
                .get("current-context")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            opts.rest.get(1).cloned().unwrap_or_default()
        };
        if let Some(section) = section {
            for (file_path, file_config) in &per_file {
                let found = file_config
                    .get(section)
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .any(|e| e.get("name").and_then(|v| v.as_str()) == Some(&entry_name))
                    })
                    .unwrap_or(false);
                if found {
                    save_path = file_path.clone();
                    break;
                }
            }
        }
        // Keep merged current-context for --current resolution, but
        // don't write it into a file that didn't define it.
        let merged_current = config
            .get("current-context")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        config = load_kubeconfig(&save_path)?;
        if sub == "set-context"
            && opts.has("--current")
            && config.get("current-context").is_none()
            && let Some(current) = merged_current
        {
            config["current-context"] = Value::String(current);
        }
    }
    let save_config = |config: &Value| save_kubeconfig(&save_path, config);
    match sub.as_str() {
        "view" => {
            let mut view = config.clone();
            if opts.has("--minify") {
                let current = view
                    .get("current-context")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let ctx = view
                    .get("contexts")
                    .and_then(|v| v.as_array())
                    .and_then(|arr| {
                        arr.iter()
                            .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(&current))
                            .cloned()
                    });
                let cluster_name = ctx
                    .as_ref()
                    .and_then(|c| c.pointer("/context/cluster"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let user_name = ctx
                    .as_ref()
                    .and_then(|c| c.pointer("/context/user"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let pick = |view: &Value, section: &str, name: &str| -> Vec<Value> {
                    view.get(section)
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter(|e| e.get("name").and_then(|v| v.as_str()) == Some(name))
                                .cloned()
                                .collect()
                        })
                        .unwrap_or_default()
                };
                let mut minified = json!({
                    "apiVersion": "v1",
                    "kind": "Config",
                    "current-context": current,
                    "contexts": ctx.map(|c| vec![c]).unwrap_or_default(),
                    "clusters": pick(&view, "clusters", &cluster_name),
                    "users": pick(&view, "users", &user_name),
                });
                if let Some(prefs) = view.get("preferences") {
                    minified["preferences"] = prefs.clone();
                }
                view = minified;
            }
            if opts.has("--flatten") {
                fn flatten(value: &mut Value) {
                    match value {
                        Value::Object(map) => {
                            for (file_key, data_key) in [
                                ("certificate-authority", "certificate-authority-data"),
                                ("client-certificate", "client-certificate-data"),
                                ("client-key", "client-key-data"),
                            ] {
                                if let Some(file) = map
                                    .remove(file_key)
                                    .and_then(|v| v.as_str().map(|s| s.to_string()))
                                    && let Ok(bytes) = std::fs::read(&file)
                                {
                                    map.insert(
                                        data_key.into(),
                                        Value::String(base64_encode(&bytes)),
                                    );
                                }
                            }
                            for v in map.values_mut() {
                                flatten(v);
                            }
                        }
                        Value::Array(arr) => arr.iter_mut().for_each(flatten),
                        _ => {}
                    }
                }
                flatten(&mut view);
            }
            if !opts.has("--raw") {
                // Redact secrets like kubectl config view.
                fn redact(value: &mut Value) {
                    match value {
                        Value::Object(map) => {
                            for (k, v) in map.iter_mut() {
                                if k == "certificate-authority-data" {
                                    *v = Value::String("DATA+OMITTED".into());
                                } else if k == "exec"
                                    || k == "auth-provider"
                                    || [
                                        "token",
                                        "password",
                                        "client-key-data",
                                        "client-certificate-data",
                                        "id-token",
                                        "access-token",
                                        "refresh-token",
                                        "client-secret",
                                    ]
                                    .contains(&k.as_str())
                                {
                                    *v = Value::String("REDACTED".into());
                                } else {
                                    redact(v);
                                }
                            }
                        }
                        Value::Array(arr) => arr.iter_mut().for_each(redact),
                        _ => {}
                    }
                }
                redact(&mut view);
            }
            match opts.output.as_deref() {
                Some("json") => println!("{}", serde_json::to_string_pretty(&view)?),
                Some(o) if o.starts_with("jsonpath=") => {
                    let expr = o.trim_start_matches("jsonpath=");
                    print!("{}", jsonpath(expr, &view).join(" "));
                }
                Some(o) if o.starts_with("jsonpath-as-json=") => {
                    let expr = o.trim_start_matches("jsonpath-as-json=");
                    println!("{}", jsonpath(expr, &view).join(" "));
                }
                _ => print!("{}", serde_yaml_ng::to_string(&view)?),
            }
        }
        "current-context" => {
            println!(
                "{}",
                config
                    .get("current-context")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
        }
        "get-contexts" => {
            if opts.output.as_deref() == Some("name") {
                if let Some(ctxs) = config.get("contexts").and_then(|v| v.as_array()) {
                    for c in ctxs {
                        println!("{}", c.get("name").and_then(|v| v.as_str()).unwrap_or(""));
                    }
                }
            } else {
                let current = config
                    .get("current-context")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let rows: Vec<Vec<String>> = config
                    .get("contexts")
                    .and_then(|v| v.as_array())
                    .map(|ctxs| {
                        ctxs.iter()
                            .map(|c| {
                                let name = c.get("name").and_then(|v| v.as_str()).unwrap_or("");
                                vec![
                                    if name == current {
                                        "*".into()
                                    } else {
                                        "".into()
                                    },
                                    name.into(),
                                    c.pointer("/context/cluster")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .into(),
                                    c.pointer("/context/user")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .into(),
                                    c.pointer("/context/namespace")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .into(),
                                ]
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                print_table(
                    &[
                        "CURRENT".into(),
                        "NAME".into(),
                        "CLUSTER".into(),
                        "AUTHINFO".into(),
                        "NAMESPACE".into(),
                    ],
                    &rows,
                    opts.no_headers,
                );
            }
        }
        "use-context" => {
            let name = opts.rest.get(1).cloned().unwrap_or_default();
            config["current-context"] = Value::String(name.clone());
            save_config(&config)?;
            println!("Switched to context \"{name}\".");
        }
        "set-context" => {
            let name = if opts.has("--current") {
                config
                    .get("current-context")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string()
            } else {
                opts.rest
                    .get(1)
                    .filter(|s| !s.starts_with('-'))
                    .cloned()
                    .unwrap_or_default()
            };
            if name.is_empty() {
                bail!("error: you must specify a context name or --current");
            }
            let existed = config
                .get("contexts")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .any(|c| c.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
                })
                .unwrap_or(false);
            let contexts = config
                .as_object_mut()
                .ok_or_else(|| anyhow::anyhow!("error: kubeconfig is not a mapping"))?
                .entry("contexts")
                .or_insert_with(|| json!([]));
            if let Some(arr) = contexts.as_array_mut() {
                let existing = arr
                    .iter_mut()
                    .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(name.as_str()));
                let entry = match existing {
                    Some(e) => e,
                    None => {
                        arr.push(json!({"name": name, "context": {}}));
                        arr.last_mut().unwrap()
                    }
                };
                if let Some(cluster) = opts.flag("--cluster").or_else(|| opts.cluster.clone()) {
                    entry["context"]["cluster"] = Value::String(cluster);
                }
                if let Some(user) = opts.flag("--user").or_else(|| opts.user.clone()) {
                    entry["context"]["user"] = Value::String(user);
                }
                if let Some(ns) = opts.flag("--namespace").or_else(|| opts.namespace.clone()) {
                    entry["context"]["namespace"] = Value::String(ns);
                }
            }
            save_config(&config)?;
            println!(
                "Context \"{name}\" {}.",
                if existed { "modified" } else { "created" }
            );
        }
        "delete-context" => {
            let name = opts.rest.get(1).cloned().unwrap_or_default();
            if let Some(arr) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                arr.retain(|c| c.get("name").and_then(|v| v.as_str()) != Some(name.as_str()));
            }
            save_config(&config)?;
            println!("Deleted context {name} from {path}");
        }
        "rename-context" => {
            let (old, new) = (
                opts.rest.get(1).cloned().unwrap_or_default(),
                opts.rest.get(2).cloned().unwrap_or_default(),
            );
            if let Some(arr) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                for c in arr.iter_mut() {
                    if c.get("name").and_then(|v| v.as_str()) == Some(old.as_str()) {
                        c["name"] = Value::String(new.clone());
                    }
                }
            }
            if config.get("current-context").and_then(|v| v.as_str()) == Some(old.as_str()) {
                config["current-context"] = Value::String(new.clone());
            }
            save_config(&config)?;
            println!("Context \"{old}\" renamed to \"{new}\".");
        }
        "set-cluster" => {
            let name = opts.rest.get(1).cloned().unwrap_or_default();
            let clusters = config
                .as_object_mut()
                .ok_or_else(|| anyhow::anyhow!("error: kubeconfig is not a mapping"))?
                .entry("clusters")
                .or_insert_with(|| json!([]));
            if let Some(arr) = clusters.as_array_mut() {
                let existing = arr
                    .iter_mut()
                    .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(name.as_str()));
                let entry = match existing {
                    Some(e) => e,
                    None => {
                        arr.push(json!({"name": name, "cluster": {}}));
                        arr.last_mut().unwrap()
                    }
                };
                if let Some(server) = opts.flag("--server").or_else(|| opts.server.clone()) {
                    entry["cluster"]["server"] = Value::String(server);
                }
                if opts.insecure
                    || opts
                        .rest
                        .iter()
                        .any(|a| a == "--insecure-skip-tls-verify=true")
                {
                    entry["cluster"]["insecure-skip-tls-verify"] = json!(true);
                }
                if let Some(ca) = opts.flag("--certificate-authority") {
                    if opts.has("--embed-certs") {
                        entry["cluster"]["certificate-authority-data"] =
                            Value::String(base64_encode(&std::fs::read(&ca)?));
                    } else {
                        entry["cluster"]["certificate-authority"] = Value::String(ca);
                    }
                }
                if let Some(name) = opts.flag("--tls-server-name") {
                    entry["cluster"]["tls-server-name"] = Value::String(name);
                }
                if let Some(proxy) = opts.flag("--proxy-url") {
                    entry["cluster"]["proxy-url"] = Value::String(proxy);
                }
            }
            save_config(&config)?;
            println!("Cluster \"{name}\" set.");
        }
        "set-credentials" => {
            let name = opts.rest.get(1).cloned().unwrap_or_default();
            let users = config
                .as_object_mut()
                .ok_or_else(|| anyhow::anyhow!("error: kubeconfig is not a mapping"))?
                .entry("users")
                .or_insert_with(|| json!([]));
            if let Some(arr) = users.as_array_mut() {
                let existing = arr
                    .iter_mut()
                    .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(name.as_str()));
                let entry = match existing {
                    Some(e) => e,
                    None => {
                        arr.push(json!({"name": name, "user": {}}));
                        arr.last_mut().unwrap()
                    }
                };
                if let Some(token) = opts.flag("--token").or_else(|| opts.token.clone()) {
                    entry["user"]["token"] = Value::String(token);
                }
                if let Some(username) = opts.flag("--username") {
                    entry["user"]["username"] = Value::String(username);
                }
                if let Some(password) = opts.flag("--password") {
                    entry["user"]["password"] = Value::String(password);
                }
            }
            save_config(&config)?;
            println!("User \"{name}\" set.");
        }
        "unset" => {
            let key = opts.rest.get(1).cloned().unwrap_or_default();
            // current-context, contexts.NAME, clusters.NAME, users.NAME
            if key == "current-context" {
                if let Some(map) = config.as_object_mut() {
                    map.remove("current-context");
                }
            } else if let Some((section, name)) = key.split_once('.') {
                if let Some(arr) = config.get_mut(section).and_then(|v| v.as_array_mut()) {
                    arr.retain(|c| c.get("name").and_then(|v| v.as_str()) != Some(name));
                }
            }
            save_config(&config)?;
            println!("Property \"{key}\" unset.");
        }
        other => bail!("error: unknown config subcommand \"{other}\""),
    }
    Ok(())
}

const KUBECTL_COMMANDS: &[&str] = &[
    "get",
    "describe",
    "create",
    "apply",
    "delete",
    "edit",
    "patch",
    "replace",
    "scale",
    "rollout",
    "set",
    "expose",
    "run",
    "autoscale",
    "wait",
    "diff",
    "label",
    "annotate",
    "logs",
    "exec",
    "attach",
    "port-forward",
    "cp",
    "stern",
    "tree",
    "capacity",
    "ctx",
    "ns",
    "popeye",
    "conform",
    "kubecm",
    "alpha",
    "debug",
    "proxy",
    "top",
    "events",
    "explain",
    "api-resources",
    "api-versions",
    "cluster-info",
    "version",
    "auth",
    "cordon",
    "uncordon",
    "drain",
    "taint",
    "certificate",
    "config",
    "completion",
    "kustomize",
];

fn cmd_completion(opts: &GlobalOpts) -> Result<()> {
    let shell = opts.rest.first().map(|s| s.as_str()).unwrap_or("bash");
    let commands = KUBECTL_COMMANDS.join(" ");
    match shell {
        "bash" => println!(
            "_kubectl_oxide() {{\n  local cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n  COMPREPLY=( $(compgen -W \"{commands}\" -- \"$cur\") )\n}}\ncomplete -F _kubectl_oxide kubectl-oxide ko-ctl"
        ),
        "zsh" => println!(
            "#compdef kubectl-oxide ko-ctl\n_kubectl_oxide() {{\n  local -a commands\n  commands=({commands})\n  _describe 'command' commands\n}}\n_kubectl_oxide \"$@\""
        ),
        "fish" => {
            for cmd in KUBECTL_COMMANDS {
                println!("complete -c kubectl-oxide -c ko-ctl -n '__fish_use_subcommand' -a {cmd}");
            }
        }
        other => bail!("error: unknown shell \"{other}\" (bash|zsh|fish)"),
    }
    Ok(())
}

/// Minimal kustomize: resources, namePrefix/Suffix, commonLabels,
/// namespace, images. Full kustomize is tracked in KUBECTL_PARITY.md.
fn kustomize_build(dir: &std::path::Path) -> Result<Vec<Value>> {
    let root = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    let mut visited = std::collections::HashSet::new();
    kustomize_build_inner(dir, &root, &mut visited, 0)
}

fn kustomize_build_inner(
    dir: &std::path::Path,
    root: &std::path::Path,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
    depth: usize,
) -> Result<Vec<Value>> {
    if depth > 16 {
        bail!("error: kustomization nesting too deep (cycle?)");
    }
    let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canonical.clone()) {
        bail!("error: kustomization cycle at {}", dir.display());
    }
    // Load restrictor: files must stay under the root or under this
    // kustomization's own directory (a ../base's files live outside
    // the overlay root but inside the base). Directory references
    // (../base, ../components) are allowed like kubectl kustomize.
    let own_dir = canonical.clone();
    let check_contained = |path: &std::path::Path| -> Result<()> {
        let canon = path
            .canonicalize()
            .map_err(|e| anyhow::anyhow!("error: {}: {e}", path.display()))?;
        if !canon.starts_with(root) && !canon.starts_with(&own_dir) {
            bail!(
                "error: {} is outside the kustomization root {}",
                path.display(),
                root.display()
            );
        }
        Ok(())
    };
    let kust_path = ["kustomization.yaml", "kustomization.yml", "Kustomization"]
        .iter()
        .map(|n| dir.join(n))
        .find(|p| p.exists())
        .ok_or_else(|| anyhow::anyhow!("error: no kustomization file in {}", dir.display()))?;
    let kust: Value = serde_yaml_ng::from_str(&std::fs::read_to_string(kust_path)?)?;
    let mut docs = Vec::new();
    let mut component_annotations = serde_json::Map::new();
    let mut component_labels: Vec<Value> = Vec::new();
    // components: directories with kind: Component kustomizations;
    // their resources/patches merge into this build.
    if let Some(components) = kust.get("components").and_then(|v| v.as_array()) {
        for component in components {
            if let Some(rel) = component.as_str() {
                let path = dir.join(rel);
                // Component fields (commonAnnotations etc.) apply to
                // the whole build, not just component resources.
                if let Some(comp_kust) =
                    ["kustomization.yaml", "kustomization.yml", "Kustomization"]
                        .iter()
                        .map(|n| path.join(n))
                        .find(|p| p.exists())
                        .and_then(|p| std::fs::read_to_string(p).ok())
                        .and_then(|text| serde_yaml_ng::from_str::<Value>(&text).ok())
                {
                    if let Some(ann) = comp_kust
                        .get("commonAnnotations")
                        .and_then(|v| v.as_object())
                    {
                        for (k, v) in ann {
                            component_annotations.insert(k.clone(), v.clone());
                        }
                    }
                    if let Some(labels) = comp_kust.get("commonLabels").and_then(|v| v.as_object())
                    {
                        component_labels.push(json!({"pairs": labels, "includeSelectors": true}));
                    }
                    if let Some(labels) = comp_kust.get("labels").and_then(|v| v.as_array()) {
                        component_labels.extend(labels.iter().cloned());
                    }
                }
                docs.extend(kustomize_build_inner(&path, root, visited, depth + 1)?);
            }
        }
    }
    if let Some(resources) = kust.get("resources").and_then(|v| v.as_array()) {
        for resource in resources {
            let Some(rel) = resource.as_str() else {
                continue;
            };
            let path = dir.join(rel);
            if path.is_dir() {
                docs.extend(kustomize_build_inner(&path, root, visited, depth + 1)?);
            } else {
                check_contained(&path)?;
                let text = std::fs::read_to_string(&path)?;
                for doc in serde_yaml_ng::Deserializer::from_str(&text) {
                    let value = Value::deserialize(doc)?;
                    if !value.is_null() {
                        docs.push(value);
                    }
                }
            }
        }
    }
    let prefix = kust
        .get("namePrefix")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let suffix = kust
        .get("nameSuffix")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let namespace = kust.get("namespace").and_then(|v| v.as_str());
    let common_labels = kust.get("commonLabels").and_then(|v| v.as_object());
    let images = kust.get("images").and_then(|v| v.as_array());
    for doc in &mut docs {
        if let Some(name) = doc
            .pointer("/metadata/name")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
        {
            doc["metadata"]["name"] = Value::String(format!("{prefix}{name}{suffix}"));
        }
        if let Some(ns) = namespace {
            doc["metadata"]["namespace"] = Value::String(ns.into());
        }
        if let Some(labels) = common_labels {
            for (k, v) in labels {
                doc["metadata"]["labels"][k] = v.clone();
                if doc.pointer("/spec/template/metadata").is_some() {
                    doc["spec"]["template"]["metadata"]["labels"][k] = v.clone();
                }
                if doc.pointer("/spec/selector/matchLabels").is_some() {
                    doc["spec"]["selector"]["matchLabels"][k] = v.clone();
                }
            }
        }
        // Modern labels: [{pairs, includeSelectors, includeTemplates}]
        let mut label_sets: Vec<Value> = component_labels.clone();
        if let Some(labels) = kust.get("labels").and_then(|v| v.as_array()) {
            label_sets.extend(labels.iter().cloned());
        }
        for label_set in &label_sets {
            let include_selectors = label_set
                .get("includeSelectors")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let include_templates = label_set
                .get("includeTemplates")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            if let Some(pairs) = label_set.get("pairs").and_then(|v| v.as_object()) {
                for (k, v) in pairs {
                    doc["metadata"]["labels"][k] = v.clone();
                    if include_templates && doc.pointer("/spec/template/metadata").is_some() {
                        doc["spec"]["template"]["metadata"]["labels"][k] = v.clone();
                    }
                    if include_selectors && doc.pointer("/spec/selector/matchLabels").is_some() {
                        doc["spec"]["selector"]["matchLabels"][k] = v.clone();
                    }
                    if include_selectors
                        && doc.pointer("/spec/selector").is_some()
                        && doc.get("kind").and_then(|v| v.as_str()) == Some("Service")
                    {
                        doc["spec"]["selector"][k] = v.clone();
                    }
                }
            }
        }
        if let Some(images) = images {
            fn rewrite_images(value: &mut Value, images: &[Value]) {
                match value {
                    Value::Object(map) => {
                        if let Some(image) = map
                            .get("image")
                            .and_then(|v| v.as_str())
                            .map(|s| s.to_string())
                        {
                            for img in images {
                                let name = img.get("name").and_then(|v| v.as_str()).unwrap_or("");
                                // name may itself carry a tag/digest to match.
                                let base = name
                                    .split('@')
                                    .next()
                                    .unwrap_or(name)
                                    .rsplit_once(':')
                                    .filter(|(_, tail)| !tail.contains('/'))
                                    .map(|(head, _)| head)
                                    .unwrap_or(name.split('@').next().unwrap_or(name));
                                if image == name
                                    || image == base
                                    || image.starts_with(&format!("{base}:"))
                                    || image.starts_with(&format!("{base}@"))
                                {
                                    let new_name =
                                        img.get("newName").and_then(|v| v.as_str()).unwrap_or(base);
                                    let new_tag = img.get("newTag").and_then(|v| v.as_str());
                                    let digest = img.get("digest").and_then(|v| v.as_str());
                                    map.insert(
                                        "image".into(),
                                        Value::String(match (digest, new_tag) {
                                            (Some(digest), _) => {
                                                format!("{new_name}@{digest}")
                                            }
                                            (None, Some(tag)) => format!("{new_name}:{tag}"),
                                            (None, None) => new_name.into(),
                                        }),
                                    );
                                }
                            }
                        }
                        for v in map.values_mut() {
                            rewrite_images(v, images);
                        }
                    }
                    Value::Array(arr) => arr.iter_mut().for_each(|v| rewrite_images(v, images)),
                    _ => {}
                }
            }
            rewrite_images(doc, images);
        }
    }
    let mut generated_names: Vec<(String, String)> = Vec::new();
    // configMapGenerator / secretGenerator
    for (field, kind) in [
        ("configMapGenerator", "ConfigMap"),
        ("secretGenerator", "Secret"),
    ] {
        if let Some(generators) = kust.get(field).and_then(|v| v.as_array()) {
            for generator in generators {
                let name = generator.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let mut data = serde_json::Map::new();
                if let Some(literals) = generator.get("literals").and_then(|v| v.as_array()) {
                    for lit in literals {
                        if let Some((k, v)) = lit.as_str().and_then(|s| s.split_once('=')) {
                            data.insert(k.into(), Value::String(v.into()));
                        }
                    }
                }
                if let Some(files) = generator.get("files").and_then(|v| v.as_array()) {
                    for file in files {
                        if let Some(file) = file.as_str() {
                            let (key, path) = match file.split_once('=') {
                                Some((k, p)) => (k.to_string(), p.to_string()),
                                None => (file.to_string(), file.to_string()),
                            };
                            check_contained(&dir.join(&path))?;
                            let content =
                                std::fs::read_to_string(dir.join(&path)).unwrap_or_default();
                            data.insert(key, Value::String(content));
                        }
                    }
                }
                if let Some(envs) = generator.get("envs").and_then(|v| v.as_array()) {
                    for env_file in envs {
                        if let Some(env_file) = env_file.as_str()
                            && check_contained(&dir.join(env_file)).is_ok()
                            && let Ok(content) = std::fs::read_to_string(dir.join(env_file))
                        {
                            for line in content.lines() {
                                if let Some((k, v)) = line.split_once('=') {
                                    data.insert(k.trim().into(), Value::String(v.trim().into()));
                                }
                            }
                        }
                    }
                }
                // Kustomize hash suffix: SHA-256 of the JSON encoding
                // {"data":{...},"kind":K,"name":""[,"type":T]} (secret
                // data base64-encoded), hex transcoded 0->g 1->h 3->k
                // a->m e->t, first 10 chars. Verified against
                // kubectl kustomize output in issue #13.
                let secret_type = generator
                    .get("type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Opaque")
                    .to_string();
                let encoded: serde_json::Map<String, Value> = data
                    .iter()
                    .map(|(k, v)| {
                        (
                            k.clone(),
                            Value::String(base64_encode(v.as_str().unwrap_or("").as_bytes())),
                        )
                    })
                    .collect();
                let disable_hash = generator
                    .pointer("/options/disableNameSuffixHash")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                    || kust
                        .pointer("/generatorOptions/disableNameSuffixHash")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                let final_name = if disable_hash {
                    format!("{prefix}{name}{suffix}")
                } else {
                    let mut sorted_data = serde_json::Map::new();
                    let source = if kind == "Secret" { &encoded } else { &data };
                    let mut keys: Vec<&String> = source.keys().collect();
                    keys.sort();
                    for key in keys {
                        sorted_data.insert(key.clone(), source[key].clone());
                    }
                    let mut hash_obj = serde_json::Map::new();
                    hash_obj.insert("data".into(), Value::Object(sorted_data));
                    hash_obj.insert("kind".into(), json!(kind));
                    hash_obj.insert("name".into(), json!(""));
                    if kind == "Secret" {
                        hash_obj.insert("type".into(), json!(secret_type));
                    }
                    let hash_input =
                        serde_json::to_string(&Value::Object(hash_obj)).unwrap_or_default();
                    let hex = sha256_hex(hash_input.as_bytes());
                    let suffix_hash: String = hex
                        .chars()
                        .take(10)
                        .map(|c| match c {
                            '0' => 'g',
                            '1' => 'h',
                            '3' => 'k',
                            'a' => 'm',
                            'e' => 't',
                            other => other,
                        })
                        .collect();
                    format!("{prefix}{name}{suffix}-{suffix_hash}")
                };
                let mut obj = json!({
                    "apiVersion": "v1", "kind": kind,
                    "metadata": {"name": final_name},
                });
                if let Some(ns) = namespace {
                    obj["metadata"]["namespace"] = Value::String(ns.into());
                }
                if kind == "Secret" {
                    obj["type"] = json!(secret_type);
                    obj["data"] = Value::Object(encoded);
                } else {
                    obj["data"] = Value::Object(data);
                }
                generated_names.push((name.to_string(), final_name.clone()));
                docs.push(obj);
            }
        }
    }
    // Rewrite references to generated configs (envFrom, volumes).
    if !generated_names.is_empty() {
        fn rewrite_refs(value: &mut Value, mapping: &[(String, String)]) {
            match value {
                Value::Object(map) => {
                    for key in ["name", "configMap", "secretName"] {
                        if let Some(Value::String(current)) = map.get_mut(key) {
                            for (old, new) in mapping {
                                if current == old {
                                    *current = new.clone();
                                }
                            }
                        }
                    }
                    for v in map.values_mut() {
                        rewrite_refs(v, mapping);
                    }
                }
                Value::Array(arr) => arr.iter_mut().for_each(|v| rewrite_refs(v, mapping)),
                _ => {}
            }
        }
        for doc in &mut docs {
            // Don't rewrite the generated objects' own names twice:
            // they already carry the final name.
            let is_generated = generated_names
                .iter()
                .any(|(_, new)| obj_name(doc) == new.as_str());
            if !is_generated {
                rewrite_refs(doc, &generated_names);
            }
        }
    }
    // replacements: source field -> target fields
    if let Some(replacements) = kust.get("replacements").and_then(|v| v.as_array()) {
        for replacement in replacements {
            let source = replacement.get("source");
            let source_value = source.and_then(|src| {
                let kind = src.get("kind").and_then(|v| v.as_str());
                let name = src.get("name").and_then(|v| v.as_str());
                let field = src
                    .get("fieldPath")
                    .and_then(|v| v.as_str())
                    .unwrap_or("metadata.name");
                if let Some(value) = src.get("value") {
                    return Some(value.clone());
                }
                docs.iter()
                    .find(|doc| {
                        kind.map(|k| doc.get("kind").and_then(|v| v.as_str()) == Some(k))
                            .unwrap_or(true)
                            && name.map(|n| obj_name(doc).contains(n)).unwrap_or(true)
                    })
                    .and_then(|doc| {
                        let pointer = format!("/{}", field.replace('.', "/"));
                        doc.pointer(&pointer).cloned()
                    })
            });
            if let (Some(value), Some(targets)) = (
                source_value,
                replacement.get("targets").and_then(|v| v.as_array()),
            ) {
                for target in targets {
                    let select = target.get("select");
                    let kind = select.and_then(|s| s.get("kind")).and_then(|v| v.as_str());
                    let field_paths: Vec<String> = target
                        .get("fieldPaths")
                        .and_then(|v| v.as_array())
                        .map(|paths| {
                            paths
                                .iter()
                                .filter_map(|p| p.as_str().map(|s| s.to_string()))
                                .collect()
                        })
                        .unwrap_or_else(|| vec!["metadata.name".into()]);
                    for doc in &mut docs {
                        if kind
                            .map(|k| doc.get("kind").and_then(|v| v.as_str()) == Some(k))
                            .unwrap_or(true)
                        {
                            for field in &field_paths {
                                if field.trim().is_empty() {
                                    continue;
                                }
                                let segments: Vec<&str> = field.split('.').collect();
                                let mut current: &mut Value = doc;
                                for segment in &segments[..segments.len() - 1] {
                                    current = &mut current[segment.to_string()];
                                }
                                current[segments[segments.len() - 1].to_string()] = value.clone();
                            }
                        }
                    }
                }
            }
        }
    }
    // commonAnnotations (own + components), incl. pod template.
    {
        let mut annotations = component_annotations.clone();
        if let Some(own) = kust.get("commonAnnotations").and_then(|v| v.as_object()) {
            for (k, v) in own {
                annotations.insert(k.clone(), v.clone());
            }
        }
        if !annotations.is_empty() {
            for doc in &mut docs {
                for (k, v) in &annotations {
                    doc["metadata"]["annotations"][k] = v.clone();
                    if doc.pointer("/spec/template/metadata").is_some() {
                        doc["spec"]["template"]["metadata"]["annotations"][k] = v.clone();
                    }
                }
            }
        }
    }
    // patches: strategic merge (patch file or inline) and JSON6902
    let mut patch_specs: Vec<Value> = Vec::new();
    if let Some(patches) = kust.get("patches").and_then(|v| v.as_array()) {
        patch_specs.extend(patches.iter().cloned());
    }
    if let Some(patches) = kust.get("patchesStrategicMerge").and_then(|v| v.as_array()) {
        for patch in patches {
            patch_specs.push(json!({"path": patch}));
        }
    }
    for spec in &patch_specs {
        let patch_text = if let Some(path) = spec.get("path").and_then(|v| v.as_str()) {
            check_contained(&dir.join(path))?;
            std::fs::read_to_string(dir.join(path))?
        } else {
            spec.get("patch")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let target = spec.get("target");
        let matches = |doc: &Value| -> bool {
            let Some(target) = target else {
                // No target: patch doc itself names kind/name.
                return true;
            };
            let kind_ok = target
                .get("kind")
                .and_then(|v| v.as_str())
                .map(|k| doc.get("kind").and_then(|v| v.as_str()) == Some(k))
                .unwrap_or(true);
            let name_ok = target
                .get("name")
                .and_then(|v| v.as_str())
                .map(|n| {
                    obj_name(doc) == n || obj_name(doc).ends_with(n) || obj_name(doc).contains(n)
                })
                .unwrap_or(true);
            kind_ok && name_ok
        };
        // JSON6902 patch is a list of ops.
        if let Ok(ops) = serde_yaml_ng::from_str::<Value>(&patch_text)
            && ops.is_array()
        {
            for doc in &mut docs {
                if matches(doc) {
                    apply_json6902(doc, &ops);
                }
            }
            continue;
        }
        if let Ok(patch_doc) = serde_yaml_ng::from_str::<Value>(&patch_text) {
            for doc in &mut docs {
                let patch_kind = patch_doc.get("kind").and_then(|v| v.as_str());
                let patch_name = patch_doc.pointer("/metadata/name").and_then(|v| v.as_str());
                let identity_ok = target.is_some()
                    || (doc.get("kind").and_then(|v| v.as_str()) == patch_kind
                        && patch_name
                            .map(|n| obj_name(doc).contains(n))
                            .unwrap_or(true));
                if matches(doc) && identity_ok {
                    strategic_merge(doc, &patch_doc);
                }
            }
        }
    }
    visited.remove(&canonical);
    Ok(docs)
}

/// Strategic-merge style deep merge: objects merge, named lists
/// merge by name, $patch: delete removes.
pub fn strategic_merge(base: &mut Value, patch: &Value) {
    match (base, patch) {
        (Value::Object(base_map), Value::Object(patch_map)) => {
            for (key, patch_val) in patch_map {
                if key == "$patch" {
                    continue;
                }
                if patch_val.get("$patch").and_then(|v| v.as_str()) == Some("delete") {
                    base_map.remove(key);
                    continue;
                }
                match base_map.get_mut(key) {
                    Some(existing) => strategic_merge(existing, patch_val),
                    None => {
                        base_map.insert(key.clone(), patch_val.clone());
                    }
                }
            }
        }
        (Value::Array(base_arr), Value::Array(patch_arr)) => {
            let named = patch_arr
                .iter()
                .all(|v| v.get("name").and_then(|n| n.as_str()).is_some());
            if named && !patch_arr.is_empty() {
                for patch_item in patch_arr {
                    let name = patch_item
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("");
                    if patch_item.get("$patch").and_then(|v| v.as_str()) == Some("delete") {
                        base_arr.retain(|v| v.get("name").and_then(|n| n.as_str()) != Some(name));
                        continue;
                    }
                    match base_arr
                        .iter_mut()
                        .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(name))
                    {
                        Some(existing) => strategic_merge(existing, patch_item),
                        None => base_arr.push(patch_item.clone()),
                    }
                }
            } else {
                *base_arr = patch_arr.clone();
            }
        }
        (base, patch) => *base = patch.clone(),
    }
}

/// JSON6902 ops: add/replace/remove on JSON pointers.
pub fn apply_json6902(doc: &mut Value, ops: &Value) {
    let Some(ops) = ops.as_array() else { return };
    for op in ops {
        let kind = op.get("op").and_then(|v| v.as_str()).unwrap_or("");
        let path = op.get("path").and_then(|v| v.as_str()).unwrap_or("");
        let value = op.get("value").cloned().unwrap_or(Value::Null);
        if !matches!(kind, "add" | "replace" | "remove") {
            continue;
        }
        let segments_owned: Vec<String> = path
            .split('/')
            .filter(|s| !s.is_empty())
            .map(|s| s.replace("~1", "/").replace("~0", "~"))
            .collect();
        let segments: Vec<&str> = segments_owned.iter().map(|s| s.as_str()).collect();
        if segments.is_empty() {
            continue;
        }
        if segments
            .iter()
            .any(|s| s.parse::<usize>().map(|i| i > 10_000).unwrap_or(false))
        {
            continue;
        }
        let (last, parents) = segments.split_last().unwrap();
        let mut current: &mut Value = doc;
        for segment in parents {
            current = match current {
                Value::Object(map) => map.entry(segment.to_string()).or_insert_with(|| json!({})),
                Value::Array(arr) => {
                    let idx: usize = segment.parse().unwrap_or(0);
                    if idx >= arr.len() {
                        arr.resize(idx + 1, Value::Null);
                    }
                    &mut arr[idx]
                }
                _ => break,
            };
        }
        match current {
            Value::Object(map) => {
                if kind == "remove" {
                    map.remove(*last);
                } else {
                    map.insert(last.to_string(), value);
                }
            }
            Value::Array(arr) => {
                if *last == "-" {
                    arr.push(value);
                } else if let Ok(idx) = last.parse::<usize>() {
                    if kind == "remove" && idx < arr.len() {
                        arr.remove(idx);
                    } else if kind == "add" && idx <= arr.len() {
                        arr.insert(idx, value);
                    } else if idx < arr.len() {
                        arr[idx] = value;
                    }
                }
            }
            _ => {}
        }
    }
}

async fn cmd_kustomize(opts: &GlobalOpts) -> Result<()> {
    let dir = opts.rest.first().cloned().unwrap_or_else(|| ".".into());
    let docs = kustomize_build(std::path::Path::new(&dir))?;
    for (i, doc) in docs.iter().enumerate() {
        if i > 0 {
            println!("---");
        }
        print!("{}", serde_yaml_ng::to_string(doc)?);
    }
    Ok(())
}

/// Minimal go-template: {{.field.path}}, {{range .items}}...{{end}},
/// {{printf "%s-%d" .metadata.name .spec.replicas}}, {{"\n"}}
pub fn go_template(template: &str, value: &Value) -> String {
    fn lookup(path: &str, value: &Value) -> String {
        let path = path.trim().trim_start_matches('.');
        if path.is_empty() {
            return value.to_string();
        }
        let mut current = value.clone();
        for part in path.split('.') {
            current = current.get(part).cloned().unwrap_or(Value::Null);
        }
        match current {
            Value::String(s) => s,
            Value::Null => "<no value>".into(),
            other => other.to_string(),
        }
    }
    let mut out = String::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let Some(end) = rest[start..].find("}}") else {
            break;
        };
        let expr = rest[start + 2..start + end].trim();
        rest = &rest[start + end + 2..];
        if let Some(range_path) = expr.strip_prefix("range ") {
            // Find matching {{end}} (no nesting support beyond one level
            // of inner templates without range).
            if let Some(end_pos) = rest.find("{{end}}") {
                let body = &rest[..end_pos];
                let items = {
                    let path = range_path.trim().trim_start_matches('.');
                    let mut current = value.clone();
                    for part in path.split('.').filter(|s| !s.is_empty()) {
                        current = current.get(part).cloned().unwrap_or(Value::Null);
                    }
                    current.as_array().cloned().unwrap_or_default()
                };
                for item in &items {
                    out.push_str(&go_template(body, item));
                }
                rest = &rest[end_pos + "{{end}}".len()..];
            }
        } else if let Some(printf) = expr.strip_prefix("printf ") {
            // printf "%s %d" .a .b
            let mut parts = printf.splitn(2, ' ');
            let format = parts.next().unwrap_or("").trim_matches('"');
            let args: Vec<String> = parts
                .next()
                .unwrap_or("")
                .split_whitespace()
                .map(|a| lookup(a, value))
                .collect();
            let mut rendered = String::new();
            let mut arg_iter = args.iter();
            let mut chars = format.chars().peekable();
            while let Some(c) = chars.next() {
                if c == '%' {
                    match chars.next() {
                        Some('s') | Some('d') | Some('v') => {
                            rendered.push_str(arg_iter.next().map(|s| s.as_str()).unwrap_or(""))
                        }
                        Some('%') => rendered.push('%'),
                        Some('n') => rendered.push('\n'),
                        _ => {}
                    }
                } else if c == '\\' && chars.peek() == Some(&'n') {
                    chars.next();
                    rendered.push('\n');
                } else {
                    rendered.push(c);
                }
            }
            out.push_str(&rendered);
        } else if expr.starts_with('"') {
            out.push_str(expr.trim_matches('"').replace("\\n", "\n").as_str());
        } else if let Some((func, arg)) = expr.split_once(' ') {
            let arg = arg.trim();
            let rendered = match func {
                "index" => {
                    // {{index .metadata.annotations "note"}} / {{index .items 0}}
                    let mut split = arg.rsplitn(2, ' ');
                    let key = split.next().unwrap_or("").trim();
                    let path = split.next().unwrap_or("").trim();
                    let mut current = value.clone();
                    for part in path
                        .trim_start_matches('.')
                        .split('.')
                        .filter(|s| !s.is_empty())
                    {
                        current = current.get(part).cloned().unwrap_or(Value::Null);
                    }
                    let found = if let Ok(idx) = key.parse::<usize>() {
                        current.as_array().and_then(|a| a.get(idx)).cloned()
                    } else {
                        current
                            .get(key.trim_matches('"').trim_matches('\''))
                            .cloned()
                    };
                    match found {
                        Some(Value::String(s)) => s,
                        Some(other) => other.to_string(),
                        None => "<no value>".into(),
                    }
                }
                "upper" => lookup(arg, value).to_uppercase(),
                "lower" => lookup(arg, value).to_lowercase(),
                "trim" => lookup(arg, value).trim().to_string(),
                "len" => {
                    let path = arg.trim_start_matches('.');
                    let mut current = value.clone();
                    for part in path.split('.').filter(|s| !s.is_empty()) {
                        current = current.get(part).cloned().unwrap_or(Value::Null);
                    }
                    match current {
                        Value::Array(arr) => arr.len().to_string(),
                        Value::String(s) => s.len().to_string(),
                        Value::Object(map) => map.len().to_string(),
                        _ => "0".into(),
                    }
                }
                "default" => {
                    let mut parts = arg.splitn(2, ' ');
                    let fallback = parts.next().unwrap_or("").trim_matches('"');
                    let field = parts.next().unwrap_or("");
                    let found = lookup(field, value);
                    if found.is_empty() || found == "<no value>" {
                        fallback.to_string()
                    } else {
                        found
                    }
                }
                _ => lookup(expr, value),
            };
            out.push_str(&rendered);
        } else {
            out.push_str(&lookup(expr, value));
        }
    }
    out.push_str(rest);
    out
}

async fn cmd_create_workload(opts: &GlobalOpts, kind: &str) -> Result<()> {
    let client = connect(opts).await?;
    // create svc clusterip|nodeport|loadbalancer|externalname NAME
    let (svc_subtype, name_idx) = if matches!(kind, "service" | "svc")
        && matches!(
            opts.rest.get(1).map(|s| s.to_lowercase()).as_deref(),
            Some("clusterip" | "nodeport" | "loadbalancer" | "externalname")
        ) {
        (opts.rest[1].to_lowercase(), 2)
    } else {
        (String::new(), 1)
    };
    let name = opts.rest.get(name_idx).cloned().unwrap_or_default();
    let image = opts.flag("--image").unwrap_or_else(|| "nginx".into());
    let replicas: i64 = opts
        .flag("--replicas")
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let port_flag: Option<i64> = opts.flag("--port").and_then(|v| v.parse().ok());
    let port: i64 = port_flag.unwrap_or(80);
    let schedule = opts
        .flag("--schedule")
        .unwrap_or_else(|| "*/1 * * * *".into());
    let mut container = json!({"name": name, "image": image});
    if let Some(port) = port_flag
        && matches!(kind, "deployment" | "deploy" | "job" | "cronjob" | "cj")
    {
        container["ports"] = json!([{"containerPort": port}]);
    }
    if matches!(kind, "job" | "cronjob" | "cj") && !opts.after_dashdash.is_empty() {
        container["command"] = json!(opts.after_dashdash);
    }
    let (resource, obj) = match kind {
        "deployment" | "deploy" => (
            "deployments",
            json!({
                "apiVersion": "apps/v1", "kind": "Deployment",
                "metadata": {"name": name, "labels": {"app": name}},
                "spec": {"replicas": replicas,
                         "selector": {"matchLabels": {"app": name}},
                         "template": {"metadata": {"labels": {"app": name}},
                                      "spec": {"containers": [container]}}}
            }),
        ),
        "job" => (
            "jobs",
            json!({
                "apiVersion": "batch/v1", "kind": "Job",
                "metadata": {"name": name},
                "spec": {"template": {"spec": {"containers": [container], "restartPolicy": "Never"}}}
            }),
        ),
        "cronjob" | "cj" => (
            "cronjobs",
            json!({
                "apiVersion": "batch/v1", "kind": "CronJob",
                "metadata": {"name": name},
                "spec": {"schedule": schedule,
                         "jobTemplate": {"spec": {"template": {"spec": {
                             "containers": [container], "restartPolicy": "OnFailure"}}}}}
            }),
        ),
        _ => {
            let mut ports: Vec<Value> = Vec::new();
            for tcp in opts.flag_all("--tcp") {
                let (p, target) = match tcp.split_once(':') {
                    Some((p, target)) => (
                        p.parse::<i64>().unwrap_or(80),
                        target.parse::<i64>().unwrap_or(80),
                    ),
                    None => {
                        let p = tcp.parse::<i64>().unwrap_or(80);
                        (p, p)
                    }
                };
                ports.push(json!({"port": p, "targetPort": target, "protocol": "TCP"}));
            }
            if ports.is_empty() {
                ports.push(json!({"port": port, "targetPort": port}));
            }
            let svc_type = match svc_subtype.as_str() {
                "nodeport" => "NodePort",
                "loadbalancer" => "LoadBalancer",
                "externalname" => "ExternalName",
                _ => "ClusterIP",
            };
            let mut spec = json!({"type": svc_type, "selector": {"app": name}, "ports": ports});
            if svc_subtype == "externalname" {
                spec["externalName"] = json!(opts.flag("--external-name").unwrap_or_default());
                if let Some(map) = spec.as_object_mut() {
                    map.remove("selector");
                }
            }
            if let Some(cluster_ip) = opts.flag("--clusterip") {
                spec["clusterIP"] = json!(cluster_ip);
            }
            (
                "services",
                json!({
                    "apiVersion": "v1", "kind": "Service",
                    "metadata": {"name": name, "labels": {"app": name}},
                    "spec": spec
                }),
            )
        }
    };
    let def = resolve_def(&client, resource).await?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let created = create_maybe_dry(opts, &client, &def, ns.as_deref(), obj).await?;
    result_line(
        &def,
        &created,
        if opts.dry_run.is_some() {
            "created (dry run)"
        } else {
            "created"
        },
        opts,
    );
    Ok(())
}
/// Client-side apply three-way merge patch, kubectl style:
/// original = last-applied annotation, modified = new manifest,
/// current = live object. Fields removed from the manifest since
/// last apply are deleted; everything else in modified wins.
pub fn three_way_patch(original: &Value, modified: &Value, current: &Value) -> Value {
    match (original, modified, current) {
        (Value::Object(orig), Value::Object(modi), Value::Object(curr)) => {
            let mut patch = serde_json::Map::new();
            for (key, modi_val) in modi {
                let orig_val = orig.get(key).cloned().unwrap_or(Value::Null);
                let curr_val = curr.get(key).cloned().unwrap_or(Value::Null);
                if *modi_val != curr_val {
                    patch.insert(key.clone(), three_way_patch(&orig_val, modi_val, &curr_val));
                }
            }
            for key in orig.keys() {
                if !modi.contains_key(key) && curr.contains_key(key) {
                    patch.insert(key.clone(), Value::Null);
                }
            }
            Value::Object(patch)
        }
        (Value::Array(orig), Value::Array(modi), Value::Array(curr)) => {
            // Lists of named maps (containers, env, ports) merge by name;
            // other lists replace wholesale when changed.
            let named = |arr: &[Value]| {
                arr.iter()
                    .all(|v| v.get("name").and_then(|n| n.as_str()).is_some())
            };
            if named(modi) && named(curr) && !modi.is_empty() {
                let mut result: Vec<Value> = Vec::new();
                for modi_item in modi {
                    let name = modi_item.get("name").and_then(|n| n.as_str()).unwrap_or("");
                    let orig_item = orig
                        .iter()
                        .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(name))
                        .cloned()
                        .unwrap_or(Value::Null);
                    let curr_item = curr
                        .iter()
                        .find(|v| v.get("name").and_then(|n| n.as_str()) == Some(name))
                        .cloned()
                        .unwrap_or(Value::Null);
                    // Start from current, apply three-way changes.
                    let mut merged = curr_item.clone();
                    if let (Value::Object(merged_map), Value::Object(patch_map)) = (
                        &mut merged,
                        three_way_patch(&orig_item, modi_item, &curr_item),
                    ) {
                        for (k, v) in patch_map {
                            if v.is_null() {
                                merged_map.remove(&k);
                            } else {
                                merged_map.insert(k, v);
                            }
                        }
                    } else if merged.is_null() {
                        merged = modi_item.clone();
                    }
                    result.push(merged);
                }
                // Items only in current and not in original stay
                // (added by someone else); items in original but
                // removed from modified are dropped.
                for curr_item in curr {
                    let name = curr_item.get("name").and_then(|n| n.as_str()).unwrap_or("");
                    let in_modi = modi
                        .iter()
                        .any(|v| v.get("name").and_then(|n| n.as_str()) == Some(name));
                    let in_orig = orig
                        .iter()
                        .any(|v| v.get("name").and_then(|n| n.as_str()) == Some(name));
                    if !in_modi && !in_orig {
                        result.push(curr_item.clone());
                    }
                }
                Value::Array(result)
            } else {
                modified.clone()
            }
        }
        _ => modified.clone(),
    }
}

fn kv_lines(pairs: &[(String, String)], width: usize) -> Vec<String> {
    pairs
        .iter()
        .map(|(k, v)| format!("{:<width$}{v}", format!("{k}:"), width = width))
        .collect()
}

fn labels_kv(obj: &Value, ptr: &str) -> String {
    match obj.pointer(ptr).and_then(|v| v.as_object()) {
        Some(map) if !map.is_empty() => map
            .iter()
            .map(|(k, v)| format!("{k}={}", v.as_str().unwrap_or("")))
            .collect::<Vec<_>>()
            .join(","),
        _ => "<none>".into(),
    }
}

fn annotations_kv(obj: &Value) -> String {
    match obj
        .pointer("/metadata/annotations")
        .and_then(|v| v.as_object())
    {
        Some(map) if !map.is_empty() => {
            let rendered: Vec<String> = map
                .iter()
                .filter(|(k, _)| *k != "kubectl.kubernetes.io/last-applied-configuration")
                .map(|(k, v)| format!("{k}: {}", v.as_str().unwrap_or("")))
                .collect();
            if rendered.is_empty() {
                "<none>".into()
            } else {
                rendered.join("\n                        ")
            }
        }
        _ => "<none>".into(),
    }
}

fn container_lines(containers: &[Value], statuses: &[Value]) -> Vec<String> {
    let mut lines = Vec::new();
    for container in containers {
        let name = container.get("name").and_then(|v| v.as_str()).unwrap_or("");
        lines.push(format!("   {name}:"));
        let status = statuses
            .iter()
            .find(|s| s.get("name").and_then(|v| v.as_str()) == Some(name));
        if let Some(status) = status {
            if let Some(id) = status.get("containerID").and_then(|v| v.as_str()) {
                lines.push(format!("    Container ID:  {id}"));
            }
        }
        lines.push(format!(
            "    Image:         {}",
            container
                .get("image")
                .and_then(|v| v.as_str())
                .unwrap_or("")
        ));
        if let Some(ports) = container.get("ports").and_then(|v| v.as_array()) {
            for port in ports {
                lines.push(format!(
                    "    Port:          {}/{}",
                    port.get("containerPort")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0),
                    port.get("protocol")
                        .and_then(|v| v.as_str())
                        .unwrap_or("TCP")
                ));
            }
        }
        for (label, field) in [("Limits", "limits"), ("Requests", "requests")] {
            if let Some(resources) = container
                .pointer(&format!("/resources/{field}"))
                .and_then(|v| v.as_object())
                && !resources.is_empty()
            {
                lines.push(format!("    {label}:"));
                for (k, v) in resources {
                    lines.push(format!("      {k}:  {}", v.as_str().unwrap_or("")));
                }
            }
        }
        match container.get("env").and_then(|v| v.as_array()) {
            Some(env) if !env.is_empty() => {
                lines.push("    Environment:".into());
                for e in env {
                    lines.push(format!(
                        "      {}:  {}",
                        e.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                        e.get("value").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            _ => lines.push("    Environment:   <none>".into()),
        }
        match container.get("volumeMounts").and_then(|v| v.as_array()) {
            Some(mounts) if !mounts.is_empty() => {
                lines.push("    Mounts:".into());
                for m in mounts {
                    lines.push(format!(
                        "      {} from {} ({})",
                        m.get("mountPath").and_then(|v| v.as_str()).unwrap_or(""),
                        m.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                        if m.get("readOnly").and_then(|v| v.as_bool()) == Some(true) {
                            "ro"
                        } else {
                            "rw"
                        }
                    ));
                }
            }
            _ => lines.push("    Mounts:        <none>".into()),
        }
        if let Some(status) = status {
            let state = status
                .pointer("/state/running")
                .map(|_| "Running")
                .or_else(|| {
                    status
                        .pointer("/state/waiting/reason")
                        .and_then(|v| v.as_str())
                        .map(|_| "Waiting")
                })
                .or_else(|| {
                    status
                        .pointer("/state/terminated/reason")
                        .and_then(|v| v.as_str())
                        .map(|_| "Terminated")
                })
                .unwrap_or("Unknown");
            lines.push(format!("    State:         {state}"));
            lines.push(format!(
                "    Ready:         {}",
                status
                    .get("ready")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            ));
            lines.push(format!(
                "    Restart Count: {}",
                status
                    .get("restartCount")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0)
            ));
        }
    }
    lines
}

/// kubectl-style describe for the common kinds; falls back to the
/// shared describe for everything else.
pub fn describe_kubectl(def: &ResourceDef, obj: &Value) -> Vec<String> {
    let i = |ptr: &str| obj.pointer(ptr).and_then(|v| v.as_i64()).unwrap_or(0);
    let s = |ptr: &str| {
        obj.pointer(ptr)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    match def.gvr.resource.as_str() {
        "deployments" => {
            let desired = i("/spec/replicas");
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("CreationTimestamp".into(), s("/metadata/creationTimestamp")),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    (
                        "Selector".into(),
                        labels_kv(obj, "/spec/selector/matchLabels"),
                    ),
                    (
                        "Replicas".into(),
                        format!(
                            "{desired} desired | {} updated | {} total | {} available | {} unavailable",
                            i("/status/updatedReplicas"),
                            i("/status/replicas"),
                            i("/status/availableReplicas"),
                            i("/status/unavailableReplicas")
                        ),
                    ),
                    (
                        "StrategyType".into(),
                        obj.pointer("/spec/strategy/type")
                            .and_then(|v| v.as_str())
                            .unwrap_or("RollingUpdate")
                            .into(),
                    ),
                    (
                        "RollingUpdateStrategy".into(),
                        format!(
                            "{} max unavailable, {} max surge",
                            obj.pointer("/spec/strategy/rollingUpdate/maxUnavailable")
                                .map(|v| v
                                    .as_str()
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| v.to_string()))
                                .unwrap_or_else(|| "25%".into()),
                            obj.pointer("/spec/strategy/rollingUpdate/maxSurge")
                                .map(|v| v
                                    .as_str()
                                    .map(|s| s.to_string())
                                    .unwrap_or_else(|| v.to_string()))
                                .unwrap_or_else(|| "25%".into())
                        ),
                    ),
                    (
                        "MinReadySeconds".into(),
                        i("/spec/minReadySeconds").to_string(),
                    ),
                ],
                24,
            );
            lines.push("Pod Template:".into());
            lines.push(format!(
                "  Labels:       {}",
                labels_kv(obj, "/spec/template/metadata/labels")
            ));
            lines.push("  Containers:".into());
            let containers = obj
                .pointer("/spec/template/spec/containers")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            lines.extend(container_lines(&containers, &[]));
            if let Some(conditions) = obj.pointer("/status/conditions").and_then(|v| v.as_array()) {
                lines.push("Conditions:".into());
                lines.push("  Type           Status  Reason".into());
                for cond in conditions {
                    lines.push(format!(
                        "  {:<15}{:<8}{}",
                        cond.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("status").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("reason").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            lines
        }
        "services" => {
            let mut pairs = vec![
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                ("Selector".into(), labels_kv(obj, "/spec/selector")),
                (
                    "Type".into(),
                    obj.pointer("/spec/type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("ClusterIP")
                        .into(),
                ),
                ("IP".into(), s("/spec/clusterIP")),
            ];
            if let Some(ports) = obj.pointer("/spec/ports").and_then(|v| v.as_array()) {
                for port in ports {
                    pairs.push((
                        "Port".into(),
                        format!(
                            "{}  {}/{}",
                            port.get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("<unset>"),
                            port.get("port").and_then(|v| v.as_i64()).unwrap_or(0),
                            port.get("protocol")
                                .and_then(|v| v.as_str())
                                .unwrap_or("TCP")
                        ),
                    ));
                    pairs.push((
                        "TargetPort".into(),
                        format!(
                            "{}/{}",
                            port.get("targetPort")
                                .map(|v| v.to_string().trim_matches('"').to_string())
                                .unwrap_or_default(),
                            port.get("protocol")
                                .and_then(|v| v.as_str())
                                .unwrap_or("TCP")
                        ),
                    ));
                    if let Some(node_port) = port.get("nodePort").and_then(|v| v.as_i64()) {
                        pairs.push(("NodePort".into(), node_port.to_string()));
                    }
                }
            }
            pairs.push((
                "Session Affinity".into(),
                obj.pointer("/spec/sessionAffinity")
                    .and_then(|v| v.as_str())
                    .unwrap_or("None")
                    .into(),
            ));
            kv_lines(&pairs, 24)
        }
        "pods" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("Priority".into(), i("/spec/priority").to_string()),
                    ("Node".into(), s("/spec/nodeName")),
                    ("Start Time".into(), s("/status/startTime")),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    ("Status".into(), s("/status/phase")),
                    ("IP".into(), s("/status/podIP")),
                ],
                16,
            );
            lines.push("Containers:".into());
            let containers = obj
                .pointer("/spec/containers")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let statuses = obj
                .pointer("/status/containerStatuses")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            lines.extend(container_lines(&containers, &statuses));
            if let Some(conditions) = obj.pointer("/status/conditions").and_then(|v| v.as_array()) {
                lines.push("Conditions:".into());
                lines.push("  Type              Status".into());
                for cond in conditions {
                    lines.push(format!(
                        "  {:<18}{}",
                        cond.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("status").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            lines
        }
        "nodes" => {
            let roles: Vec<&str> = obj
                .pointer("/metadata/labels")
                .and_then(|v| v.as_object())
                .map(|labels| {
                    labels
                        .keys()
                        .filter_map(|k| k.strip_prefix("node-role.kubernetes.io/"))
                        .collect()
                })
                .unwrap_or_default();
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    (
                        "Roles".into(),
                        if roles.is_empty() {
                            "<none>".into()
                        } else {
                            roles.join(",")
                        },
                    ),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    ("CreationTimestamp".into(), s("/metadata/creationTimestamp")),
                    ("ProviderID".into(), s("/spec/providerID")),
                ],
                20,
            );
            if let Some(addrs) = obj.pointer("/status/addresses").and_then(|v| v.as_array()) {
                lines.push("Addresses:".into());
                for addr in addrs {
                    lines.push(format!(
                        "  {}:  {}",
                        addr.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                        addr.get("address").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            if let Some(taints) = obj.pointer("/spec/taints").and_then(|v| v.as_array()) {
                let rendered: Vec<String> = taints
                    .iter()
                    .map(|t| {
                        format!(
                            "{}={}:{}",
                            t.get("key").and_then(|v| v.as_str()).unwrap_or(""),
                            t.get("value").and_then(|v| v.as_str()).unwrap_or(""),
                            t.get("effect").and_then(|v| v.as_str()).unwrap_or("")
                        )
                    })
                    .collect();
                lines.push(format!("Taints:         {}", rendered.join(",")));
            }
            lines.push(format!(
                "Unschedulable:  {}",
                obj.pointer("/spec/unschedulable")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
            ));
            if let Some(conditions) = obj.pointer("/status/conditions").and_then(|v| v.as_array()) {
                lines.push("Conditions:".into());
                lines.push("  Type             Status  Reason".into());
                for cond in conditions {
                    lines.push(format!(
                        "  {:<17}{:<8}{}",
                        cond.get("type").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("status").and_then(|v| v.as_str()).unwrap_or(""),
                        cond.get("reason").and_then(|v| v.as_str()).unwrap_or("")
                    ));
                }
            }
            if let Some(capacity) = obj.pointer("/status/capacity").and_then(|v| v.as_object()) {
                lines.push("Capacity:".into());
                for (k, v) in capacity {
                    lines.push(format!(
                        "  {k}:  {}",
                        v.as_str()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| v.to_string())
                    ));
                }
            }
            if let Some(alloc) = obj
                .pointer("/status/allocatable")
                .and_then(|v| v.as_object())
            {
                lines.push("Allocatable:".into());
                for (k, v) in alloc {
                    lines.push(format!(
                        "  {k}:  {}",
                        v.as_str()
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| v.to_string())
                    ));
                }
            }
            // Lease/Non-terminated Pods/Allocated resources need extra
            // API calls; cmd_describe appends what it can fetch.
            if let Some(info) = obj.pointer("/status/nodeInfo").and_then(|v| v.as_object()) {
                lines.push("System Info:".into());
                for key in [
                    "machineID",
                    "systemUUID",
                    "bootID",
                    "kernelVersion",
                    "osImage",
                    "operatingSystem",
                    "architecture",
                    "containerRuntimeVersion",
                    "kubeletVersion",
                    "kubeProxyVersion",
                ] {
                    if let Some(v) = info.get(key).and_then(|v| v.as_str()) {
                        lines.push(format!("  {key}:  {v}"));
                    }
                }
            }
            lines
        }
        "statefulsets" | "daemonsets" | "replicasets" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("CreationTimestamp".into(), s("/metadata/creationTimestamp")),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    (
                        "Selector".into(),
                        labels_kv(obj, "/spec/selector/matchLabels"),
                    ),
                    (
                        "Replicas".into(),
                        format!(
                            "{} desired | {} ready",
                            i("/spec/replicas"),
                            i("/status/readyReplicas")
                        ),
                    ),
                ],
                24,
            );
            lines.push("Pod Template:".into());
            lines.push(format!(
                "  Labels:       {}",
                labels_kv(obj, "/spec/template/metadata/labels")
            ));
            lines.push("  Containers:".into());
            let containers = obj
                .pointer("/spec/template/spec/containers")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            lines.extend(container_lines(&containers, &[]));
            lines
        }
        "jobs" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                (
                    "Selector".into(),
                    labels_kv(obj, "/spec/selector/matchLabels"),
                ),
                ("Parallelism".into(), i("/spec/parallelism").to_string()),
                ("Completions".into(), i("/spec/completions").to_string()),
                (
                    "Pods Statuses".into(),
                    format!(
                        "{} Active / {} Succeeded / {} Failed",
                        i("/status/active"),
                        i("/status/succeeded"),
                        i("/status/failed")
                    ),
                ),
            ],
            24,
        ),
        "cronjobs" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Schedule".into(), s("/spec/schedule")),
                (
                    "Suspend".into(),
                    obj.pointer("/spec/suspend")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                        .to_string(),
                ),
                ("Last Schedule Time".into(), s("/status/lastScheduleTime")),
                (
                    "Last Successful Time".into(),
                    s("/status/lastSuccessfulTime"),
                ),
            ],
            24,
        ),
        "ingresses" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Ingress Class".into(), s("/spec/ingressClassName")),
                ],
                24,
            );
            lines.push("Rules:".into());
            if let Some(rules) = obj.pointer("/spec/rules").and_then(|v| v.as_array()) {
                for rule in rules {
                    lines.push(format!(
                        "  Host: {}",
                        rule.get("host").and_then(|v| v.as_str()).unwrap_or("*")
                    ));
                    if let Some(paths) = rule.pointer("/http/paths").and_then(|v| v.as_array()) {
                        for path in paths {
                            lines.push(format!(
                                "    {} -> {}:{}",
                                path.get("path").and_then(|v| v.as_str()).unwrap_or("/"),
                                path.pointer("/backend/service/name")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or(""),
                                path.pointer("/backend/service/port/number")
                                    .and_then(|v| v.as_i64())
                                    .unwrap_or(0)
                            ));
                        }
                    }
                }
            }
            lines
        }
        "persistentvolumeclaims" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("StorageClass".into(), s("/spec/storageClassName")),
                ("Status".into(), s("/status/phase")),
                ("Volume".into(), s("/spec/volumeName")),
                (
                    "Capacity".into(),
                    obj.pointer("/status/capacity/storage")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                ),
            ],
            24,
        ),
        "configmaps" | "secrets" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                ],
                24,
            );
            if def.gvr.resource == "secrets" {
                lines.push(format!("Type:  {}", s("/type")));
            }
            lines.push("Data".into());
            lines.push("====".into());
            if let Some(data) = obj.get("data").and_then(|v| v.as_object()) {
                for (key, value) in data {
                    let rendered = if def.gvr.resource == "secrets" {
                        format!(
                            "{} bytes",
                            value
                                .as_str()
                                .map(|s| {
                                    let padding =
                                        s.bytes().rev().take_while(|b| *b == b'=').count();
                                    (s.len() * 3 / 4).saturating_sub(padding)
                                })
                                .unwrap_or(0)
                        )
                    } else {
                        value.as_str().unwrap_or("").to_string()
                    };
                    lines.push(format!("{key}:"));
                    lines.push("----".into());
                    lines.push(rendered);
                    lines.push(String::new());
                }
            }
            lines
        }
        "namespaces" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                    ("Status".into(), s("/status/phase")),
                ],
                24,
            );
            lines.push("No resource quota.".into());
            lines.push("No LimitRange resource.".into());
            lines
        }
        "serviceaccounts" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                (
                    "Image pull secrets".into(),
                    obj.pointer("/imagePullSecrets")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "<none>".into()),
                ),
            ],
            24,
        ),
        "roles" | "clusterroles" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                    ("Annotations".into(), annotations_kv(obj)),
                ],
                24,
            );
            lines.push("PolicyRule:".into());
            lines.push("  Resources  Non-Resource URLs  Resource Names  Verbs".into());
            lines.push("  ---------  -----------------  --------------  -----".into());
            if let Some(rules) = obj.get("rules").and_then(|v| v.as_array()) {
                let _join = |rule: &Value, key: &str| {
                    rule.get(key)
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(" ")
                        })
                        .unwrap_or_default()
                };
                for rule in rules {
                    lines.push(format!(
                        "  {}  {}  {}  {}",
                        join_strs(rule, "resources"),
                        join_strs(rule, "nonResourceURLs"),
                        join_strs(rule, "resourceNames"),
                        join_strs(rule, "verbs")
                    ));
                }
            }
            lines
        }
        "rolebindings" | "clusterrolebindings" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                (
                    "Role".into(),
                    format!("{}/{}", s("/roleRef/kind"), s("/roleRef/name")),
                ),
                (
                    "Subjects".into(),
                    obj.get("subjects")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .map(|sub| {
                                    format!(
                                        "{} {}/{}",
                                        sub.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
                                        sub.get("namespace").and_then(|v| v.as_str()).unwrap_or(""),
                                        sub.get("name").and_then(|v| v.as_str()).unwrap_or("")
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default(),
                ),
            ],
            24,
        ),
        "horizontalpodautoscalers" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                (
                    "Reference".into(),
                    format!(
                        "{}/{}",
                        s("/spec/scaleTargetRef/kind"),
                        s("/spec/scaleTargetRef/name")
                    ),
                ),
                ("Min replicas".into(), i("/spec/minReplicas").to_string()),
                ("Max replicas".into(), i("/spec/maxReplicas").to_string()),
                (
                    "Deployment pods".into(),
                    format!(
                        "{} current / {} desired",
                        i("/status/currentReplicas"),
                        i("/status/desiredReplicas")
                    ),
                ),
            ],
            24,
        ),
        "networkpolicies" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                (
                    "PodSelector".into(),
                    labels_kv(obj, "/spec/podSelector/matchLabels"),
                ),
                (
                    "Policy Types".into(),
                    obj.pointer("/spec/policyTypes")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default(),
                ),
            ],
            24,
        ),
        "storageclasses" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Provisioner".into(), s("/provisioner")),
                ("ReclaimPolicy".into(), s("/reclaimPolicy")),
                ("VolumeBindingMode".into(), s("/volumeBindingMode")),
                (
                    "AllowVolumeExpansion".into(),
                    obj.get("allowVolumeExpansion")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                        .to_string(),
                ),
            ],
            24,
        ),
        "persistentvolumes" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ("Annotations".into(), annotations_kv(obj)),
                (
                    "Finalizers".into(),
                    obj.pointer("/metadata/finalizers")
                        .and_then(|v| v.as_array())
                        .map(|a| {
                            a.iter()
                                .filter_map(|v| v.as_str())
                                .collect::<Vec<_>>()
                                .join(", ")
                        })
                        .unwrap_or_default(),
                ),
                ("StorageClass".into(), s("/spec/storageClassName")),
                ("Status".into(), s("/status/phase")),
                (
                    "Claim".into(),
                    format!(
                        "{}/{}",
                        s("/spec/claimRef/namespace"),
                        s("/spec/claimRef/name")
                    ),
                ),
                (
                    "Reclaim Policy".into(),
                    s("/spec/persistentVolumeReclaimPolicy"),
                ),
                (
                    "Capacity".into(),
                    obj.pointer("/spec/capacity/storage")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                ),
            ],
            24,
        ),
        "endpoints" | "endpointslices" => {
            let mut lines = kv_lines(
                &[
                    ("Name".into(), obj_name(obj).into()),
                    ("Namespace".into(), obj_namespace(obj).into()),
                    ("Labels".into(), labels_kv(obj, "/metadata/labels")),
                ],
                24,
            );
            if let Some(subsets) = obj.get("subsets").and_then(|v| v.as_array()) {
                for subset in subsets {
                    let addrs: Vec<String> = subset
                        .get("addresses")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|a| {
                                    a.get("ip").and_then(|v| v.as_str()).map(|s| s.to_string())
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    lines.push(format!("Addresses: {}", addrs.join(", ")));
                }
            }
            lines
        }
        "leases" => kv_lines(
            &[
                ("Name".into(), obj_name(obj).into()),
                ("Namespace".into(), obj_namespace(obj).into()),
                ("Holder".into(), s("/spec/holderIdentity")),
                (
                    "LeaseDurationSeconds".into(),
                    i("/spec/leaseDurationSeconds").to_string(),
                ),
                ("RenewTime".into(), s("/spec/renewTime")),
            ],
            24,
        ),
        _ => crate::app::describe_lines(def, obj),
    }
}

#[cfg(unix)]
unsafe fn libc_signal_pipe() {
    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }
    // SIGPIPE = 13, SIG_DFL = 0
    unsafe { signal(13, 0) };
}
#[cfg(not(unix))]
unsafe fn libc_signal_pipe() {}

// ---- Extra tools (stern/tree/capacity/ctx/ns/popeye/conform/kubecm) ----

async fn cmd_stern(opts: &GlobalOpts) -> Result<()> {
    // stern: tail logs from all pods matching a regex query/selector.
    // Follows by default like upstream; --no-follow to exit after tail.
    let query = positionals(&opts.rest).first().cloned().unwrap_or_default();
    if query.is_empty()
        && opts
            .selector
            .as_deref()
            .map(|s| s.trim().is_empty())
            .unwrap_or(true)
    {
        bail!("error: stern requires a pod query or -l selector");
    }
    let pod_re = if query.is_empty() {
        None
    } else {
        Some(
            regex::Regex::new(&query)
                .map_err(|e| anyhow::anyhow!("error: invalid pod query regex: {e}"))?,
        )
    };
    let container_re = match opts.flag("--container").or_else(|| opts.flag("-c")) {
        Some(pattern) => Some(
            regex::Regex::new(&pattern)
                .map_err(|e| anyhow::anyhow!("error: invalid container regex: {e}"))?,
        ),
        None => None,
    };
    let compile_all = |flag: &str| -> Result<Vec<regex::Regex>> {
        opts.flag_all(flag)
            .iter()
            .map(|pattern| {
                regex::Regex::new(pattern)
                    .map_err(|e| anyhow::anyhow!("error: invalid {flag} regex: {e}"))
            })
            .collect()
    };
    let includes = compile_all("--include")?;
    let excludes = compile_all("--exclude")?;
    let line_ok = |line: &str| {
        (includes.is_empty() || includes.iter().any(|re| re.is_match(line)))
            && !excludes.iter().any(|re| re.is_match(line))
    };
    let since: Option<u64> = match opts.flag("--since") {
        Some(v) => {
            let (num, mult) = match v.chars().last() {
                Some('s') => (&v[..v.len() - 1], 1),
                Some('m') => (&v[..v.len() - 1], 60),
                Some('h') => (&v[..v.len() - 1], 3600),
                Some('d') => (&v[..v.len() - 1], 86400),
                _ => (v.as_str(), 1),
            };
            Some(
                num.parse::<u64>()
                    .map(|n| n * mult)
                    .map_err(|_| anyhow::anyhow!("error: invalid --since value: {v}"))?,
            )
        }
        None => None,
    };
    let timestamps = opts.has("--timestamps");
    let client = connect(opts).await?;
    let ns = if opts.all_namespaces {
        None
    } else {
        Some(
            opts.namespace
                .as_deref()
                .unwrap_or(&client.default_namespace),
        )
    };
    let pods = client.list(&Gvr::new("", "v1", "pods"), ns).await?;
    let tail: u32 = match opts.flag("--tail") {
        Some(v) => v
            .parse()
            .map_err(|_| anyhow::anyhow!("error: invalid --tail value: {v}"))?,
        None => 10,
    };
    let follow = !opts.has("--no-follow");
    let use_color = std::env::var_os("NO_COLOR").is_none()
        && std::io::IsTerminal::is_terminal(&std::io::stdout());
    let colors: [&str; 6] = if use_color {
        [
            "\x1b[36m", "\x1b[32m", "\x1b[33m", "\x1b[35m", "\x1b[34m", "\x1b[31m",
        ]
    } else {
        [""; 6]
    };
    let reset = if use_color { "\x1b[0m" } else { "" };
    // (namespace, pod, container)
    let mut matched: Vec<(String, String, String)> = Vec::new();
    for pod in &pods {
        let name = obj_name(pod);
        let labels = pod
            .pointer("/metadata/labels")
            .cloned()
            .unwrap_or(json!({}));
        let selector_ok = opts
            .selector
            .as_deref()
            .map(|s| selector_matches(s, &labels))
            .unwrap_or(true);
        if !selector_ok || !pod_re.as_ref().map(|re| re.is_match(name)).unwrap_or(true) {
            continue;
        }
        let mut containers: Vec<String> = Vec::new();
        for ptr in ["/spec/containers", "/spec/initContainers"] {
            if let Some(cs) = pod.pointer(ptr).and_then(|v| v.as_array()) {
                for c in cs {
                    if ptr.ends_with("initContainers")
                        && c.get("restartPolicy").and_then(|v| v.as_str()) != Some("Always")
                    {
                        continue;
                    }
                    if let Some(cname) = c.get("name").and_then(|v| v.as_str())
                        && container_re
                            .as_ref()
                            .map(|re| re.is_match(cname))
                            .unwrap_or(true)
                    {
                        containers.push(cname.to_string());
                    }
                }
            }
        }
        for container in containers {
            matched.push((obj_namespace(pod).to_string(), name.to_string(), container));
        }
    }
    if matched.is_empty() {
        bail!("error: no pods match");
    }
    if follow {
        let mut handles = Vec::new();
        for (i, (pod_ns, name, container)) in matched.into_iter().enumerate() {
            let client = connect(opts).await?;
            let color = colors[i % colors.len()];
            let includes = includes.clone();
            let excludes = excludes.clone();
            handles.push(tokio::spawn(async move {
                match client
                    .pod_logs_stream(&pod_ns, &name, Some(&container), tail, timestamps, since)
                    .await
                {
                    Ok(stream) => {
                        use futures::StreamExt;
                        use futures::io::AsyncBufReadExt;
                        let mut lines = stream.lines();
                        while let Some(Ok(line)) = lines.next().await {
                            if (!includes.is_empty()
                                && !includes.iter().any(|re| re.is_match(&line)))
                                || excludes.iter().any(|re| re.is_match(&line))
                            {
                                continue;
                            }
                            println!(
                                "{color}{} {container}{reset} {}",
                                crate::ui::clean_text(&name),
                                crate::ui::clean_text(&line)
                            );
                        }
                    }
                    Err(e) => eprintln!(
                        "warning: logs for {pod_ns}/{} {container}: {e}",
                        crate::ui::clean_text(&name)
                    ),
                }
            }));
        }
        for handle in handles {
            let _ = handle.await;
        }
        return Ok(());
    }
    let mut failures = 0;
    for (i, (pod_ns, name, container)) in matched.iter().enumerate() {
        let color = colors[i % colors.len()];
        let text = match client
            .pod_logs(pod_ns, name, Some(container), tail, false, since)
            .await
        {
            Ok(text) => text,
            Err(e) => {
                failures += 1;
                eprintln!(
                    "warning: logs for {pod_ns}/{} {container}: {e}",
                    crate::ui::clean_text(name)
                );
                continue;
            }
        };
        for line in text.lines() {
            if line_ok(line) {
                println!(
                    "{color}{} {container}{reset} {}",
                    crate::ui::clean_text(name),
                    crate::ui::clean_text(line)
                );
            }
        }
    }
    if failures == matched.len() {
        bail!("error: failed to get logs from any matched pod");
    }
    Ok(())
}

async fn cmd_tree(opts: &GlobalOpts) -> Result<()> {
    // kubectl tree: ownership hierarchy.
    let client = connect(opts).await?;
    let positional = positionals(&opts.rest);
    let (ty, names) = parse_type_names(&positional);
    let def = resolve_def(&client, &ty).await?;
    let name = names
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: specify a resource name"))?;
    let ns = scope_ns(opts, &def).map(|s| s.to_string());
    let root = client.get(&def.gvr, ns.as_deref(), &name).await?;
    // Collect candidates via discovery (EndpointSlice, CRDs, ...),
    // not a hardcoded kind list.
    let mut all: Vec<Value> = Vec::new();
    let discovered = client.discover().await.unwrap_or_default();
    let mut seen_gvr = std::collections::HashSet::new();
    for (gvr, namespaced, kind) in discovered {
        if ns.is_some() && !namespaced {
            continue;
        }
        if gvr.resource == "events" {
            continue;
        }
        if !seen_gvr.insert(format!("{}/{}/{}", gvr.group, gvr.version, gvr.resource)) {
            continue;
        }
        let list_ns = if namespaced { ns.as_deref() } else { None };
        if let Ok(objects) = client.list(&gvr, list_ns).await {
            for mut obj in objects {
                if let Some(map) = obj.as_object_mut() {
                    // Tree only needs names/owners; never hold secret data.
                    map.remove("data");
                    map.remove("stringData");
                    map.insert("_kind".into(), json!(kind));
                }
                all.push(obj);
            }
        }
    }
    fn print_tree(
        obj: &Value,
        all: &[Value],
        line_prefix: &str,
        child_prefix: &str,
        depth: usize,
        visited: &mut std::collections::HashSet<String>,
    ) {
        let kind = obj
            .get("_kind")
            .and_then(|v| v.as_str())
            .or_else(|| obj.get("kind").and_then(|v| v.as_str()))
            .unwrap_or("");
        println!(
            "{line_prefix}{}/{}",
            crate::ui::clean_text(kind),
            crate::ui::clean_text(obj_name(obj))
        );
        if depth > 8 {
            return;
        }
        let uid = obj
            .pointer("/metadata/uid")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if uid.is_empty() || !visited.insert(uid.to_string()) {
            return;
        }
        let children: Vec<&Value> = all
            .iter()
            .filter(|child| {
                child
                    .pointer("/metadata/ownerReferences")
                    .and_then(|v| v.as_array())
                    .map(|owners| {
                        owners
                            .iter()
                            .any(|o| o.get("uid").and_then(|v| v.as_str()) == Some(uid))
                    })
                    .unwrap_or(false)
            })
            .collect();
        for (i, child) in children.iter().enumerate() {
            let last = i + 1 == children.len();
            let branch = if last { "└── " } else { "├── " };
            let next_prefix = format!("{child_prefix}{}", if last { "    " } else { "│   " });
            print_tree(
                child,
                all,
                &format!("{child_prefix}{branch}"),
                &next_prefix,
                depth + 1,
                visited,
            );
        }
    }
    let mut root = root;
    if let Some(map) = root.as_object_mut() {
        map.insert("_kind".into(), json!(def.kind));
    }
    print_tree(
        &root,
        &all,
        "",
        "",
        0,
        &mut std::collections::HashSet::new(),
    );
    Ok(())
}

async fn cmd_capacity(opts: &GlobalOpts) -> Result<()> {
    // kube-capacity: requests/limits per node.
    let client = connect(opts).await?;
    let nodes = client.list(&Gvr::new("", "v1", "nodes"), None).await?;
    let pod_ns = if opts.all_namespaces {
        None
    } else {
        opts.namespace.as_deref()
    };
    let pods = client.list(&Gvr::new("", "v1", "pods"), pod_ns).await?;
    let mut rows = Vec::new();
    let mut json_rows: Vec<Value> = Vec::new();
    let (mut t_pods, mut t_cpu_req, mut t_cpu_lim, mut t_mem_req, mut t_mem_lim) =
        (0usize, 0.0, 0.0, 0.0, 0.0);
    let (mut t_cpu_cap, mut t_mem_cap) = (0.0, 0.0);
    let util = if opts.has("--util") {
        client.metrics("nodes", None).await
    } else {
        Default::default()
    };
    for node in &nodes {
        let name = obj_name(node);
        let quantity = |v: Option<&Value>| match v {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => "0".to_string(),
        };
        let cpu_cap = crate::client::parse_cpu_millis(&quantity(
            node.pointer("/status/allocatable/cpu")
                .or_else(|| node.pointer("/status/capacity/cpu")),
        ));
        let mem_cap = crate::client::parse_memory_bytes(&quantity(
            node.pointer("/status/allocatable/memory")
                .or_else(|| node.pointer("/status/capacity/memory")),
        ));
        let (mut cpu_req, mut cpu_lim, mut mem_req, mut mem_lim) = (0.0, 0.0, 0.0, 0.0);
        let mut pod_count = 0;
        for pod in &pods {
            if pod.pointer("/spec/nodeName").and_then(|v| v.as_str()) != Some(name) {
                continue;
            }
            // Terminal pods hold no node capacity.
            if matches!(
                pod.pointer("/status/phase").and_then(|v| v.as_str()),
                Some("Succeeded" | "Failed")
            ) {
                continue;
            }
            pod_count += 1;
            // Effective: max(app+sidecars, largest one-shot init +
            // sidecars) + overhead. Native sidecars (initContainers
            // with restartPolicy: Always) run alongside app containers.
            let sum = |ptr: &str, parse: fn(&str) -> f64| -> f64 {
                let app: f64 = pod
                    .pointer("/spec/containers")
                    .and_then(|v| v.as_array())
                    .map(|cs| cs.iter().map(|c| parse(&quantity(c.pointer(ptr)))).sum())
                    .unwrap_or(0.0);
                let (mut sidecar, mut init) = (0.0f64, 0.0f64);
                if let Some(cs) = pod
                    .pointer("/spec/initContainers")
                    .and_then(|v| v.as_array())
                {
                    for c in cs {
                        let v = parse(&quantity(c.pointer(ptr)));
                        if c.get("restartPolicy").and_then(|r| r.as_str()) == Some("Always") {
                            sidecar += v;
                        } else {
                            init = init.max(v);
                        }
                    }
                }
                (app + sidecar).max(init + sidecar)
            };
            cpu_req += sum("/resources/requests/cpu", crate::client::parse_cpu_millis)
                + crate::client::parse_cpu_millis(&quantity(pod.pointer("/spec/overhead/cpu")));
            cpu_lim += sum("/resources/limits/cpu", crate::client::parse_cpu_millis);
            mem_req += sum(
                "/resources/requests/memory",
                crate::client::parse_memory_bytes,
            ) + crate::client::parse_memory_bytes(&quantity(
                pod.pointer("/spec/overhead/memory"),
            ));
            mem_lim += sum(
                "/resources/limits/memory",
                crate::client::parse_memory_bytes,
            );
        }
        let pct = |used: f64, cap: f64| {
            if cap > 0.0 {
                format!("{:.0}%", used / cap * 100.0)
            } else {
                "-".into()
            }
        };
        t_pods += pod_count;
        t_cpu_req += cpu_req;
        t_cpu_lim += cpu_lim;
        t_mem_req += mem_req;
        t_mem_lim += mem_lim;
        t_cpu_cap += cpu_cap;
        t_mem_cap += mem_cap;
        json_rows.push(json!({
            "node": name, "pods": pod_count,
            "cpuRequestsMillis": cpu_req, "cpuLimitsMillis": cpu_lim,
            "memoryRequestsBytes": mem_req, "memoryLimitsBytes": mem_lim,
            "cpuAllocatableMillis": cpu_cap, "memoryAllocatableBytes": mem_cap,
        }));
        let mut row = vec![
            name.to_string(),
            pod_count.to_string(),
            format!("{:.0}m/{}", cpu_req, pct(cpu_req, cpu_cap)),
            format!("{:.0}m/{}", cpu_lim, pct(cpu_lim, cpu_cap)),
            format!("{:.0}Mi/{}", mem_req / 1048576.0, pct(mem_req, mem_cap)),
            format!("{:.0}Mi/{}", mem_lim / 1048576.0, pct(mem_lim, mem_cap)),
        ];
        if opts.has("--util") {
            match util.get(name) {
                Some((cpu, mem)) => {
                    row.push(format!(
                        "{:.0}m/{}",
                        crate::client::parse_cpu_millis(cpu),
                        pct(crate::client::parse_cpu_millis(cpu), cpu_cap)
                    ));
                    row.push(format!(
                        "{:.0}Mi/{}",
                        crate::client::parse_memory_bytes(mem) / 1048576.0,
                        pct(crate::client::parse_memory_bytes(mem), mem_cap)
                    ));
                }
                None => {
                    row.push("-".into());
                    row.push("-".into());
                }
            }
        }
        rows.push(row);
    }
    let pct = |used: f64, cap: f64| {
        if cap > 0.0 {
            format!("{:.0}%", used / cap * 100.0)
        } else {
            "-".into()
        }
    };
    json_rows.push(json!({
        "node": "*", "pods": t_pods,
        "cpuRequestsMillis": t_cpu_req, "cpuLimitsMillis": t_cpu_lim,
        "memoryRequestsBytes": t_mem_req, "memoryLimitsBytes": t_mem_lim,
        "cpuAllocatableMillis": t_cpu_cap, "memoryAllocatableBytes": t_mem_cap,
    }));
    if opts.output.as_deref() == Some("json") {
        println!("{}", serde_json::to_string_pretty(&json_rows)?);
        return Ok(());
    }
    let mut total_row = vec![
        "*".into(),
        t_pods.to_string(),
        format!("{:.0}m/{}", t_cpu_req, pct(t_cpu_req, t_cpu_cap)),
        format!("{:.0}m/{}", t_cpu_lim, pct(t_cpu_lim, t_cpu_cap)),
        format!(
            "{:.0}Mi/{}",
            t_mem_req / 1048576.0,
            pct(t_mem_req, t_mem_cap)
        ),
        format!(
            "{:.0}Mi/{}",
            t_mem_lim / 1048576.0,
            pct(t_mem_lim, t_mem_cap)
        ),
    ];
    if opts.has("--util") {
        total_row.push("-".into());
        total_row.push("-".into());
    }
    rows.push(total_row);
    let mut headers: Vec<String> = [
        "NODE",
        "PODS",
        "CPU REQUESTS",
        "CPU LIMITS",
        "MEM REQUESTS",
        "MEM LIMITS",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if opts.has("--util") {
        headers.push("CPU UTIL".into());
        headers.push("MEM UTIL".into());
    }
    print_table(&headers, &rows, opts.no_headers);
    if opts.has("--pods") {
        let mut pod_rows = Vec::new();
        for pod in &pods {
            if matches!(
                pod.pointer("/status/phase").and_then(|v| v.as_str()),
                Some("Succeeded" | "Failed")
            ) {
                continue;
            }
            pod_rows.push(vec![
                pod.pointer("/spec/nodeName")
                    .and_then(|v| v.as_str())
                    .unwrap_or("<none>")
                    .into(),
                obj_namespace(pod).into(),
                obj_name(pod).into(),
            ]);
        }
        pod_rows.sort();
        println!();
        print_table(
            &["NODE".into(), "NAMESPACE".into(), "POD".into()],
            &pod_rows,
            opts.no_headers,
        );
    }
    Ok(())
}

fn kubeconfig_paths(opts: &GlobalOpts) -> Vec<String> {
    if let Some(path) = &opts.kubeconfig {
        return path
            .split(':')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
    }
    if let Ok(env) = std::env::var("KUBECONFIG")
        && !env.is_empty()
    {
        return env
            .split(':')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();
    }
    vec![format!(
        "{}/.kube/config",
        std::env::var("HOME").unwrap_or_default()
    )]
}

fn load_kubeconfig(path: &str) -> Result<Value> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let value: Value = serde_yaml_ng::from_str(&text)
                .map_err(|e| anyhow::anyhow!("error: parsing kubeconfig {path}: {e}"))?;
            if value.is_null() {
                Ok(json!({}))
            } else if value.is_object() {
                Ok(value)
            } else {
                bail!("error: kubeconfig {path} is not a mapping")
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => bail!("error: reading kubeconfig {path}: {e}"),
    }
}

fn save_kubeconfig(path: &str, config: &Value) -> Result<()> {
    let tmp = format!(
        "{path}.tmp-{}-{}",
        std::process::id(),
        now_unix() % 1_000_000
    );
    {
        use std::io::Write;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&tmp)?;
        file.write_all(serde_yaml_ng::to_string(config)?.as_bytes())?;
        file.sync_all()?;
    }
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
    std::fs::rename(&tmp, &target)?;
    Ok(())
}

/// Previous context/namespace, stored next to the first kubeconfig
/// (kubectx uses ~/.kube/kubectx the same way).
fn previous_file(opts: &GlobalOpts, kind: &str) -> String {
    let first = kubeconfig_paths(opts)
        .into_iter()
        .next()
        .unwrap_or_default();
    let dir = std::path::Path::new(&first)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    format!("{dir}/.kube-oxide-previous-{kind}")
}

fn read_previous(opts: &GlobalOpts, kind: &str) -> Option<String> {
    std::fs::read_to_string(previous_file(opts, kind))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn write_previous(opts: &GlobalOpts, kind: &str, value: &str) {
    let _ = std::fs::write(previous_file(opts, kind), value);
}

/// All contexts across KUBECONFIG files (first file wins on duplicates),
/// plus the effective current-context.
fn merged_contexts(opts: &GlobalOpts) -> Result<(Vec<Value>, Option<String>)> {
    let mut contexts: Vec<Value> = Vec::new();
    let mut current: Option<String> = None;
    for path in kubeconfig_paths(opts) {
        let config = load_kubeconfig(&path)?;
        if current.is_none() {
            current = config
                .get("current-context")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from);
        }
        if let Some(entries) = config.get("contexts").and_then(|v| v.as_array()) {
            for entry in entries {
                let name = entry.get("name").and_then(|v| v.as_str());
                if !contexts
                    .iter()
                    .any(|c| c.get("name").and_then(|v| v.as_str()) == name)
                {
                    contexts.push(entry.clone());
                }
            }
        }
    }
    Ok((contexts, current))
}

async fn cmd_ctx_ns(opts: &GlobalOpts, namespace_mode: bool) -> Result<()> {
    // kubectx/kubens: list, switch, delete, unset, current, rename, previous.
    let tool = if namespace_mode { "ns" } else { "ctx" };
    let mut positional: Vec<String> = Vec::new();
    let mut delete: Vec<String> = Vec::new();
    let mut unset = false;
    let mut current_flag = false;
    let mut iter = opts.rest.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-d" | "--delete" if !namespace_mode => {
                // kubectx -d <name>...: all following names.
                delete.extend(iter.by_ref().cloned());
            }
            "-u" | "--unset" => unset = true,
            "-c" | "--current" => current_flag = true,
            "-" => positional.push("-".into()),
            _ if arg.starts_with('-') && arg.len() > 1 => {
                bail!("error: unknown flag {arg} for {tool}");
            }
            _ => positional.push(arg.clone()),
        }
    }
    if positional.len() > 1 {
        bail!("error: expected at most one argument");
    }

    if namespace_mode {
        let (contexts, current) = merged_contexts(opts)?;
        let current = current.ok_or_else(|| anyhow::anyhow!("error: no current-context set"))?;
        let current_ns = contexts
            .iter()
            .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(current.as_str()))
            .and_then(|c| c.pointer("/context/namespace"))
            .and_then(|v| v.as_str())
            .map(String::from);
        // Write namespace into the file that holds the current context.
        let set_namespace = |ns: Option<&str>| -> Result<()> {
            for path in kubeconfig_paths(opts) {
                let mut config = load_kubeconfig(&path)?;
                let mut found = false;
                if let Some(entries) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                    for entry in entries.iter_mut() {
                        if entry.get("name").and_then(|v| v.as_str()) == Some(current.as_str()) {
                            found = true;
                            match ns {
                                Some(ns) => {
                                    entry["context"]["namespace"] = Value::String(ns.to_string())
                                }
                                None => {
                                    if let Some(ctx) =
                                        entry.get_mut("context").and_then(|v| v.as_object_mut())
                                    {
                                        ctx.remove("namespace");
                                    }
                                }
                            }
                        }
                    }
                }
                if found {
                    return save_kubeconfig(&path, &config);
                }
            }
            bail!("error: context \"{current}\" not found in kubeconfig")
        };
        if unset {
            set_namespace(None)?;
            println!("Namespace unset for context \"{current}\".");
            return Ok(());
        }
        if current_flag {
            println!("{}", current_ns.as_deref().unwrap_or("default"));
            return Ok(());
        }
        if let Some(ns) = positional.first() {
            let ns = if ns == "-" {
                read_previous(opts, "namespace")
                    .ok_or_else(|| anyhow::anyhow!("error: no previous namespace"))?
            } else {
                ns.clone()
            };
            // Verify namespace exists before writing.
            let client = connect(opts).await?;
            client
                .get(&Gvr::new("", "v1", "namespaces"), None, &ns)
                .await
                .map_err(|_| anyhow::anyhow!("error: namespace \"{ns}\" not found"))?;
            if let Some(prev) = &current_ns
                && prev != &ns
            {
                write_previous(opts, "namespace", prev);
            }
            set_namespace(Some(&ns))?;
            println!("Active namespace is \"{ns}\".");
            return Ok(());
        }
        let client = connect(opts).await?;
        let namespaces = client.list(&Gvr::new("", "v1", "namespaces"), None).await?;
        for ns in namespaces {
            println!("{}", crate::ui::clean_text(obj_name(&ns)));
        }
        return Ok(());
    }

    // ctx mode
    if !delete.is_empty() {
        for name in &delete {
            let mut removed = false;
            for path in kubeconfig_paths(opts) {
                let mut config = load_kubeconfig(&path)?;
                let mut changed = false;
                if let Some(entries) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                    let before = entries.len();
                    entries
                        .retain(|c| c.get("name").and_then(|v| v.as_str()) != Some(name.as_str()));
                    changed = entries.len() != before;
                }
                if changed {
                    removed = true;
                    if config.get("current-context").and_then(|v| v.as_str()) == Some(name.as_str())
                        && let Some(map) = config.as_object_mut()
                    {
                        map.remove("current-context");
                    }
                    save_kubeconfig(&path, &config)?;
                    println!("Deleted context {name} from {path}");
                }
            }
            if !removed {
                bail!("error: no context exists with the name: \"{name}\"");
            }
        }
        return Ok(());
    }
    if unset {
        for path in kubeconfig_paths(opts) {
            let mut config = load_kubeconfig(&path)?;
            if let Some(map) = config.as_object_mut()
                && map.remove("current-context").is_some()
            {
                save_kubeconfig(&path, &config)?;
            }
        }
        println!("Unset current context.");
        return Ok(());
    }
    let (contexts, current) = merged_contexts(opts)?;
    if current_flag {
        match &current {
            Some(name) => println!("{name}"),
            None => bail!("error: no current-context set"),
        }
        return Ok(());
    }
    if let Some(arg) = positional.first() {
        // Rename: ctx new=old
        if let Some((new, old)) = arg.split_once('=') {
            if contexts
                .iter()
                .any(|c| c.get("name").and_then(|v| v.as_str()) == Some(new))
            {
                bail!("error: context \"{new}\" already exists");
            }
            let mut renamed = false;
            for path in kubeconfig_paths(opts) {
                let mut config = load_kubeconfig(&path)?;
                let mut changed = false;
                if let Some(entries) = config.get_mut("contexts").and_then(|v| v.as_array_mut()) {
                    for entry in entries.iter_mut() {
                        if entry.get("name").and_then(|v| v.as_str()) == Some(old) {
                            entry["name"] = Value::String(new.to_string());
                            changed = true;
                        }
                    }
                }
                if changed {
                    renamed = true;
                    if config.get("current-context").and_then(|v| v.as_str()) == Some(old) {
                        config["current-context"] = Value::String(new.to_string());
                    }
                    save_kubeconfig(&path, &config)?;
                }
            }
            if !renamed {
                bail!("error: no context exists with the name: \"{old}\"");
            }
            println!("Context \"{old}\" renamed to \"{new}\".");
            return Ok(());
        }
        let target = if arg == "-" {
            read_previous(opts, "context")
                .ok_or_else(|| anyhow::anyhow!("error: no previous context"))?
        } else {
            arg.clone()
        };
        if !contexts
            .iter()
            .any(|c| c.get("name").and_then(|v| v.as_str()) == Some(target.as_str()))
        {
            bail!("error: no context exists with the name: \"{target}\"");
        }
        if let Some(prev) = &current
            && prev != &target
        {
            write_previous(opts, "context", prev);
        }
        // current-context is written to the first kubeconfig file,
        // matching kubectl's merge behavior.
        let first = kubeconfig_paths(opts)
            .into_iter()
            .next()
            .unwrap_or_default();
        let mut config = load_kubeconfig(&first)?;
        config["current-context"] = Value::String(target.clone());
        save_kubeconfig(&first, &config)?;
        println!("Switched to context \"{target}\".");
        return Ok(());
    }
    for entry in &contexts {
        let name = entry.get("name").and_then(|v| v.as_str()).unwrap_or("");
        if Some(name) == current.as_deref() {
            println!("* {name}");
        } else {
            println!("  {name}");
        }
    }
    Ok(())
}

/// Pinned = digest reference, or a tag after the last path segment
/// (so `localhost:5000/app` with no tag is unpinned, `app:1.2` is pinned).
fn image_is_pinned(image: &str) -> bool {
    if image.contains('@') {
        return true;
    }
    let last_segment = image.rsplit('/').next().unwrap_or(image);
    match last_segment.rsplit_once(':') {
        Some((_, tag)) => !tag.is_empty() && tag != "latest",
        None => false,
    }
}

async fn cmd_popeye(opts: &GlobalOpts) -> Result<()> {
    // Popeye-style sanitizer report. Default scope is all namespaces
    // (like popeye); -n narrows it.
    let client = connect(opts).await?;
    let ns = if opts.all_namespaces {
        None
    } else {
        opts.namespace.as_deref()
    };
    let pods = client.list(&Gvr::new("", "v1", "pods"), ns).await?;
    let mut issues: Vec<(String, String, String)> = Vec::new();
    let push =
        |issues: &mut Vec<(String, String, String)>, level: &str, object: &str, issue: String| {
            issues.push((level.into(), object.into(), issue));
        };
    for pod in &pods {
        let name = format!("{}/{}", obj_namespace(pod), obj_name(pod));
        let phase = pod
            .pointer("/status/phase")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if phase != "Running" && phase != "Succeeded" {
            push(&mut issues, "WARN", &name, format!("pod phase {phase}"));
        }
        // Completed/failed job pods: no probe/resource nagging.
        if matches!(phase, "Succeeded" | "Failed") {
            continue;
        }
        let pod_run_as = pod.pointer("/spec/securityContext/runAsUser");
        if let Some(containers) = pod.pointer("/spec/containers").and_then(|v| v.as_array()) {
            for container in containers {
                let cname = container.get("name").and_then(|v| v.as_str()).unwrap_or("");
                for (ptr, label) in [
                    ("/resources/requests/cpu", "no CPU request"),
                    ("/resources/requests/memory", "no memory request"),
                    ("/resources/limits/cpu", "no CPU limit"),
                    ("/resources/limits/memory", "no memory limit"),
                ] {
                    if container.pointer(ptr).is_none() {
                        let level = if label.contains("request") {
                            "WARN"
                        } else {
                            "INFO"
                        };
                        push(
                            &mut issues,
                            level,
                            &name,
                            format!("container {cname} has {label}"),
                        );
                    }
                }
                let image = container
                    .get("image")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if !image_is_pinned(image) {
                    push(
                        &mut issues,
                        "WARN",
                        &name,
                        format!("container {cname} uses unpinned image {image}"),
                    );
                }
                if container.pointer("/livenessProbe").is_none() {
                    push(
                        &mut issues,
                        "INFO",
                        &name,
                        format!("container {cname} has no liveness probe"),
                    );
                }
                if container.pointer("/readinessProbe").is_none() {
                    push(
                        &mut issues,
                        "INFO",
                        &name,
                        format!("container {cname} has no readiness probe"),
                    );
                }
                let sc = container.pointer("/securityContext");
                if sc
                    .and_then(|s| s.get("privileged"))
                    .and_then(|v| v.as_bool())
                    == Some(true)
                {
                    push(
                        &mut issues,
                        "WARN",
                        &name,
                        format!("container {cname} is privileged"),
                    );
                }
                if sc
                    .and_then(|s| s.get("allowPrivilegeEscalation"))
                    .and_then(|v| v.as_bool())
                    == Some(true)
                {
                    push(
                        &mut issues,
                        "WARN",
                        &name,
                        format!("container {cname} allows privilege escalation"),
                    );
                }
                let run_as = sc.and_then(|s| s.get("runAsUser")).or(pod_run_as);
                if run_as.and_then(|v| v.as_i64()) == Some(0) {
                    push(
                        &mut issues,
                        "WARN",
                        &name,
                        format!("container {cname} runs as root (runAsUser: 0)"),
                    );
                }
            }
        }
        if let Some(statuses) = pod
            .pointer("/status/containerStatuses")
            .and_then(|v| v.as_array())
        {
            for status in statuses {
                let restarts = status
                    .get("restartCount")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                if restarts > 5 {
                    push(&mut issues, "WARN", &name, format!("{restarts} restarts"));
                }
            }
        }
    }
    // Unused ConfigMaps/Secrets (not referenced by any scanned pod).
    let mut used_cm: std::collections::HashSet<(String, String)> = Default::default();
    let mut used_secret: std::collections::HashSet<(String, String)> = Default::default();
    for pod in &pods {
        let pod_ns = obj_namespace(pod).to_string();
        let text = pod.to_string();
        // Reference scan over the pod spec JSON: configMap/secret refs
        // appear as "configMap":{"name":...}, "secretName":..., etc.
        for (needle, is_secret) in [
            ("\"configMap\":{\"name\":\"", false),
            ("\"configMapRef\":{\"name\":\"", false),
            ("\"configMapKeyRef\":{\"name\":\"", false),
            ("\"secret\":{\"secretName\":\"", true),
            ("\"secretRef\":{\"name\":\"", true),
            ("\"secretKeyRef\":{\"name\":\"", true),
            ("\"secretName\":\"", true),
        ] {
            let mut rest = text.as_str();
            while let Some(i) = rest.find(needle) {
                rest = &rest[i + needle.len()..];
                if let Some(end) = rest.find('"') {
                    let key = (pod_ns.clone(), rest[..end].to_string());
                    if is_secret {
                        used_secret.insert(key);
                    } else {
                        used_cm.insert(key);
                    }
                }
            }
        }
    }
    for (resource, used, kind) in [
        ("configmaps", &used_cm, "ConfigMap"),
        ("secrets", &used_secret, "Secret"),
    ] {
        if let Ok(objects) = client.list(&Gvr::new("", "v1", resource), ns).await {
            for obj in &objects {
                let key = (obj_namespace(obj).to_string(), obj_name(obj).to_string());
                let ty = obj.get("type").and_then(|v| v.as_str()).unwrap_or("");
                if ty.contains("service-account-token")
                    || obj_name(obj).starts_with("sh.helm.release.")
                {
                    continue;
                }
                if !used.contains(&key) {
                    push(
                        &mut issues,
                        "INFO",
                        &format!("{}/{}", key.0, key.1),
                        format!("{kind} is not used by any pod"),
                    );
                }
            }
        }
    }
    // Dangling Services: selector set but no endpoints.
    if let Ok(services) = client.list(&Gvr::new("", "v1", "services"), ns).await {
        for svc in &services {
            if svc.pointer("/spec/selector").is_none()
                || svc.pointer("/spec/clusterIP").and_then(|v| v.as_str()) == Some("None")
            {
                continue;
            }
            let endpoints = client
                .get(
                    &Gvr::new("", "v1", "endpoints"),
                    Some(obj_namespace(svc)),
                    obj_name(svc),
                )
                .await
                .ok();
            let has_addrs = endpoints
                .as_ref()
                .and_then(|ep| ep.get("subsets"))
                .and_then(|v| v.as_array())
                .map(|subsets| {
                    subsets.iter().any(|subset| {
                        subset
                            .get("addresses")
                            .and_then(|v| v.as_array())
                            .map(|a| !a.is_empty())
                            .unwrap_or(false)
                    })
                })
                .unwrap_or(false);
            if !has_addrs {
                push(
                    &mut issues,
                    "WARN",
                    &format!("{}/{}", obj_namespace(svc), obj_name(svc)),
                    "Service has no endpoints".into(),
                );
            }
        }
    }
    // WARN before INFO, then object/issue for stable output.
    issues.sort_by(|a, b| {
        let rank = |level: &str| if level == "WARN" { 0 } else { 1 };
        (rank(&a.0), &a.1, &a.2).cmp(&(rank(&b.0), &b.1, &b.2))
    });
    let warnings = issues
        .iter()
        .filter(|(level, _, _)| level == "WARN")
        .count();
    match opts.output.as_deref() {
        Some("json") => {
            let value: Vec<Value> = issues
                .iter()
                .map(|(level, object, issue)| {
                    json!({"level": level, "object": object, "issue": issue})
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        Some("yaml") => {
            let value: Vec<Value> = issues
                .iter()
                .map(|(level, object, issue)| {
                    json!({"level": level, "object": object, "issue": issue})
                })
                .collect();
            print!("{}", serde_yaml_ng::to_string(&value)?);
        }
        _ => {
            if issues.is_empty() {
                println!("No issues found. Cluster looks clean.");
                return Ok(());
            }
            let rows: Vec<Vec<String>> = issues
                .into_iter()
                .map(|(level, object, issue)| vec![level, object, issue])
                .collect();
            print_table(
                &["LEVEL".into(), "OBJECT".into(), "ISSUE".into()],
                &rows,
                opts.no_headers,
            );
        }
    }
    if warnings > 0 {
        // Non-zero exit so popeye can gate CI like the original.
        bail!("error: {warnings} warning(s) found");
    }
    Ok(())
}

fn validate_schema(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
) -> Vec<String> {
    validate_schema_depth(value, schema, definitions, path, 0)
}

fn validate_schema_depth(
    value: &Value,
    schema: &Value,
    definitions: &serde_json::Map<String, Value>,
    path: &str,
    depth: usize,
) -> Vec<String> {
    let mut errors = Vec::new();
    if depth > 100 {
        return errors;
    }
    if let Some(allowed) = schema.get("enum").and_then(|v| v.as_array()) {
        if !allowed.contains(value) {
            errors.push(format!("{path}: value not in enum"));
        }
    }
    if let Some(reference) = schema.get("$ref").and_then(|v| v.as_str()) {
        let key = reference.trim_start_matches("#/definitions/");
        if let Some(def) = definitions.get(key) {
            return validate_schema_depth(value, def, definitions, path, depth + 1);
        }
        return errors;
    }
    if value.is_null() {
        return errors;
    }
    if schema.get("x-kubernetes-int-or-string").is_some()
        || schema.get("format").and_then(|v| v.as_str()) == Some("int-or-string")
        || schema.get("anyOf").is_some()
        || schema.get("oneOf").is_some()
    {
        return errors;
    }
    if let Some(types) = schema.get("type").and_then(|v| v.as_array()) {
        let ok = types.iter().filter_map(|v| v.as_str()).any(|expected| {
            matches!(
                (expected, value),
                ("object", Value::Object(_))
                    | ("array", Value::Array(_))
                    | ("string", Value::String(_))
                    | ("boolean", Value::Bool(_))
                    | ("null", Value::Null)
            ) || (expected == "integer" && (value.is_i64() || value.is_u64()))
                || (expected == "number" && value.is_number())
        });
        if !ok {
            errors.push(format!(
                "{}: expected one of {types:?}",
                if path.is_empty() { "/" } else { path }
            ));
            return errors;
        }
    }
    if let Some(expected) = schema.get("type").and_then(|v| v.as_str()) {
        let ok = match expected {
            "object" => value.is_object(),
            "array" => value.is_array(),
            "string" => value.is_string(),
            "integer" => value.is_i64() || value.is_u64(),
            "number" => value.is_number(),
            "boolean" => value.is_boolean(),
            _ => true,
        };
        if !ok {
            errors.push(format!(
                "{}: expected {expected}",
                if path.is_empty() { "/" } else { path }
            ));
            return errors;
        }
    }
    if let Some(required) = schema.get("required").and_then(|v| v.as_array()) {
        for field in required.iter().filter_map(|v| v.as_str()) {
            if value.get(field).is_none() {
                errors.push(format!("{path}/{field}: required field missing"));
            }
        }
    }
    if let (Some(properties), Some(object)) = (
        schema.get("properties").and_then(|v| v.as_object()),
        value.as_object(),
    ) {
        for (key, child) in object {
            if !properties.contains_key(key)
                && (schema.get("additionalProperties") == Some(&Value::Bool(false))
                    || (schema.get("additionalProperties").is_none()
                        && !path.starts_with("values")))
            {
                errors.push(format!("{path}/{key}: unknown field"));
            }
            if let Some(child_schema) = properties.get(key) {
                errors.extend(validate_schema_depth(
                    child,
                    child_schema,
                    definitions,
                    &format!("{path}/{key}"),
                    depth + 1,
                ));
            }
        }
    }
    if let (Some(items), Some(array)) = (schema.get("items"), value.as_array()) {
        for (i, item) in array.iter().enumerate() {
            errors.extend(validate_schema_depth(
                item,
                items,
                definitions,
                &format!("{path}[{i}]"),
                depth + 1,
            ));
        }
    }
    errors
}

async fn cmd_conform(opts: &GlobalOpts) -> Result<()> {
    // Offline by default (#41): built-in kinds validated against the
    // compiled registry + basic field checks, no kubeconfig/cluster.
    // --live (or -live) fetches cluster OpenAPI for full schema/CRDs.
    let mut conform_opts = opts.clone();
    for positional in positionals(&opts.rest) {
        conform_opts.filename.push(positional);
    }
    let manifests = load_manifests(&conform_opts)?;
    if manifests.is_empty() {
        bail!("error: no manifests to validate (use -f or pass files)");
    }
    let live = opts.has("--live") || opts.has("-live");
    let definitions = if live {
        let client = connect(opts).await?;
        let openapi = client
            .raw_request("GET", "/openapi/v2", None)
            .await
            .map_err(|e| anyhow::anyhow!("error: fetching cluster OpenAPI for validation: {e}"))?;
        openapi
            .get("definitions")
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default()
    } else {
        Default::default()
    };
    let builtin = registry();
    let ignore_missing =
        opts.has("-ignore-missing-schemas") || opts.has("--ignore-missing-schemas");
    let summary = opts.has("-summary") || opts.has("--summary");
    let json_out = opts.output.as_deref() == Some("json");
    let mut results: Vec<Value> = Vec::new();
    let mut invalid = 0;
    let mut valid = 0;
    let mut skipped = 0;
    for manifest in &manifests {
        let kind = manifest.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let api = manifest
            .get("apiVersion")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let name = obj_name(manifest);
        // apiVersion is "v1" (core) or "group/version"; match all three.
        let (group, version) = match api.rsplit_once('/') {
            Some((g, v)) => (g, v),
            None => ("", api),
        };
        let definition = definitions.values().find(|def| {
            def.get("x-kubernetes-group-version-kind")
                .and_then(|v| v.as_array())
                .map(|gvks| {
                    gvks.iter().any(|gvk| {
                        gvk.get("kind").and_then(|v| v.as_str()) == Some(kind)
                            && gvk.get("group").and_then(|v| v.as_str()).unwrap_or("") == group
                            && gvk.get("version").and_then(|v| v.as_str()) == Some(version)
                    })
                })
                .unwrap_or(false)
        });
        let is_builtin = builtin
            .iter()
            .any(|d| d.kind == kind && d.gvr.group == group && d.gvr.version == version);
        let found = definition.is_some() || (!live && is_builtin);
        let mut schema_errors = definition
            .map(|def| validate_schema(manifest, def, &definitions, ""))
            .unwrap_or_default();
        if !live && is_builtin {
            // Basic offline field checks.
            const ROOT: &[&str] = &[
                "apiVersion",
                "kind",
                "metadata",
                "spec",
                "data",
                "stringData",
                "type",
                "status",
                "immutable",
                "binaryData",
                "subjects",
                "roleRef",
                "rules",
                "aggregationRule",
                "webhooks",
                "provisioner",
                "parameters",
                "reclaimPolicy",
                "volumeBindingMode",
                "allowVolumeExpansion",
                "mountOptions",
                "secrets",
                "imagePullSecrets",
                "automountServiceAccountToken",
                "labels",
                "annotations",
            ];
            if let Some(obj) = manifest.as_object() {
                for k in obj.keys() {
                    if !ROOT.contains(&k.as_str()) {
                        schema_errors.push(format!("unknown field {k}"));
                    }
                }
            }
            if let Some(meta) = manifest.get("metadata") {
                if !meta.is_object() {
                    schema_errors.push("metadata must be object".into());
                }
            }
            match kind {
                "Deployment" | "StatefulSet" | "DaemonSet" | "ReplicaSet" => {
                    if manifest.pointer("/spec/template").is_none() {
                        schema_errors.push("spec.template required".into());
                    }
                    if let Some(r) = manifest.pointer("/spec/replicas") {
                        if !r.is_u64() {
                            schema_errors.push("spec.replicas must be non-negative integer".into());
                        }
                    }
                }
                "Pod" => {
                    if manifest
                        .pointer("/spec/containers")
                        .and_then(|v| v.as_array())
                        .map(|a| a.is_empty())
                        .unwrap_or(true)
                    {
                        schema_errors.push("spec.containers required".into());
                    }
                }
                "Service" => {
                    if manifest.pointer("/spec/ports").is_none()
                        && manifest.pointer("/spec/type").and_then(|v| v.as_str())
                            != Some("ExternalName")
                    {
                        schema_errors.push("spec.ports required".into());
                    }
                }
                "ConfigMap" | "Secret" => {
                    for f in ["data", "stringData", "binaryData"] {
                        if let Some(d) = manifest.get(f) {
                            if !d.is_object() {
                                schema_errors.push(format!("{f} must be object"));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let (status, detail) = if kind.is_empty() || api.is_empty() {
            invalid += 1;
            ("INVALID", "missing apiVersion/kind".to_string())
        } else if !schema_errors.is_empty() {
            invalid += 1;
            ("INVALID", schema_errors.join("; "))
        } else if !found && ignore_missing {
            skipped += 1;
            ("skipped", format!("unknown kind {api} {kind}"))
        } else if !found {
            invalid += 1;
            ("INVALID", format!("unknown kind {api} {kind}"))
        } else if manifest.pointer("/metadata/name").is_none()
            && manifest.pointer("/metadata/generateName").is_none()
        {
            invalid += 1;
            ("INVALID", "metadata.name required".to_string())
        } else {
            valid += 1;
            ("valid", String::new())
        };
        if json_out {
            results.push(json!({
                "kind": kind, "name": name, "apiVersion": api,
                "status": status, "detail": detail,
            }));
        } else if detail.is_empty() {
            println!(
                "{}/{} - {status}",
                crate::ui::clean_text(kind),
                crate::ui::clean_text(name)
            );
        } else {
            println!(
                "{}/{} - {status}: {}",
                crate::ui::clean_text(kind),
                crate::ui::clean_text(name),
                crate::ui::clean_text(&detail)
            );
        }
    }
    if json_out {
        println!("{}", serde_json::to_string_pretty(&results)?);
    }
    if summary {
        println!(
            "Summary: {} valid, {} invalid, {} skipped",
            valid, invalid, skipped
        );
    }
    if invalid > 0 {
        bail!("error: {invalid} invalid manifest(s)");
    }
    Ok(())
}

async fn cmd_kubecm(opts: &GlobalOpts) -> Result<()> {
    // kubecm: merge kubeconfig files.
    let sub = opts.rest.first().cloned().unwrap_or_default();
    match sub.as_str() {
        "merge" => {
            // Files: positional, -f/--filename (global parser), repeatable.
            // Output: -o/--output (global parser puts it in opts.output).
            let mut files: Vec<String> = Vec::new();
            let mut output: Option<String> = opts.output.clone();
            let mut iter = opts.rest[1..].iter();
            while let Some(arg) = iter.next() {
                match arg.as_str() {
                    "-f" | "--filename" => {
                        files.push(
                            iter.next().cloned().ok_or_else(|| {
                                anyhow::anyhow!("error: flag {arg} needs a value")
                            })?,
                        );
                    }
                    "-o" | "--output" => {
                        output =
                            Some(iter.next().cloned().ok_or_else(|| {
                                anyhow::anyhow!("error: flag {arg} needs a value")
                            })?);
                    }
                    _ if arg.starts_with("--output=") => {
                        output = Some(arg["--output=".len()..].to_string());
                    }
                    _ if arg.starts_with("--filename=") => {
                        files.push(arg["--filename=".len()..].to_string());
                    }
                    _ if arg.starts_with('-') => {
                        bail!("error: unknown flag {arg} for kubecm merge");
                    }
                    _ => files.push(arg.clone()),
                }
            }
            files.extend(opts.filename.iter().cloned());
            if files.is_empty() {
                bail!("error: kubecm merge <files...>");
            }
            let mut merged = json!({
                "apiVersion": "v1", "kind": "Config",
                "clusters": [], "contexts": [], "users": []
            });
            // Insert entry, renaming on collision with different content
            // (identical entries dedupe). Returns the final name so
            // context references can be rewired to the right credentials.
            fn insert_entry(merged: &mut Value, section: &str, entry: &Value) -> String {
                let name = entry
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let target = merged[section].as_array_mut().unwrap();
                if let Some(existing) = target
                    .iter()
                    .find(|e| e.get("name").and_then(|v| v.as_str()) == Some(name.as_str()))
                {
                    if existing == entry {
                        return name;
                    }
                    let mut n = 1;
                    loop {
                        let candidate = format!("{name}-{n}");
                        if !target.iter().any(|e| {
                            e.get("name").and_then(|v| v.as_str()) == Some(candidate.as_str())
                        }) {
                            let mut renamed = entry.clone();
                            renamed["name"] = Value::String(candidate.clone());
                            eprintln!(
                                "warning: duplicate {section} entry \"{name}\" renamed to \"{candidate}\""
                            );
                            target.push(renamed);
                            return candidate;
                        }
                        n += 1;
                    }
                }
                target.push(entry.clone());
                name
            }
            for file in &files {
                let text = std::fs::read_to_string(file)?;
                let value: Value = serde_yaml_ng::from_str(&text)?;
                if !value.is_object() {
                    bail!("error: {file} is not a kubeconfig mapping");
                }
                for section in ["clusters", "contexts", "users"] {
                    if let Some(raw) = value.get(section)
                        && !raw.is_array()
                    {
                        bail!("error: {file}: {section} is not a list");
                    }
                }
                // Clusters/users first, recording renames for contexts.
                let mut renames: std::collections::HashMap<(&str, String), String> =
                    std::collections::HashMap::new();
                for section in ["clusters", "users"] {
                    if let Some(entries) = value.get(section).and_then(|v| v.as_array()) {
                        for entry in entries {
                            let orig = entry
                                .get("name")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let final_name = insert_entry(&mut merged, section, entry);
                            renames.insert((section, orig), final_name);
                        }
                    }
                }
                let mut context_renames: std::collections::HashMap<String, String> =
                    std::collections::HashMap::new();
                if let Some(entries) = value.get("contexts").and_then(|v| v.as_array()) {
                    for entry in entries {
                        let mut entry = entry.clone();
                        for (field, section) in [("cluster", "clusters"), ("user", "users")] {
                            if let Some(ref_name) = entry
                                .pointer(&format!("/context/{field}"))
                                .and_then(|v| v.as_str())
                                && let Some(final_name) =
                                    renames.get(&(section, ref_name.to_string()))
                            {
                                entry["context"][field] = Value::String(final_name.clone());
                            }
                        }
                        let orig = entry
                            .get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        let final_name = insert_entry(&mut merged, "contexts", &entry);
                        context_renames.insert(orig, final_name);
                    }
                }
                if merged.get("current-context").is_none()
                    && let Some(current) = value.get("current-context").and_then(|v| v.as_str())
                {
                    let current = context_renames
                        .get(current)
                        .cloned()
                        .unwrap_or_else(|| current.to_string());
                    merged["current-context"] = Value::String(current);
                }
            }
            let yaml = serde_yaml_ng::to_string(&merged)?;
            if let Some(path) = output {
                // Credentials: write 0600, atomically via temp + rename.
                let tmp = format!("{path}.tmp-{}", std::process::id());
                {
                    use std::io::Write;
                    let mut options = std::fs::OpenOptions::new();
                    options.write(true).create_new(true);
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::OpenOptionsExt;
                        options.mode(0o600);
                    }
                    let mut file = options.open(&tmp)?;
                    file.write_all(yaml.as_bytes())?;
                    file.sync_all()?;
                }
                std::fs::rename(&tmp, &path)?;
                eprintln!("merged kubeconfig written to {path}");
            } else {
                eprintln!(
                    "warning: merged kubeconfig below includes credentials; treat stdout as secret"
                );
                print!("{yaml}");
            }
            Ok(())
        }
        _ => bail!("error: kubecm subcommands: merge"),
    }
}

async fn helm_releases(
    client: &crate::client::KubeClient,
    namespace: Option<&str>,
) -> Result<Vec<Value>> {
    let def = resolve_def(client, "secrets").await?;
    let secrets = client
        .list_label_selector(&def.gvr, namespace, "owner=helm")
        .await
        .unwrap_or_default();
    let mut releases = Vec::new();
    for secret in secrets {
        let data = secret
            .pointer("/data/release")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        // secret data is base64 of the payload string
        let payload = String::from_utf8_lossy(&crate::helm::b64_decode(data)).to_string();
        if let Some(release) = crate::helm::decode_release_payload(payload.trim()) {
            let secret_name = secret
                .pointer("/metadata/name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let secret_ns = secret
                .pointer("/metadata/namespace")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let label_owner = secret
                .pointer("/metadata/labels/owner")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let rel_name = release.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let rel_ns = release
                .get("namespace")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let rel_version = release.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
            let expected = format!("sh.helm.release.v1.{rel_name}.v{rel_version}");
            if label_owner == "helm" && secret_name == expected && secret_ns == rel_ns {
                releases.push(release);
            }
        }
    }
    releases.sort_by_key(|r| r.get("version").and_then(|v| v.as_u64()).unwrap_or(0));
    Ok(releases)
}

fn helm_latest(releases: &[Value], name: &str) -> Option<Value> {
    releases
        .iter()
        .filter(|r| r.get("name").and_then(|v| v.as_str()) == Some(name))
        .max_by_key(|r| r.get("version").and_then(|v| v.as_u64()).unwrap_or(0))
        .cloned()
}

async fn helm_store_release(client: &crate::client::KubeClient, release: &Value) -> Result<()> {
    let name = release.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let namespace = release
        .get("namespace")
        .and_then(|v| v.as_str())
        .unwrap_or("default");
    let version = release.get("version").and_then(|v| v.as_u64()).unwrap_or(1);
    let status = release
        .pointer("/info/status")
        .and_then(|v| v.as_str())
        .unwrap_or("deployed");
    let payload = crate::helm::release_payload(release);
    let secret = json!({
        "apiVersion": "v1",
        "kind": "Secret",
        "metadata": {
            "name": format!("sh.helm.release.v1.{name}.v{version}"),
            "namespace": namespace,
            "labels": {
                "owner": "helm",
                "name": name,
                "status": status,
                "version": version.to_string(),
            }
        },
        "type": "helm.sh/release.v1",
        "data": {"release": crate::helm::b64_encode(payload.as_bytes())}
    });
    let def = resolve_def(client, "secrets").await?;
    let _ = client
        .delete(
            &def.gvr,
            Some(namespace),
            &format!("sh.helm.release.v1.{name}.v{version}"),
        )
        .await;
    client.create(&def.gvr, Some(namespace), secret).await?;
    Ok(())
}

fn split_set_pairs(pair: &str) -> Vec<String> {
    // Split on commas not inside {list} and not escaped with \,
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut chars = pair.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' => {
                if let Some(next) = chars.next() {
                    if next == ',' {
                        cur.push(',');
                    } else {
                        cur.push(c);
                        cur.push(next);
                    }
                }
            }
            '{' => {
                depth += 1;
                cur.push(c);
            }
            '}' => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn parse_set_value(raw: &str) -> Value {
    if raw.starts_with('{') && raw.ends_with('}') && raw.len() >= 2 {
        return Value::Array(
            split_set_pairs(&raw[1..raw.len() - 1])
                .iter()
                .map(|item| parse_set_value(item))
                .collect(),
        );
    }
    serde_yaml_ng::from_str(raw).unwrap_or(Value::String(raw.into()))
}

fn helm_user_values(opts: &GlobalOpts) -> Result<Value> {
    let mut values = json!({});
    // -f is parsed into opts.filename by the global parser.
    for file in opts
        .flag_all("--values")
        .into_iter()
        .chain(opts.filename.iter().cloned())
    {
        let text = std::fs::read_to_string(&file)
            .map_err(|e| anyhow::anyhow!("Error: open {file}: {e}"))?;
        let overlay: Value = serde_yaml_ng::from_str(&text)?;
        values = crate::helm::merge_values(&values, &overlay);
    }
    for pair in opts.flag_all("--set") {
        for item in split_set_pairs(&pair) {
            if let Some((key, value)) = item.split_once('=') {
                crate::helm::set_value_parsed(&mut values, key, parse_set_value(value));
            }
        }
    }
    for pair in opts
        .flag_all("--set-string")
        .into_iter()
        .chain(opts.flag_all("--set-literal"))
    {
        for item in split_set_pairs(&pair) {
            if let Some((key, value)) = item.split_once('=') {
                crate::helm::set_value_parsed(&mut values, key, Value::String(value.into()));
            }
        }
    }
    for pair in opts.flag_all("--set-json") {
        for item in split_set_pairs(&pair) {
            if let Some((key, value)) = item.split_once('=') {
                let parsed: Value = serde_json::from_str(value)
                    .map_err(|e| anyhow::anyhow!("Error: --set-json {key}: {e}"))?;
                crate::helm::set_value_parsed(&mut values, key, parsed);
            }
        }
    }
    for pair in opts.flag_all("--set-file") {
        for item in split_set_pairs(&pair) {
            if let Some((key, file)) = item.split_once('=') {
                let content = std::fs::read_to_string(file)
                    .map_err(|e| anyhow::anyhow!("Error: open {file}: {e}"))?;
                crate::helm::set_value_parsed(&mut values, key, Value::String(content));
            }
        }
    }
    Ok(values)
}

fn helm_values(opts: &GlobalOpts, chart: &crate::helm::Chart) -> Result<Value> {
    helm_values_with_base(opts, chart, None)
}

fn helm_values_with_base(
    opts: &GlobalOpts,
    chart: &crate::helm::Chart,
    base: Option<Value>,
) -> Result<Value> {
    let mut values = chart.values.clone();
    if let Some(base) = base {
        values = crate::helm::merge_values(&values, &base);
    }
    values = crate::helm::merge_values(&values, &helm_user_values(opts)?);
    if let Some(schema) = &chart.values_schema {
        let definitions = schema
            .get("$defs")
            .or_else(|| schema.get("definitions"))
            .and_then(|v| v.as_object())
            .cloned()
            .unwrap_or_default();
        let errors = validate_schema(&values, schema, &definitions, "values");
        if !errors.is_empty() {
            bail!(
                "Error: values don't meet the specifications of the schema(s) in the following chart(s):\n{}:\n{}",
                chart.name,
                errors.join("\n")
            );
        }
    }
    Ok(values)
}

fn helm_apply_manifests(manifests: &[(String, String)]) -> Vec<Value> {
    let mut objects = Vec::new();
    for (_, rendered) in manifests {
        for doc in rendered.split("\n---") {
            let doc = doc.trim().trim_start_matches("---").trim();
            if doc.is_empty() {
                continue;
            }
            if let Ok(value) = serde_yaml_ng::from_str::<Value>(doc) {
                if value.is_object() && value.get("kind").is_some() {
                    objects.push(value);
                }
            }
        }
    }
    objects
}

async fn helm_load_chart_ref(chart_ref: &str) -> Result<crate::helm::Chart> {
    if chart_ref.starts_with("oci://") {
        bail!("Error: OCI chart references are not supported yet: {chart_ref}");
    }
    let path = std::path::Path::new(chart_ref);
    if path.exists() {
        return crate::helm::load_chart(path);
    }
    // repo/chart form: resolve from cached index, download tgz
    if let Some((repo, chart_name)) = chart_ref.split_once('/') {
        if valid_name(repo) && valid_name(chart_name) {
            let cache = helm_cache_dir();
            let index_text = std::fs::read_to_string(cache.join(format!("{repo}-index.yaml")))
                .map_err(|_| {
                    anyhow::anyhow!("Error: repo \"{repo}\" not found; run helm repo add/update")
                })?;
            let index: Value = serde_yaml_ng::from_str(&index_text)?;
            let entry = index
                .pointer(&format!("/entries/{chart_name}"))
                .and_then(|v| v.as_array())
                .and_then(|v| v.first())
                .ok_or_else(|| anyhow::anyhow!("Error: chart \"{chart_ref}\" not found"))?;
            let url = entry
                .get("urls")
                .and_then(|v| v.as_array())
                .and_then(|v| v.first())
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow::anyhow!("Error: chart has no download URL"))?;
            let full_url = if url.starts_with("http") {
                url.to_string()
            } else {
                // relative to repo URL from repositories.yaml
                let repos_text =
                    std::fs::read_to_string(helm_config_dir().join("repositories.yaml"))
                        .unwrap_or_default();
                let repos: Value = serde_yaml_ng::from_str(&repos_text).unwrap_or(json!({}));
                let base = repos["repositories"]
                    .as_array()
                    .and_then(|list| {
                        list.iter()
                            .find(|r| r.get("name").and_then(|v| v.as_str()) == Some(repo))
                    })
                    .and_then(|r| r.get("url").and_then(|v| v.as_str()).map(|s| s.to_string()))
                    .unwrap_or_default();
                format!(
                    "{}/{}",
                    base.trim_end_matches('/'),
                    url.trim_start_matches('/')
                )
            };
            if !full_url.starts_with("https://") {
                bail!("Error: chart URL must be https");
            }
            let tmp =
                std::env::temp_dir().join(format!("helm-{chart_name}-{}.tgz", std::process::id()));
            let status = tokio::process::Command::new("curl")
                .args([
                    "-fsSL",
                    "--max-time",
                    "120",
                    "-o",
                    &tmp.to_string_lossy(),
                    "--",
                    &full_url,
                ])
                .env_remove("KUBE_OXIDE_TOKEN")
                .status()
                .await?;
            if !status.success() {
                bail!("Error: downloading chart {chart_ref} failed");
            }
            if let Some(digest) = entry.get("digest").and_then(|v| v.as_str()) {
                let actual = sha256_hex(&std::fs::read(&tmp)?);
                if actual != digest.to_lowercase() {
                    bail!("Error: chart digest verification failed for {chart_ref}");
                }
            }
            return crate::helm::load_chart(&tmp);
        }
    }
    crate::helm::load_chart(path)
}

fn context_namespace(opts: &GlobalOpts) -> Option<String> {
    let path = kubeconfig_paths(opts)
        .into_iter()
        .next()
        .unwrap_or_default();
    let text = std::fs::read_to_string(path).ok()?;
    let config: Value = serde_yaml_ng::from_str(&text).ok()?;
    let current = opts.context.clone().or_else(|| {
        config
            .get("current-context")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
    })?;
    config
        .get("contexts")?
        .as_array()?
        .iter()
        .find(|c| c.get("name").and_then(|v| v.as_str()) == Some(current.as_str()))?
        .pointer("/context/namespace")?
        .as_str()
        .map(|s| s.to_string())
}

async fn helm_prune(
    client: &crate::client::KubeClient,
    old_manifest: &str,
    new_manifests: &[(String, String)],
    namespace: &str,
) {
    let key = |object: &Value| {
        format!(
            "{}/{}/{}",
            object.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
            object
                .pointer("/metadata/namespace")
                .and_then(|v| v.as_str())
                .unwrap_or(namespace),
            object
                .pointer("/metadata/name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
        )
    };
    let new_keys: std::collections::HashSet<String> = helm_apply_manifests(new_manifests)
        .iter()
        .map(&key)
        .collect();
    for object in helm_apply_manifests(&[("manifest".into(), old_manifest.to_string())]) {
        if new_keys.contains(&key(&object)) {
            continue;
        }
        if let Ok(def) = def_for_object(client, &object).await {
            let name = object
                .pointer("/metadata/name")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let obj_ns = object
                .pointer("/metadata/namespace")
                .and_then(|v| v.as_str())
                .or(if def.namespaced {
                    Some(namespace)
                } else {
                    None
                });
            let _ = client.delete(&def.gvr, obj_ns, name).await;
        }
    }
}

async fn cmd_helm(opts: &GlobalOpts) -> Result<()> {
    if let Some(version) = opts.flag("--kube-version") {
        unsafe { std::env::set_var("HELM_OXIDE_KUBE_VERSION", version) };
    }
    let api_versions = opts.flag_all("--api-versions");
    if !api_versions.is_empty() {
        unsafe { std::env::set_var("HELM_OXIDE_API_VERSIONS", api_versions.join(",")) };
    }
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let args: Vec<String> = positionals(&opts.rest[1.min(opts.rest.len())..]);
    let namespace = opts
        .namespace
        .clone()
        .unwrap_or_else(|| context_namespace(opts).unwrap_or_else(|| "default".into()));
    match sub.as_str() {
        "template" | "lint" | "show" => {
            let chart_path = args.last().cloned().unwrap_or_default();
            let chart = helm_load_chart_ref(&chart_path).await?;
            if sub == "show" {
                let what = if args.len() > 1 {
                    args[0].as_str()
                } else {
                    "chart"
                };
                match what {
                    "chart" => print!("{}", chart.chart_yaml),
                    "values" => print!(
                        "{}",
                        serde_yaml_ng::to_string(&chart.values).unwrap_or_default()
                    ),
                    "readme" => print!("{}", chart.readme),
                    "crds" => {
                        for crd in &chart.crds {
                            println!("---");
                            print!("{crd}");
                            if !crd.ends_with('\n') {
                                println!();
                            }
                        }
                    }
                    "all" => {
                        print!("{}", chart.chart_yaml);
                        println!("---");
                        print!(
                            "{}",
                            serde_yaml_ng::to_string(&chart.values).unwrap_or_default()
                        );
                        if !chart.readme.is_empty() {
                            println!("---");
                            print!("{}", chart.readme);
                        }
                    }
                    other => bail!("Error: unknown command \"{other}\" for \"helm show\""),
                }
                return Ok(());
            }
            let release_name = if args.len() > 1 {
                args[0].clone()
            } else {
                "release-name".into()
            };
            let values = helm_values(opts, &chart)?;
            let include_tests = sub == "template" && !opts.has("--skip-tests");
            let manifests = crate::helm::render_chart_opts(
                &chart,
                &release_name,
                &namespace,
                &values,
                1,
                false,
                include_tests,
            )?;
            if sub == "lint" {
                println!("==> Linting {}", chart_path);
                let mut errors = Vec::new();
                // SemVer version check
                let version_parts: Vec<&str> =
                    chart.version.trim_start_matches('v').split('.').collect();
                if version_parts.len() != 3
                    || version_parts
                        .iter()
                        .any(|part| part.parse::<u64>().is_err())
                {
                    errors.push(format!(
                        "[ERROR] Chart.yaml: version '{}' is not a valid SemVer",
                        chart.version
                    ));
                }
                if chart.name.is_empty() {
                    errors.push("[ERROR] Chart.yaml: name is required".into());
                }
                let dir_name = std::path::Path::new(&chart_path)
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                if !dir_name.is_empty()
                    && dir_name != chart.name
                    && !chart_path.ends_with(".tgz")
                    && !chart_path.ends_with(".tar.gz")
                {
                    println!(
                        "[WARNING] Chart.yaml: directory name ({dir_name}) and chart name ({}) must be the same",
                        chart.name
                    );
                }
                for (path, rendered) in &manifests {
                    if path.ends_with("NOTES.txt") {
                        continue;
                    }
                    for doc in rendered.split("\n---") {
                        let doc = doc.trim().trim_start_matches("---").trim();
                        if doc.is_empty() {
                            continue;
                        }
                        if let Err(e) = serde_yaml_ng::from_str::<Value>(doc) {
                            errors.push(format!("[ERROR] {path}: {e}"));
                        }
                    }
                }
                for error in &errors {
                    println!("{error}");
                }
                println!("[INFO] Chart.yaml: icon is recommended");
                if errors.is_empty() {
                    println!("\n1 chart(s) linted, 0 chart(s) failed");
                    return Ok(());
                }
                println!("\n1 chart(s) linted, 1 chart(s) failed");
                bail!("Error: 1 chart(s) linted, 1 chart(s) failed");
            }
            let show_only = opts.flag_all("--show-only");
            let output_dir = opts.flag("--output-dir");
            if opts.has("--include-crds") {
                for crd in &chart.crds {
                    println!("---");
                    print!("{crd}");
                    if !crd.ends_with('\n') {
                        println!();
                    }
                }
            }
            for (path, rendered) in manifests {
                if path.ends_with("NOTES.txt") {
                    continue;
                }
                if !show_only.is_empty()
                    && !show_only
                        .iter()
                        .any(|want| path == *want || path == format!("templates/{want}"))
                {
                    continue;
                }
                if let Some(dir) = &output_dir {
                    let out_path = std::path::Path::new(dir).join(&chart.name).join(&path);
                    if let Some(parent) = out_path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&out_path, &rendered)?;
                    println!("wrote {}", out_path.display());
                    continue;
                }
                println!("---\n# Source: {}/{path}", chart.name);
                print!("{rendered}");
                if !rendered.ends_with('\n') {
                    println!();
                }
            }
            Ok(())
        }
        "install" | "upgrade" => {
            let (release_name, chart_path) = if opts.has("--generate-name") && args.len() == 1 {
                let suffix: String = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| format!("{}", d.as_secs() % 100000))
                    .unwrap_or_default();
                (format!("release-{suffix}"), args[0].clone())
            } else if args.len() >= 2 {
                (args[0].clone(), args[1].clone())
            } else {
                bail!("error: helm {sub} requires RELEASE CHART");
            };
            let chart = helm_load_chart_ref(&chart_path).await?;
            let client = connect(opts).await?;
            let existing = helm_releases(&client, Some(&namespace)).await?;
            let latest = helm_latest(&existing, &release_name);
            let reuse_base = if opts.has("--reuse-values") {
                latest.as_ref().and_then(|r| r.get("config").cloned())
            } else {
                None
            };
            let values = helm_values_with_base(opts, &chart, reuse_base)?;
            if sub == "install" && latest.is_some() && !opts.has("--replace") {
                bail!("Error: cannot re-use a name that is still in use");
            }
            if sub == "upgrade" && latest.is_none() && !opts.has("--install") {
                bail!("Error: \"{release_name}\" has no deployed releases");
            }
            let revision = latest
                .as_ref()
                .and_then(|r| r.get("version").and_then(|v| v.as_u64()))
                .unwrap_or(0)
                + 1;
            let manifests = crate::helm::render_chart(
                &chart,
                &release_name,
                &namespace,
                &values,
                revision,
                revision > 1,
            )?;
            let notes = manifests
                .iter()
                .find(|(path, _)| path.ends_with("NOTES.txt"))
                .map(|(_, content)| content.clone())
                .unwrap_or_default();
            let mut hook_entries: Vec<Value> = Vec::new();
            let mut manifest_parts: Vec<String> = Vec::new();
            for (path, rendered) in &manifests {
                if path.ends_with("NOTES.txt") {
                    continue;
                }
                let objects = helm_apply_manifests(&[(path.clone(), rendered.clone())]);
                let is_hook = objects
                    .iter()
                    .any(|o| o.pointer("/metadata/annotations/helm.sh~1hook").is_some());
                if is_hook {
                    for object in &objects {
                        let events: Vec<Value> = object
                            .pointer("/metadata/annotations/helm.sh~1hook")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .split(',')
                            .map(|e| Value::String(e.trim().to_string()))
                            .collect();
                        hook_entries.push(json!({
                            "name": object.pointer("/metadata/name").and_then(|v| v.as_str()).unwrap_or(""),
                            "kind": object.get("kind").and_then(|v| v.as_str()).unwrap_or(""),
                            "path": path,
                            "manifest": rendered,
                            "events": events,
                        }));
                    }
                } else {
                    manifest_parts
                        .push(format!("---\n# Source: {}/{path}\n{rendered}", chart.name));
                }
            }
            let manifest_text = manifest_parts.join("\n");
            if opts.dry_run.is_some() {
                println!("{manifest_text}");
                return Ok(());
            }
            if opts.has("--create-namespace") {
                let def = resolve_def(&client, "namespaces").await?;
                let _ = client
                    .create(
                        &def.gvr,
                        None,
                        json!({
                            "apiVersion": "v1", "kind": "Namespace",
                            "metadata": {"name": namespace}
                        }),
                    )
                    .await;
            }
            for crd_text in &chart.crds {
                for object in helm_apply_manifests(&[("crd".into(), crd_text.clone())]) {
                    if let Ok(def) = def_for_object(&client, &object).await {
                        let name = object
                            .pointer("/metadata/name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string();
                        if client.get(&def.gvr, None, &name).await.is_err() {
                            let _ = client.create(&def.gvr, None, object).await;
                        }
                    }
                }
            }
            let mut apply_objects = helm_apply_manifests(&manifests);
            apply_objects.sort_by_key(|object| {
                let hook = object
                    .pointer("/metadata/annotations/helm.sh~1hook")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let hooks: Vec<&str> = hook.split(',').map(|h| h.trim()).collect();
                if hooks
                    .iter()
                    .any(|h| *h == "pre-install" || *h == "pre-upgrade")
                {
                    0
                } else if hooks
                    .iter()
                    .any(|h| *h == "post-install" || *h == "post-upgrade")
                {
                    2
                } else {
                    1
                }
            });
            for mut object in apply_objects {
                // test hooks run via `helm test`, not on install/upgrade
                let hook = object
                    .pointer("/metadata/annotations/helm.sh~1hook")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                let hooks: Vec<&str> = hook.split(',').map(|h| h.trim()).collect();
                let run_hook = if sub == "install" {
                    hooks
                        .iter()
                        .any(|h| *h == "pre-install" || *h == "post-install")
                } else {
                    hooks
                        .iter()
                        .any(|h| *h == "pre-upgrade" || *h == "post-upgrade")
                };
                if !hook.is_empty() && !run_hook {
                    continue;
                }
                let def = def_for_object(&client, &object).await?;
                if def.namespaced && object.pointer("/metadata/namespace").is_none() {
                    object["metadata"]["namespace"] = json!(namespace);
                }
                let name = object
                    .pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let obj_ns = object
                    .pointer("/metadata/namespace")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                match client.get(&def.gvr, obj_ns.as_deref(), &name).await {
                    Ok(existing_obj) => {
                        let mut updated = object.clone();
                        updated["metadata"]["resourceVersion"] = existing_obj
                            .pointer("/metadata/resourceVersion")
                            .cloned()
                            .unwrap_or(Value::Null);
                        client
                            .replace(&def.gvr, obj_ns.as_deref(), &name, updated)
                            .await?;
                    }
                    Err(_) => {
                        client
                            .create(&def.gvr, obj_ns.as_deref(), object.clone())
                            .await?;
                    }
                }
            }
            // prune resources removed since the previous revision
            if let Some(prev) = &latest {
                let old_manifest = prev.get("manifest").and_then(|v| v.as_str()).unwrap_or("");
                helm_prune(&client, old_manifest, &manifests, &namespace).await;
            }
            // mark previous superseded
            if let Some(mut prev) = latest.clone() {
                prev["info"]["status"] = json!("superseded");
                let _ = helm_store_release(&client, &prev).await;
            }
            let release = json!({
                "name": release_name,
                "namespace": namespace,
                "version": revision,
                "info": {
                    "status": "deployed",
                    "description": if revision > 1 { "Upgrade complete" } else { "Install complete" },
                    "first_deployed": chrono_now(),
                    "last_deployed": chrono_now(),
                },
                "chart": {
                    "values": chart.values,
                    "metadata": {
                        "name": chart.name,
                        "version": chart.version,
                        "appVersion": chart.app_version,
                        "description": chart.description,
                    }
                },
                "config": helm_user_values(opts).unwrap_or(json!({})),
                "manifest": manifest_text,
                "notes": notes,
                "hooks": hook_entries,
            });
            if opts.has("--wait") {
                let timeout = opts
                    .flag("--timeout")
                    .and_then(|v| v.trim_end_matches('s').parse::<u64>().ok())
                    .unwrap_or(300);
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout);
                loop {
                    let mut ready = true;
                    for object in helm_apply_manifests(&manifests) {
                        if object.get("kind").and_then(|v| v.as_str()) != Some("Deployment") {
                            continue;
                        }
                        let name = object
                            .pointer("/metadata/name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        let def = def_for_object(&client, &object).await?;
                        let live = client.get(&def.gvr, Some(&namespace), name).await?;
                        let want = live
                            .pointer("/spec/replicas")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(1);
                        let have = live
                            .pointer("/status/readyReplicas")
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0);
                        if have < want {
                            ready = false;
                        }
                    }
                    if ready {
                        break;
                    }
                    if std::time::Instant::now() > deadline {
                        if opts.has("--atomic") {
                            for object in helm_apply_manifests(&manifests).iter().rev() {
                                if let Ok(def) = def_for_object(&client, object).await {
                                    let name = object
                                        .pointer("/metadata/name")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("");
                                    let _ = client.delete(&def.gvr, Some(&namespace), name).await;
                                }
                            }
                        }
                        bail!("Error: timed out waiting for the condition");
                    }
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                }
            }
            helm_store_release(&client, &release).await?;
            println!("NAME: {release_name}");
            println!("LAST DEPLOYED: {}", chrono_now());
            println!("NAMESPACE: {namespace}");
            println!("STATUS: deployed");
            println!("REVISION: {revision}");
            let notes = release.get("notes").and_then(|v| v.as_str()).unwrap_or("");
            if !notes.trim().is_empty() {
                println!("NOTES:\n{notes}");
            }
            Ok(())
        }
        "uninstall" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(latest) = helm_latest(&releases, &release_name) else {
                bail!("Error: uninstall: Release not loaded: {release_name}: release: not found");
            };
            let manifest = latest
                .get("manifest")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let objects = helm_apply_manifests(&[("manifest".into(), manifest.to_string())]);
            if opts.dry_run.is_some() {
                println!("release \"{release_name}\" uninstalled (dry run)");
                return Ok(());
            }
            for object in objects.iter().rev() {
                if let Ok(def) = def_for_object(&client, object).await {
                    let name = object
                        .pointer("/metadata/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let obj_ns = object
                        .pointer("/metadata/namespace")
                        .and_then(|v| v.as_str());
                    let _ = client.delete(&def.gvr, obj_ns, name).await;
                }
            }
            if opts.has("--keep-history") {
                let mut kept = latest.clone();
                kept["info"]["status"] = json!("uninstalled");
                kept["info"]["description"] = json!("Uninstallation complete");
                helm_store_release(&client, &kept).await?;
            } else {
                let def = resolve_def(&client, "secrets").await?;
                for release in releases
                    .iter()
                    .filter(|r| r.get("name").and_then(|v| v.as_str()) == Some(&release_name))
                {
                    let version = release.get("version").and_then(|v| v.as_u64()).unwrap_or(1);
                    let _ = client
                        .delete(
                            &def.gvr,
                            Some(&namespace),
                            &format!("sh.helm.release.v1.{release_name}.v{version}"),
                        )
                        .await;
                }
            }
            println!("release \"{release_name}\" uninstalled");
            Ok(())
        }
        "list" | "ls" => {
            let client = connect(opts).await?;
            let releases = helm_releases(
                &client,
                if opts.all_namespaces {
                    None
                } else {
                    Some(&namespace)
                },
            )
            .await?;
            let mut names: Vec<String> = releases
                .iter()
                .filter_map(|r| {
                    r.get("name")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string())
                })
                .collect();
            names.sort();
            names.dedup();
            let mut rows = Vec::new();
            for name in names {
                if let Some(release) = helm_latest(&releases, &name) {
                    rows.push(vec![
                        name,
                        release
                            .get("namespace")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        release
                            .get("version")
                            .map(|v| v.to_string())
                            .unwrap_or_default(),
                        release
                            .pointer("/info/last_deployed")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        release
                            .pointer("/info/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        format!(
                            "{}-{}",
                            release
                                .pointer("/chart/metadata/name")
                                .and_then(|v| v.as_str())
                                .unwrap_or(""),
                            release
                                .pointer("/chart/metadata/version")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                        ),
                        release
                            .pointer("/chart/metadata/appVersion")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                    ]);
                }
            }
            if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
                let items: Vec<Value> = rows
                    .iter()
                    .map(|row| {
                        json!({
                            "name": row[0], "namespace": row[1],
                            "revision": row[2], "updated": row[3],
                            "status": row[4], "chart": row[5], "app_version": row[6],
                        })
                    })
                    .collect();
                if opts.output.as_deref() == Some("json") {
                    println!("{}", serde_json::to_string_pretty(&items)?);
                } else {
                    print!("{}", serde_yaml_ng::to_string(&Value::Array(items))?);
                }
                return Ok(());
            }
            print_table(
                &[
                    "NAME".into(),
                    "NAMESPACE".into(),
                    "REVISION".into(),
                    "UPDATED".into(),
                    "STATUS".into(),
                    "CHART".into(),
                    "APP VERSION".into(),
                ],
                &rows,
                false,
            );
            Ok(())
        }
        "history" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let rows: Vec<Vec<String>> = releases
                .iter()
                .filter(|r| r.get("name").and_then(|v| v.as_str()) == Some(&release_name))
                .map(|r| {
                    vec![
                        r.get("version").map(|v| v.to_string()).unwrap_or_default(),
                        r.pointer("/info/last_deployed")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        r.pointer("/info/status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        format!(
                            "{}-{}",
                            r.pointer("/chart/metadata/name")
                                .and_then(|v| v.as_str())
                                .unwrap_or(""),
                            r.pointer("/chart/metadata/version")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                        ),
                        r.pointer("/chart/metadata/appVersion")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                        r.pointer("/info/description")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .into(),
                    ]
                })
                .collect();
            print_table(
                &[
                    "REVISION".into(),
                    "UPDATED".into(),
                    "STATUS".into(),
                    "CHART".into(),
                    "APP VERSION".into(),
                    "DESCRIPTION".into(),
                ],
                &rows,
                false,
            );
            Ok(())
        }
        "status" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(release) = helm_latest(&releases, &release_name) else {
                bail!("Error: release: not found");
            };
            println!("NAME: {release_name}");
            println!(
                "LAST DEPLOYED: {}",
                release
                    .pointer("/info/last_deployed")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
            println!("NAMESPACE: {namespace}");
            println!(
                "STATUS: {}",
                release
                    .pointer("/info/status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
            println!(
                "REVISION: {}",
                release
                    .get("version")
                    .map(|v| v.to_string())
                    .unwrap_or_default()
            );
            Ok(())
        }
        "get" => {
            let what = args.first().cloned().unwrap_or_default();
            let release_name = args.get(1).cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(release) = helm_latest(&releases, &release_name) else {
                bail!("Error: release: not found");
            };
            match what.as_str() {
                "manifest" => print!(
                    "{}",
                    release
                        .get("manifest")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                ),
                "values" => {
                    let config = release.get("config").cloned().unwrap_or(json!({}));
                    let shown = if opts.has("--all") {
                        let defaults = release
                            .pointer("/chart/values")
                            .cloned()
                            .unwrap_or(json!({}));
                        crate::helm::merge_values(&defaults, &config)
                    } else {
                        config
                    };
                    print!("{}", serde_yaml_ng::to_string(&shown)?);
                }
                "notes" => print!(
                    "{}",
                    release.get("notes").and_then(|v| v.as_str()).unwrap_or("")
                ),
                "hooks" => {
                    if let Some(hooks) = release.get("hooks").and_then(|v| v.as_array()) {
                        for hook in hooks {
                            println!(
                                "---\n# Source: {}",
                                hook.get("path").and_then(|v| v.as_str()).unwrap_or("")
                            );
                            print!(
                                "{}",
                                hook.get("manifest").and_then(|v| v.as_str()).unwrap_or("")
                            );
                        }
                    }
                }
                "metadata" => {
                    let metadata = json!({
                        "name": release.get("name"),
                        "namespace": release.get("namespace"),
                        "version": release.get("version"),
                        "status": release.pointer("/info/status"),
                        "chart": release.pointer("/chart/metadata/name"),
                        "chartVersion": release.pointer("/chart/metadata/version"),
                        "appVersion": release.pointer("/chart/metadata/appVersion"),
                    });
                    print!("{}", serde_yaml_ng::to_string(&metadata)?);
                }
                "all" => {
                    print!("{}", serde_yaml_ng::to_string(&release)?);
                }
                _ => bail!("error: helm get manifest|values|notes|hooks|metadata|all RELEASE"),
            }
            Ok(())
        }
        "rollback" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let target: u64 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(latest) = helm_latest(&releases, &release_name) else {
                bail!("Error: release: not found");
            };
            let revision = latest.get("version").and_then(|v| v.as_u64()).unwrap_or(1);
            let target = if target == 0 {
                revision.saturating_sub(1)
            } else {
                target
            };
            let Some(mut rolled) = releases
                .iter()
                .find(|r| {
                    r.get("name").and_then(|v| v.as_str()) == Some(&release_name)
                        && r.get("version").and_then(|v| v.as_u64()) == Some(target)
                })
                .cloned()
            else {
                bail!("Error: release: not found");
            };
            let manifest = rolled
                .get("manifest")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            for mut object in helm_apply_manifests(&[("manifest".into(), manifest.clone())]) {
                let def = def_for_object(&client, &object).await?;
                if def.namespaced && object.pointer("/metadata/namespace").is_none() {
                    object["metadata"]["namespace"] = json!(namespace);
                }
                let name = object
                    .pointer("/metadata/name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let obj_ns = object
                    .pointer("/metadata/namespace")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                match client.get(&def.gvr, obj_ns.as_deref(), &name).await {
                    Ok(existing_obj) => {
                        object["metadata"]["resourceVersion"] = existing_obj
                            .pointer("/metadata/resourceVersion")
                            .cloned()
                            .unwrap_or(Value::Null);
                        client
                            .replace(&def.gvr, obj_ns.as_deref(), &name, object.clone())
                            .await?;
                    }
                    Err(_) => {
                        client
                            .create(&def.gvr, obj_ns.as_deref(), object.clone())
                            .await?;
                    }
                }
            }
            let current_manifest = latest
                .get("manifest")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            helm_prune(
                &client,
                &current_manifest,
                &[("manifest".into(), manifest.clone())],
                &namespace,
            )
            .await;
            let mut prev = latest.clone();
            prev["info"]["status"] = json!("superseded");
            let _ = helm_store_release(&client, &prev).await;
            rolled["version"] = json!(revision + 1);
            rolled["info"]["status"] = json!("deployed");
            rolled["info"]["description"] = json!(format!("Rollback to {target}"));
            rolled["info"]["last_deployed"] = json!(chrono_now());
            helm_store_release(&client, &rolled).await?;
            println!("Rollback was a success! Happy Helming!");
            Ok(())
        }
        "repo" => cmd_helm_repo(opts).await,
        "search" => cmd_helm_search(opts).await,
        "package" => {
            let chart_path = args.first().cloned().unwrap_or_default();
            let chart = helm_load_chart_ref(&chart_path).await?;
            if !valid_name(&chart.name)
                || chart.version.contains('/')
                || chart.version.contains("..")
            {
                bail!("error: invalid chart name or version");
            }
            let filename = format!("{}-{}.tgz", chart.name, chart.version);
            let out = match opts.flag("-d").or_else(|| opts.flag("--destination")) {
                Some(dir) => {
                    std::fs::create_dir_all(&dir)?;
                    format!("{}/{filename}", dir.trim_end_matches('/'))
                }
                None => filename,
            };
            let file = std::fs::File::create(&out)?;
            let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
            let mut tar = tar::Builder::new(gz);
            tar.append_dir_all(&chart.name, &chart_path)?;
            tar.finish()?;
            println!("Successfully packaged chart and saved it to: {out}");
            Ok(())
        }
        "env" => {
            println!("HELM_BIN=\"helm\"");
            println!(
                "HELM_CACHE_HOME=\"{}\"",
                helm_cache_dir()
                    .parent()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default()
            );
            println!("HELM_CONFIG_HOME=\"{}\"", helm_config_dir().display());
            println!("HELM_DATA_HOME=\"{}\"", helm_data_dir().display());
            println!("HELM_DEBUG=\"false\"");
            println!("HELM_NAMESPACE=\"{namespace}\"");
            Ok(())
        }
        "help" => {
            println!(
                "helm-oxide: Rust port of Helm (compatible subset)\n\nCommands:\n  template, lint, show, install, upgrade, uninstall, list, history,\n  status, get, rollback, repo, search, package, version, env,\n  create, pull, dependency, test, completion, help"
            );
            Ok(())
        }
        "completion" => {
            let shell = args.first().map(|s| s.as_str()).unwrap_or("bash");
            println!("# helm-oxide completion for {shell}");
            println!(
                "# commands: template lint show install upgrade uninstall list history status get rollback repo search package version env create pull dependency test"
            );
            Ok(())
        }
        "create" => {
            let name = args.first().cloned().unwrap_or_default();
            if !valid_name(&name) {
                bail!("error: helm create NAME");
            }
            let dir = std::path::Path::new(&name);
            std::fs::create_dir_all(dir.join("templates/tests"))?;
            std::fs::create_dir_all(dir.join("charts"))?;
            std::fs::write(
                dir.join("Chart.yaml"),
                format!(
                    "apiVersion: v2\nname: {name}\ndescription: A Helm chart for Kubernetes\ntype: application\nversion: 0.1.0\nappVersion: \"1.16.0\"\n"
                ),
            )?;
            std::fs::write(dir.join("values.yaml"), "replicaCount: 1\n")?;
            std::fs::write(
                dir.join("templates/configmap.yaml"),
                "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Release.Name }}-config\ndata:\n  replicaCount: {{ .Values.replicaCount | quote }}\n",
            )?;
            std::fs::write(
                dir.join("templates/NOTES.txt"),
                "Thank you for installing {{ .Chart.Name }}.\n",
            )?;
            std::fs::write(dir.join(".helmignore"), ".DS_Store\n.git/\n*.swp\n")?;
            println!("Creating {name}");
            Ok(())
        }
        "pull" => {
            let chart_ref = args.first().cloned().unwrap_or_default();
            if chart_ref.starts_with("oci://") {
                bail!("Error: OCI chart references are not supported yet: {chart_ref}");
            }
            let chart = helm_load_chart_ref(&chart_ref).await?;
            let dest = opts
                .flag("-d")
                .or_else(|| opts.flag("--destination"))
                .unwrap_or_else(|| ".".into());
            std::fs::create_dir_all(&dest)?;
            if opts.has("--untar") {
                let out = std::path::Path::new(&dest).join(&chart.name);
                std::fs::create_dir_all(out.join("templates"))?;
                std::fs::write(out.join("Chart.yaml"), &chart.chart_yaml)?;
                std::fs::write(
                    out.join("values.yaml"),
                    serde_yaml_ng::to_string(&chart.values).unwrap_or_default(),
                )?;
                for (path, content) in &chart.templates {
                    let target = out.join(path);
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(target, content)?;
                }
                println!("Untarred chart to {dest}");
            } else {
                let filename = format!("{}-{}.tgz", chart.name, chart.version);
                let out = format!("{}/{filename}", dest.trim_end_matches('/'));
                let file = std::fs::File::create(&out)?;
                let gz = flate2::write::GzEncoder::new(file, flate2::Compression::default());
                let mut tar = tar::Builder::new(gz);
                tar.append_dir_all(&chart.name, &chart.dir)?;
                tar.finish()?;
                println!("Downloaded chart to {out}");
            }
            Ok(())
        }
        "dependency" | "dependencies" => {
            let action = args.first().map(|s| s.as_str()).unwrap_or("list");
            let chart_path = args.get(1).cloned().unwrap_or_else(|| ".".into());
            let chart = helm_load_chart_ref(&chart_path).await?;
            let chart_yaml: Value = serde_yaml_ng::from_str(&chart.chart_yaml).unwrap_or(json!({}));
            let deps = chart_yaml
                .get("dependencies")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            match action {
                "list" => {
                    let rows: Vec<Vec<String>> = deps
                        .iter()
                        .map(|dep| {
                            let name = dep.get("name").and_then(|v| v.as_str()).unwrap_or("");
                            let present = chart.dir.join("charts").join(name).exists();
                            vec![
                                name.into(),
                                dep.get("version")
                                    .map(crate::helm::value_to_string)
                                    .unwrap_or_default(),
                                dep.get("repository")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .into(),
                                if present {
                                    "ok".into()
                                } else {
                                    "missing".into()
                                },
                            ]
                        })
                        .collect();
                    print_table(
                        &[
                            "NAME".into(),
                            "VERSION".into(),
                            "REPOSITORY".into(),
                            "STATUS".into(),
                        ],
                        &rows,
                        false,
                    );
                    Ok(())
                }
                "update" | "build" => {
                    let mut missing = Vec::new();
                    for dep in &deps {
                        let name = dep.get("name").and_then(|v| v.as_str()).unwrap_or("");
                        if !chart.dir.join("charts").join(name).exists() {
                            missing.push(name.to_string());
                        }
                    }
                    if missing.is_empty() {
                        println!("Saving 0 charts\nDeleting outdated charts");
                        Ok(())
                    } else {
                        bail!(
                            "Error: dependencies missing in charts/: {} (remote dependency fetching not supported)",
                            missing.join(", ")
                        )
                    }
                }
                other => bail!("Error: unknown command \"{other}\" for \"helm dependency\""),
            }
        }
        "test" => {
            let release_name = args.first().cloned().unwrap_or_default();
            let client = connect(opts).await?;
            let releases = helm_releases(&client, Some(&namespace)).await?;
            let Some(release) = helm_latest(&releases, &release_name) else {
                bail!("Error: release: not found");
            };
            let hooks = release
                .get("hooks")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let tests: Vec<&Value> = hooks
                .iter()
                .filter(|hook| {
                    hook.get("events")
                        .and_then(|v| v.as_array())
                        .map(|events| events.iter().any(|e| e.as_str() == Some("test")))
                        .unwrap_or(false)
                })
                .collect();
            if tests.is_empty() {
                println!("No tests found for release {release_name}");
                return Ok(());
            }
            for hook in tests {
                let manifest = hook.get("manifest").and_then(|v| v.as_str()).unwrap_or("");
                for mut object in helm_apply_manifests(&[("test".into(), manifest.to_string())]) {
                    let def = def_for_object(&client, &object).await?;
                    if def.namespaced && object.pointer("/metadata/namespace").is_none() {
                        object["metadata"]["namespace"] = json!(namespace);
                    }
                    let name = object
                        .pointer("/metadata/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let obj_ns = object
                        .pointer("/metadata/namespace")
                        .and_then(|v| v.as_str())
                        .map(|s| s.to_string());
                    let _ = client.delete(&def.gvr, obj_ns.as_deref(), &name).await;
                    client.create(&def.gvr, obj_ns.as_deref(), object).await?;
                    println!("NAME: {name}\nSTATUS: created");
                }
            }
            Ok(())
        }
        "registry" | "plugin" | "verify" => {
            bail!("Error: helm {sub} is not supported yet")
        }
        "version" => {
            println!(
                "version.BuildInfo{{Version:\"v{}\", GitCommit:\"\", GoVersion:\"rust\"}}",
                env!("CARGO_PKG_VERSION")
            );
            Ok(())
        }
        _ => bail!(
            "error: helm subcommands: template, lint, show, install, upgrade, uninstall, list, history, status, get, rollback, repo, search, package, version, env, create, pull, dependency, test, completion, help"
        ),
    }
}

fn helm_config_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("HELM_CONFIG_HOME") {
        return std::path::PathBuf::from(dir);
    }
    let base = std::env::var("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config")
        });
    base.join("helm")
}

fn helm_cache_dir() -> std::path::PathBuf {
    std::env::var("HELM_CACHE_HOME")
        .map(|d| std::path::PathBuf::from(d).join("repository"))
        .unwrap_or_else(|_| helm_config_dir().join("repository"))
}

fn helm_data_dir() -> std::path::PathBuf {
    if let Ok(dir) = std::env::var("HELM_DATA_HOME") {
        return std::path::PathBuf::from(dir);
    }
    let base = std::env::var("XDG_DATA_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".local/share")
        });
    base.join("helm")
}

async fn cmd_helm_repo(opts: &GlobalOpts) -> Result<()> {
    let sub = opts.rest.get(1).cloned().unwrap_or_default();
    let args: Vec<String> = positionals(&opts.rest[2.min(opts.rest.len())..]);
    let dir = helm_config_dir();
    std::fs::create_dir_all(&dir)?;
    let file = dir.join("repositories.yaml");
    let mut repos: Value = std::fs::read_to_string(&file)
        .ok()
        .and_then(|t| serde_yaml_ng::from_str(&t).ok())
        .unwrap_or(json!({"apiVersion": "", "generated": "", "repositories": []}));
    match sub.as_str() {
        "add" => {
            if args.len() < 2 {
                bail!("error: helm repo add NAME URL");
            }
            let (name, url) = (args[0].clone(), args[1].clone());
            if !valid_name(&name) {
                bail!("error: invalid repository name");
            }
            let existing_url = repos["repositories"]
                .as_array()
                .and_then(|list| {
                    list.iter()
                        .find(|r| r.get("name").and_then(|v| v.as_str()) == Some(&name))
                })
                .and_then(|r| r.get("url").and_then(|v| v.as_str()).map(|s| s.to_string()));
            if let Some(existing) = existing_url {
                if existing != url && !opts.has("--force-update") {
                    bail!(
                        "Error: repository name ({name}) already exists, please specify a different name"
                    );
                }
                if existing == url {
                    println!("\"{name}\" already exists with the same configuration, skipping");
                    return Ok(());
                }
            }
            let index = fetch_text(&format!("{}/index.yaml", url.trim_end_matches('/'))).await?;
            let _: Value = serde_yaml_ng::from_str(&index).map_err(|_| {
                anyhow::anyhow!("Error: looks like \"{url}\" is not a valid chart repository")
            })?;
            let cache = dir.join("repository");
            std::fs::create_dir_all(&cache)?;
            std::fs::write(cache.join(format!("{name}-index.yaml")), &index)?;
            let list = repos["repositories"].as_array_mut().unwrap();
            list.retain(|r| r.get("name").and_then(|v| v.as_str()) != Some(&name));
            list.push(json!({"name": name, "url": url}));
            std::fs::write(&file, serde_yaml_ng::to_string(&repos)?)?;
            println!("\"{name}\" has been added to your repositories");
            Ok(())
        }
        "list" => {
            let rows: Vec<Vec<String>> = repos["repositories"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .map(|r| {
                            vec![
                                r.get("name").and_then(|v| v.as_str()).unwrap_or("").into(),
                                r.get("url").and_then(|v| v.as_str()).unwrap_or("").into(),
                            ]
                        })
                        .collect()
                })
                .unwrap_or_default();
            if rows.is_empty() {
                bail!("Error: no repositories to show");
            }
            if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
                let items: Vec<Value> = rows
                    .iter()
                    .map(|row| json!({"name": row[0], "url": row[1]}))
                    .collect();
                if opts.output.as_deref() == Some("json") {
                    println!("{}", serde_json::to_string_pretty(&items)?);
                } else {
                    print!("{}", serde_yaml_ng::to_string(&Value::Array(items))?);
                }
                return Ok(());
            }
            print_table(&["NAME".into(), "URL".into()], &rows, false);
            Ok(())
        }
        "update" => {
            let cache = dir.join("repository");
            std::fs::create_dir_all(&cache)?;
            println!("Hang tight while we grab the latest from your chart repositories...");
            if let Some(list) = repos["repositories"].as_array() {
                for repo in list {
                    let name = repo.get("name").and_then(|v| v.as_str()).unwrap_or("");
                    let url = repo.get("url").and_then(|v| v.as_str()).unwrap_or("");
                    match fetch_text(&format!("{}/index.yaml", url.trim_end_matches('/'))).await {
                        Ok(index) => {
                            std::fs::write(cache.join(format!("{name}-index.yaml")), index)?;
                            println!(
                                "...Successfully got an update from the \"{name}\" chart repository"
                            );
                        }
                        Err(e) => println!(
                            "...Unable to get an update from the \"{name}\" chart repository:\n\t{e}"
                        ),
                    }
                }
            }
            println!("Update Complete. ⎈Happy Helming!⎈");
            Ok(())
        }
        "remove" => {
            let name = args.first().cloned().unwrap_or_default();
            let exists = repos["repositories"]
                .as_array()
                .map(|list| {
                    list.iter()
                        .any(|r| r.get("name").and_then(|v| v.as_str()) == Some(&name))
                })
                .unwrap_or(false);
            if !exists {
                bail!("Error: no repo named \"{name}\" found");
            }
            if let Some(list) = repos["repositories"].as_array_mut() {
                list.retain(|r| r.get("name").and_then(|v| v.as_str()) != Some(&name));
            }
            std::fs::write(&file, serde_yaml_ng::to_string(&repos)?)?;
            println!("\"{name}\" has been removed from your repositories");
            Ok(())
        }
        _ => bail!("error: helm repo add|list|update|remove"),
    }
}

async fn fetch_text(url: &str) -> Result<String> {
    let output = tokio::process::Command::new("curl")
        .args([
            "-fsSL",
            "--proto",
            "=https,http",
            "--max-time",
            "30",
            "--",
            url,
        ])
        .output()
        .await?;
    if !output.status.success() {
        bail!(
            "error: fetching {url}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

async fn cmd_helm_search(opts: &GlobalOpts) -> Result<()> {
    if opts.rest.get(1).map(|s| s.as_str()) == Some("hub") {
        bail!("Error: search hub is not supported (Artifact Hub); use search repo");
    }
    let keyword = positionals(&opts.rest[2.min(opts.rest.len())..])
        .first()
        .cloned()
        .unwrap_or_default()
        .to_lowercase();
    let cache = helm_cache_dir();
    let mut rows = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&cache) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            let Some(repo) = name.strip_suffix("-index.yaml") else {
                continue;
            };
            let Ok(text) = std::fs::read_to_string(entry.path()) else {
                continue;
            };
            let Ok(index) = serde_yaml_ng::from_str::<Value>(&text) else {
                continue;
            };
            if let Some(entries) = index.get("entries").and_then(|v| v.as_object()) {
                for (chart, versions) in entries {
                    if !keyword.is_empty() && !chart.to_lowercase().contains(&keyword) {
                        continue;
                    }
                    if let Some(latest) = versions.as_array().and_then(|v| v.first()) {
                        rows.push(vec![
                            format!("{repo}/{chart}"),
                            latest
                                .get("version")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .into(),
                            latest
                                .get("appVersion")
                                .map(crate::helm::value_to_string)
                                .unwrap_or_default(),
                            latest
                                .get("description")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .into(),
                        ]);
                    }
                }
            }
        }
    }
    rows.sort();
    if matches!(opts.output.as_deref(), Some("json" | "yaml")) {
        let items: Vec<Value> = rows
            .iter()
            .map(|row| {
                json!({
                    "name": row[0], "chart_version": row[1],
                    "app_version": row[2], "description": row[3],
                })
            })
            .collect();
        if opts.output.as_deref() == Some("json") {
            println!("{}", serde_json::to_string_pretty(&items)?);
        } else {
            print!("{}", serde_yaml_ng::to_string(&Value::Array(items))?);
        }
        return Ok(());
    }
    if rows.is_empty() {
        println!("No results found");
        return Ok(());
    }
    print_table(
        &[
            "NAME".into(),
            "CHART VERSION".into(),
            "APP VERSION".into(),
            "DESCRIPTION".into(),
        ],
        &rows,
        false,
    );
    Ok(())
}

fn collect_glob(dir: &std::path::Path, pattern: &str, out: &mut Vec<std::path::PathBuf>) {
    let parts: Vec<&str> = pattern.split('/').collect();
    fn walk(dir: &std::path::Path, parts: &[&str], out: &mut Vec<std::path::PathBuf>) {
        if parts.is_empty() {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if glob_match(parts[0], &name) {
                if parts.len() == 1 {
                    out.push(entry.path());
                } else if entry.path().is_dir() {
                    walk(&entry.path(), &parts[1..], out);
                }
            }
        }
    }
    walk(dir, &parts, out);
}

fn glob_match(pattern: &str, text: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == text,
        Some((prefix, suffix)) => {
            text.starts_with(prefix)
                && text.ends_with(suffix)
                && text.len() >= prefix.len() + suffix.len()
        }
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn krew_root() -> std::path::PathBuf {
    std::env::var("KREW_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| {
            std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".krew")
        })
}

async fn cmd_krew(opts: &GlobalOpts) -> Result<()> {
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let args: Vec<String> = positionals(&opts.rest[1.min(opts.rest.len())..]);
    let root = krew_root();
    let index_dir = root.join("index/default");
    match sub.as_str() {
        "index" => {
            let action = args.first().cloned().unwrap_or_default();
            match action.as_str() {
                "list" => {
                    let mut rows = Vec::new();
                    if let Ok(entries) = std::fs::read_dir(root.join("index")) {
                        let mut names: Vec<String> = entries
                            .flatten()
                            .filter(|e| e.path().is_dir())
                            .map(|e| e.file_name().to_string_lossy().to_string())
                            .collect();
                        names.sort();
                        for name in names {
                            let url = std::fs::read_to_string(
                                root.join("index").join(&name).join(".git/config"),
                            )
                            .ok()
                            .and_then(|config| {
                                config
                                    .lines()
                                    .find(|l| l.trim_start().starts_with("url ="))
                                    .map(|l| l.split('=').nth(1).unwrap_or("").trim().to_string())
                            })
                            .unwrap_or_default();
                            rows.push(vec![name, url]);
                        }
                    }
                    print_table(&["INDEX".into(), "URL".into()], &rows, false);
                    Ok(())
                }
                "add" => {
                    let name = args.get(1).cloned().unwrap_or_default();
                    let url = args.get(2).cloned().unwrap_or_default();
                    if !valid_name(&name) || name == "default" || !url.starts_with("https://") {
                        bail!("error: usage: krew index add <name> <https-url>");
                    }
                    let dir = root.join("index").join(&name);
                    if dir.exists() {
                        bail!("error: index {name} already exists");
                    }
                    std::fs::create_dir_all(root.join("index"))?;
                    let status = tokio::process::Command::new("git")
                        .args(["clone", "--depth", "1", "--", &url, &dir.to_string_lossy()])
                        .env_remove("KUBE_OXIDE_TOKEN")
                        .status()
                        .await?;
                    if !status.success() {
                        bail!("error: cloning index {name} failed");
                    }
                    println!("Added index {name}.");
                    Ok(())
                }
                "remove" => {
                    let name = args.get(1).cloned().unwrap_or_default();
                    if !valid_name(&name) || name == "default" {
                        bail!("error: cannot remove index {name}");
                    }
                    let dir = root.join("index").join(&name);
                    if !dir.exists() {
                        bail!("error: index {name} not found");
                    }
                    std::fs::remove_dir_all(&dir)?;
                    println!("Removed index {name}.");
                    Ok(())
                }
                _ => bail!("error: usage: krew index add|list|remove"),
            }
        }
        "update" => {
            std::fs::create_dir_all(root.join("index"))?;
            if index_dir.join(".git").exists() {
                let status = tokio::process::Command::new("git")
                    .args(["-C", &index_dir.to_string_lossy(), "pull", "--ff-only"])
                    .env_remove("KUBE_OXIDE_TOKEN")
                    .status()
                    .await?;
                if !status.success() {
                    bail!("error: updating krew index failed");
                }
            } else {
                let status = tokio::process::Command::new("git")
                    .args([
                        "clone",
                        "--depth",
                        "1",
                        "https://github.com/kubernetes-sigs/krew-index.git",
                        &index_dir.to_string_lossy(),
                    ])
                    .env_remove("KUBE_OXIDE_TOKEN")
                    .status()
                    .await?;
                if !status.success() {
                    bail!("error: cloning krew index failed");
                }
            }
            // also pull custom indexes
            if let Ok(entries) = std::fs::read_dir(root.join("index")) {
                for entry in entries.flatten() {
                    let dir = entry.path();
                    if dir.is_dir() && dir != index_dir && dir.join(".git").exists() {
                        let _ = tokio::process::Command::new("git")
                            .args(["-C", &dir.to_string_lossy(), "pull", "--ff-only"])
                            .env_remove("KUBE_OXIDE_TOKEN")
                            .status()
                            .await;
                    }
                }
            }
            println!("Updated the local copy of plugin index.");
            Ok(())
        }
        "search" => {
            let keyword = args
                .first()
                .cloned()
                .unwrap_or_default()
                .to_lowercase()
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            let plugins = krew_all_plugins(&root);
            let installed = krew_installed(&root);
            let mut rows = Vec::new();
            for (name, manifest) in plugins {
                if !keyword.is_empty() && !name.to_lowercase().contains(&keyword) {
                    continue;
                }
                rows.push(vec![
                    name.clone(),
                    manifest
                        .pointer("/spec/shortDescription")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .into(),
                    if installed.contains(&name) {
                        "yes".into()
                    } else {
                        "no".into()
                    },
                ]);
            }
            print_table(
                &["NAME".into(), "DESCRIPTION".into(), "INSTALLED".into()],
                &rows,
                false,
            );
            Ok(())
        }
        "info" => {
            let name = args
                .first()
                .cloned()
                .unwrap_or_default()
                .rsplit('/')
                .next()
                .unwrap_or("")
                .to_string();
            let Some(manifest) = krew_one_plugin(&root, &name) else {
                bail!("error: plugin \"{name}\" does not exist in the plugin index");
            };
            let manifest = &manifest;
            println!("NAME: {name}");
            println!(
                "VERSION: {}",
                manifest
                    .pointer("/spec/version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
            println!(
                "HOMEPAGE: {}",
                manifest
                    .pointer("/spec/homepage")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
            );
            println!("DESCRIPTION:");
            println!(
                "{}",
                manifest
                    .pointer("/spec/description")
                    .and_then(|v| v.as_str())
                    .unwrap_or(
                        manifest
                            .pointer("/spec/shortDescription")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                    )
            );
            Ok(())
        }
        "list" => {
            let installed = krew_installed(&root);
            let mut rows = Vec::new();
            for name in installed {
                let receipt = root.join(format!("receipts/{name}.yaml"));
                let version = std::fs::read_to_string(&receipt)
                    .ok()
                    .and_then(|t| serde_yaml_ng::from_str::<Value>(&t).ok())
                    .and_then(|v| {
                        v.pointer("/spec/version")
                            .and_then(|x| x.as_str())
                            .map(|s| s.to_string())
                    })
                    .unwrap_or_default();
                rows.push(vec![name, version]);
            }
            print_table(&["PLUGIN".into(), "VERSION".into()], &rows, false);
            Ok(())
        }
        "install" => {
            let name = args.first().cloned().unwrap_or_default();
            if !valid_name(&name) {
                bail!("error: invalid plugin name");
            }
            let Some(manifest_owned) = krew_one_plugin(&root, &name) else {
                bail!("error: plugin \"{name}\" does not exist in the plugin index");
            };
            let manifest = &manifest_owned;
            let platforms = manifest
                .pointer("/spec/platforms")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let os = if cfg!(target_os = "macos") {
                "darwin"
            } else {
                "linux"
            };
            let arch = if cfg!(target_arch = "aarch64") {
                "arm64"
            } else {
                "amd64"
            };
            let platform = platforms.iter().find(|p| {
                let selector = p
                    .pointer("/selector/matchLabels")
                    .cloned()
                    .unwrap_or(json!({}));
                selector
                    .get("os")
                    .and_then(|v| v.as_str())
                    .map(|v| v == os)
                    .unwrap_or(true)
                    && selector
                        .get("arch")
                        .and_then(|v| v.as_str())
                        .map(|v| v == arch)
                        .unwrap_or(true)
            });
            let Some(platform) = platform else {
                bail!("error: plugin \"{name}\" does not offer installation for {os}/{arch}");
            };
            let uri = platform.get("uri").and_then(|v| v.as_str()).unwrap_or("");
            let sha = platform
                .get("sha256")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let bin = platform
                .get("bin")
                .and_then(|v| v.as_str())
                .unwrap_or(&name)
                .to_string();
            if !uri.starts_with("https://") {
                bail!("error: plugin URI must be https");
            }
            println!("Installing plugin: {name}");
            let tmp = std::env::temp_dir().join(format!("krew-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&tmp)?;
            let archive = tmp.join("plugin.tar.gz");
            let status = tokio::process::Command::new("curl")
                .args([
                    "-fsSL",
                    "--max-time",
                    "120",
                    "-o",
                    &archive.to_string_lossy(),
                    uri,
                ])
                .env_remove("KUBE_OXIDE_TOKEN")
                .status()
                .await?;
            if !status.success() {
                bail!("error: downloading plugin failed");
            }
            if sha.len() != 64 || !sha.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("error: plugin \"{name}\" has no valid sha256 checksum");
            }
            let actual = sha256_hex(&std::fs::read(&archive)?);
            if actual != sha.to_lowercase() {
                bail!("error: checksum verification failed for plugin \"{name}\"");
            }
            let store = root.join(format!("store/{name}"));
            std::fs::create_dir_all(&store)?;
            if uri.ends_with(".zip") {
                let file = std::fs::File::open(&archive)?;
                let mut zip = zip::ZipArchive::new(file)
                    .map_err(|e| anyhow::anyhow!("error: reading plugin zip: {e}"))?;
                let mut extracted: u64 = 0;
                for i in 0..zip.len() {
                    let mut entry = zip.by_index(i)?;
                    let Some(path) = entry.enclosed_name().map(|p| p.to_path_buf()) else {
                        bail!("error: unsafe path in plugin archive");
                    };
                    if entry.is_symlink() {
                        bail!("error: links not allowed in plugin archive");
                    }
                    extracted = extracted.saturating_add(entry.size());
                    if extracted > 512 * 1024 * 1024 {
                        bail!("error: plugin archive too large");
                    }
                    let dest = store.join(&path);
                    if entry.is_dir() {
                        std::fs::create_dir_all(&dest)?;
                    } else {
                        if let Some(parent) = dest.parent() {
                            std::fs::create_dir_all(parent)?;
                        }
                        let mut out = std::fs::File::create(&dest)?;
                        let remaining = 512 * 1024 * 1024 - extracted.min(512 * 1024 * 1024);
                        let mut limited = std::io::Read::take(&mut entry, remaining + 1);
                        let copied = std::io::copy(&mut limited, &mut out)?;
                        if copied > remaining {
                            bail!("error: plugin archive too large");
                        }
                    }
                }
            } else {
                let file = std::fs::File::open(&archive)?;
                let gz = flate2::read::GzDecoder::new(file);
                let mut tar = tar::Archive::new(gz);
                let mut extracted: u64 = 0;
                for entry in tar.entries()? {
                    let mut entry = entry?;
                    let path = entry.path()?.to_path_buf();
                    if path.is_absolute() || path.components().any(|c| c.as_os_str() == "..") {
                        bail!("error: unsafe path in plugin archive");
                    }
                    let kind = entry.header().entry_type();
                    if kind.is_symlink() || kind.is_hard_link() {
                        bail!("error: links not allowed in plugin archive");
                    }
                    extracted = extracted.saturating_add(entry.header().size().unwrap_or(0));
                    if extracted > 512 * 1024 * 1024 {
                        bail!("error: plugin archive too large");
                    }
                    entry.unpack_in(&store)?;
                }
            }
            let bin_dir = root.join("bin");
            std::fs::create_dir_all(&bin_dir)?;
            let link = bin_dir.join(format!("kubectl-{}", name.replace('-', "_")));
            let _ = std::fs::remove_file(&link);
            // Honor files: from/to mappings (glob * in from).
            if let Some(files) = platform.get("files").and_then(|v| v.as_array()) {
                for mapping in files {
                    let from = mapping.get("from").and_then(|v| v.as_str()).unwrap_or("");
                    let to = mapping.get("to").and_then(|v| v.as_str()).unwrap_or(".");
                    if from.contains("..") || to.contains("..") || to.starts_with('/') {
                        continue;
                    }
                    let mut matches = Vec::new();
                    collect_glob(&store, from, &mut matches);
                    for matched in matches {
                        let dest_dir = store.join(to);
                        let _ = std::fs::create_dir_all(&dest_dir);
                        if let Some(file_name) = matched.file_name() {
                            let dest = dest_dir.join(file_name);
                            if matched != dest {
                                let _ = std::fs::rename(&matched, &dest)
                                    .or_else(|_| std::fs::copy(&matched, &dest).map(|_| ()));
                            }
                        }
                    }
                }
            }
            if bin.starts_with('/') || bin.split('/').any(|c| c == "..") {
                bail!("error: invalid plugin bin path");
            }
            let target = store.join(&bin);
            let canonical_store = store.canonicalize().unwrap_or_else(|_| store.clone());
            let canonical_target = target
                .canonicalize()
                .map_err(|_| anyhow::anyhow!("error: plugin bin \"{bin}\" not found in archive"))?;
            if !canonical_target.starts_with(&canonical_store) {
                bail!("error: plugin bin escapes plugin store");
            }
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &link)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
            }
            let receipts = root.join("receipts");
            std::fs::create_dir_all(&receipts)?;
            std::fs::write(
                receipts.join(format!("{name}.yaml")),
                serde_yaml_ng::to_string(manifest)?,
            )?;
            let _ = std::fs::remove_dir_all(&tmp);
            println!("Installed plugin: {name}");
            println!(
                "WARNING: You installed plugin \"{name}\" from the krew-index plugin repository."
            );
            println!("These plugins are not audited for security by the Krew maintainers.");
            Ok(())
        }
        "uninstall" => {
            let name = args.first().cloned().unwrap_or_default();
            if !valid_name(&name) {
                bail!("error: invalid plugin name");
            }
            if !root.join(format!("receipts/{name}.yaml")).exists() {
                bail!("error: plugin \"{name}\" is not installed");
            }
            let _ =
                std::fs::remove_file(root.join(format!("bin/kubectl-{}", name.replace('-', "_"))));
            let _ = std::fs::remove_dir_all(root.join(format!("store/{name}")));
            let _ = std::fs::remove_file(root.join(format!("receipts/{name}.yaml")));
            println!("Uninstalled plugin: {name}");
            Ok(())
        }
        "upgrade" => {
            let names = if args.is_empty() {
                krew_installed(&root)
            } else {
                args.clone()
            };
            for name in names {
                let mut upgrade_opts = opts.clone();
                upgrade_opts.rest = vec!["install".into(), name];
                Box::pin(cmd_krew(&upgrade_opts)).await?;
            }
            Ok(())
        }
        "version" => {
            println!("OPTION            VALUE");
            println!("GitTag            v{}", env!("CARGO_PKG_VERSION"));
            println!("GitCommit         ");
            println!("IndexURI          https://github.com/kubernetes-sigs/krew-index.git");
            println!("BasePath          {}", root.display());
            println!("IndexPath         {}", index_dir.display());
            println!("InstallPath       {}", root.join("store").display());
            println!("BinPath           {}", root.join("bin").display());
            Ok(())
        }
        _ => bail!(
            "error: krew subcommands: index, update, search, info, list, install, uninstall, upgrade, version"
        ),
    }
}

fn krew_one_plugin(root: &std::path::Path, name: &str) -> Option<Value> {
    if !valid_name(name) {
        return None;
    }
    let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(root.join("index"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.sort_by_key(|p| p.file_name().map(|n| n != "default").unwrap_or(true));
    for dir in dirs {
        let path = dir.join(format!("plugins/{name}.yaml"));
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(v) = serde_yaml_ng::from_str::<Value>(&text) {
                return Some(v);
            }
        }
    }
    None
}

fn krew_all_plugins(root: &std::path::Path) -> std::collections::BTreeMap<String, Value> {
    let mut out = std::collections::BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(root.join("index")) {
        let mut dirs: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        // default index first so it wins name collisions
        dirs.sort_by_key(|p| p.file_name().map(|n| n != "default").unwrap_or(true));
        for dir in dirs {
            if let Ok(plugins) = krew_plugins(&dir) {
                for (name, manifest) in plugins {
                    out.entry(name).or_insert(manifest);
                }
            }
        }
    }
    out
}

fn krew_plugins(index_dir: &std::path::Path) -> Result<std::collections::BTreeMap<String, Value>> {
    let plugins_dir = index_dir.join("plugins");
    let entries = std::fs::read_dir(&plugins_dir)
        .map_err(|_| anyhow::anyhow!("error: plugin index not found; run `krew update` first"))?;
    let mut out = std::collections::BTreeMap::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().map(|e| e == "yaml").unwrap_or(false) {
            if let Ok(text) = std::fs::read_to_string(&path) {
                if let Ok(value) = serde_yaml_ng::from_str::<Value>(&text) {
                    let name = value
                        .pointer("/metadata/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    if !name.is_empty() {
                        out.insert(name, value);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn krew_installed(root: &std::path::Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join("receipts")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(stripped) = name.strip_suffix(".yaml") {
                names.push(stripped.to_string());
            }
        }
    }
    names.sort();
    names
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn print_help() {
    println!("kubectl-oxide controls the Kubernetes cluster manager (Rust port of kubectl).\n");
    println!("Commands:");
    for cmd in KUBECTL_COMMANDS {
        println!("  {cmd}");
    }
    println!(
        "\nGlobal flags: -n/--namespace, -A, --context, --kubeconfig, --as, --token, --server"
    );
    println!("Parity and gaps: KUBECTL_PARITY.md");
}

/// helm-oxide entry point (args without the leading "helm").
pub async fn run_helm(args: Vec<String>) -> i32 {
    let mut full = vec!["helm".to_string()];
    full.extend(args);
    run(full).await
}

/// krew-oxide entry point (args without the leading "krew").
pub async fn run_krew(args: Vec<String>) -> i32 {
    let mut full = vec!["krew".to_string()];
    full.extend(args);
    run(full).await
}

pub async fn run(args: Vec<String>) -> i32 {
    // Die quietly on broken pipe like kubectl (head, grep -q, ...).
    unsafe {
        libc_signal_pipe();
    }
    let mut args = args;
    if args.first().map(|s| s.as_str()) == Some("alpha") {
        args.remove(0);
        match args.first().map(|s| s.as_str()) {
            Some("events") | Some("debug") => {}
            _ => {
                eprintln!("error: alpha subcommands: events, debug");
                return 1;
            }
        }
    }
    // --help/-h anywhere before `--` prints usage, never runs live.
    let help_at = args
        .iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--help" || a == "-h")
        || matches!(args.first().map(|s| s.as_str()), Some("help"))
        || (matches!(args.first().map(|s| s.as_str()), Some("helm" | "krew"))
            && args.get(1).map(|s| s.as_str()) == Some("help"));
    if help_at || args.is_empty() {
        print_help();
        return 0;
    }
    // Global flags may precede the subcommand (kubectl --context x get).
    {
        const VALUE_GLOBALS: &[&str] = &[
            "-n",
            "--namespace",
            "-o",
            "--output",
            "-l",
            "--selector",
            "--field-selector",
            "--sort-by",
            "--context",
            "--kube-context",
            "--kubeconfig",
            "--cluster",
            "--user",
            "--as",
            "--as-group",
            "--token",
            "--server",
            "-s",
            "--color",
        ];
        let mut leading: Vec<String> = Vec::new();
        let mut idx = 0;
        while idx < args.len() && args[idx].starts_with('-') && args[idx] != "-" {
            let flag = args[idx].split('=').next().unwrap_or("");
            leading.push(args[idx].clone());
            idx += 1;
            if VALUE_GLOBALS.contains(&flag)
                && !args[idx - 1].contains('=')
                && idx < args.len()
                && !(flag == "--color"
                    && !matches!(args[idx].as_str(), "always" | "never" | "auto"))
            {
                leading.push(args[idx].clone());
                idx += 1;
            }
        }
        if !leading.is_empty() && idx < args.len() {
            let command = args[idx].clone();
            let mut reordered = vec![command];
            reordered.extend(leading);
            reordered.extend_from_slice(&args[idx + 1..]);
            args = reordered;
        }
    }
    let Some(command) = args.first().cloned() else {
        print_help();
        return 0;
    };
    let opts = match parse_args_for(&command, &args[1..]) {
        Ok(opts) => {
            unsafe { std::env::set_var("KUBECTL_OXIDE_COLOR", if opts.color { "1" } else { "0" }) };
            opts
        }
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let result = match command.as_str() {
        "get" => cmd_get(&opts).await,
        "describe" => cmd_describe(&opts).await,
        "api-resources" => cmd_api_resources(&opts).await,
        "api-versions" => cmd_api_versions(&opts).await,
        "version" => cmd_version(&opts).await,
        "cluster-info" => cmd_cluster_info(&opts).await,
        "events" => cmd_events(&opts).await,
        "top" => cmd_top(&opts).await,
        "auth" => cmd_auth(&opts).await,
        "explain" => cmd_explain(&opts).await,
        "cordon" => cmd_cordon(&opts, true).await,
        "uncordon" => cmd_cordon(&opts, false).await,
        "completion" => cmd_completion(&opts),
        "kustomize" => cmd_kustomize(&opts).await,
        "config" => cmd_config(&opts).await,
        "certificate" => cmd_certificate(&opts).await,
        "taint" => cmd_taint(&opts).await,
        "drain" => cmd_drain(&opts).await,
        "proxy" => cmd_proxy(&opts).await,
        "debug" => cmd_debug(&opts).await,
        "cp" => cmd_cp(&opts).await,
        "port-forward" => cmd_port_forward(&opts).await,
        "attach" => cmd_attach(&opts).await,
        "exec" => cmd_exec(&opts).await,
        "logs" => cmd_logs(&opts).await,
        "label" => cmd_label_annotate(&opts, false).await,
        "annotate" => cmd_label_annotate(&opts, true).await,
        "edit" => cmd_edit(&opts).await,
        "diff" => cmd_diff(&opts).await,
        "wait" => cmd_wait(&opts).await,
        "autoscale" => cmd_autoscale(&opts).await,
        "run" => cmd_run(&opts).await,
        "expose" => cmd_expose(&opts).await,
        "set" => cmd_set(&opts).await,
        "rollout" => cmd_rollout(&opts).await,
        "scale" => cmd_scale(&opts).await,
        "patch" => cmd_patch(&opts).await,
        "delete" => cmd_delete(&opts).await,
        "replace" => cmd_replace(&opts).await,
        "apply" => cmd_apply(&opts).await,
        "create" => cmd_create(&opts).await,
        "stern" => cmd_stern(&opts).await,
        "tree" => cmd_tree(&opts).await,
        "capacity" => cmd_capacity(&opts).await,
        "ctx" => cmd_ctx_ns(&opts, false).await,
        "ns" => cmd_ctx_ns(&opts, true).await,
        "popeye" => cmd_popeye(&opts).await,
        "conform" | "validate" => cmd_conform(&opts).await,
        "kubecm" => cmd_kubecm(&opts).await,
        "helm" => cmd_helm(&opts).await,
        "krew" => cmd_krew(&opts).await,
        "plugin" => {
            // kubectl plugin list: kubectl-* executables on PATH.
            let mut seen = std::collections::BTreeSet::new();
            if let Some(path) = std::env::var_os("PATH") {
                for dir in std::env::split_paths(&path) {
                    if let Ok(entries) = std::fs::read_dir(&dir) {
                        for entry in entries.flatten() {
                            let name = entry.file_name().to_string_lossy().to_string();
                            if name.starts_with("kubectl-") && seen.insert(name.clone()) {
                                println!("{}/{}", dir.display(), name);
                            }
                        }
                    }
                }
            }
            Ok(())
        }
        other => {
            if other.contains('/') || other.starts_with('-') || other.contains("..") {
                Err(anyhow::anyhow!("error: unknown command \"{other}\""))
            } else {
                // Spec: hyphens -> underscores; multi-word joins with '-'.
                let mut candidates = vec![(format!("kubectl-{}", other.replace('-', "_")), 1usize)];
                if args.len() > 1 && !args[1].starts_with('-') {
                    candidates.push((format!("kubectl-{other}-{}", args[1]), 2));
                    candidates.push((
                        format!(
                            "kubectl-{}_{}",
                            other.replace('-', "_"),
                            args[1].replace('-', "_")
                        ),
                        2,
                    ));
                }
                let mut result = None;
                for (plugin, consumed) in candidates {
                    match std::process::Command::new(&plugin)
                        .args(&args[consumed..])
                        .env_remove("KUBE_OXIDE_TOKEN")
                        .status()
                    {
                        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
                        Err(e) => result = Some(e),
                    }
                }
                let _ = result;
                Err(anyhow::anyhow!(
                    "error: unknown command \"{other}\" (see KUBECTL_PARITY.md for what's implemented)"
                ))
            }
        }
    };
    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{}", format_api_error(&e.to_string()));
            1
        }
    }
}

/// kube-rs errors Debug-print the Status struct; kubectl prints
/// `Error from server (NotFound): <message>`.
fn format_api_error(text: &str) -> String {
    if !text.contains("ApiError") && !text.contains("Status {") {
        return text.to_string();
    }
    let extract = |key: &str| -> Option<String> {
        let start = text.find(&format!("{key}: \""))? + key.len() + 3;
        let rest = &text[start..];
        let mut out = String::new();
        let mut chars = rest.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(out),
                '\\' => {
                    if let Some(n) = chars.next() {
                        out.push(n);
                    }
                }
                _ => out.push(c),
            }
        }
        None
    };
    match (extract("reason"), extract("message")) {
        (Some(reason), Some(message)) => {
            format!("Error from server ({reason}): {message}")
        }
        (_, Some(message)) => format!("Error from server: {message}"),
        _ => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kustomize_generator_hash_matches_kubectl() {
        let dir = std::env::temp_dir().join(format!("kust-hash-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("kustomization.yaml"),
            "configMapGenerator:\n- name: my-cfg\n  literals: [FOO=bar, NUM=42]\nsecretGenerator:\n- name: my-sec\n  literals: [USER=admin, PASS=s3cr3t]\n",
        )
        .unwrap();
        let docs = kustomize_build(&dir).unwrap();
        let names: Vec<&str> = docs.iter().map(obj_name).collect();
        assert!(names.contains(&"my-cfg-fbm84kfh86"), "{names:?}");
        assert!(names.contains(&"my-sec-h224c8cmk2"), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn boolean_flag_equals_syntax() {
        let opts = parse_args_for("logs", &["pod".into(), "--all-containers=true".into()]).unwrap();
        assert!(opts.has("--all-containers"));
        let opts =
            parse_args_for("logs", &["pod".into(), "--all-containers=false".into()]).unwrap();
        assert!(!opts.has("--all-containers"));
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn strict_unknown_flags() {
        assert!(parse_args_for("get", &["pods".into(), "--bogus".into()]).is_err());
        assert!(
            parse_args_for("get", &["pods".into(), "--kube-contex".into(), "x".into()]).is_err()
        );
        assert!(
            parse_args_for(
                "helm",
                &["list".into(), "--kube-context".into(), "x".into()]
            )
            .is_ok()
        );
        assert!(parse_args_for("get", &["pods".into(), "-Z".into()]).is_err());
        assert!(
            parse_args_for(
                "exec",
                &["pod".into(), "--".into(), "ls".into(), "-la".into()]
            )
            .is_ok()
        );
        assert!(
            parse_args_for(
                "conform",
                &["-output".into(), "json".into(), "f.yaml".into()]
            )
            .is_ok()
        );
    }

    #[test]
    fn sha256_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn selector_forms() {
        let labels = json!({"app": "web", "tier": "frontend"});
        assert!(selector_matches("app=web", &labels));
        assert!(selector_matches("app!=api", &labels));
        assert!(selector_matches("app in (web,api)", &labels));
        assert!(selector_matches("app notin (api)", &labels));
        assert!(selector_matches("app", &labels));
        assert!(selector_matches("!missing", &labels));
        assert!(!selector_matches("!!!", &labels));
        assert!(!selector_matches("!=", &labels));
        assert!(!selector_matches("app=api", &labels));
    }

    #[test]
    fn field_selector_forms() {
        let obj = json!({"metadata": {"name": "web", "namespace": "default"},
                         "status": {"phase": "Running"}});
        assert!(field_matches("metadata.name=web", &obj));
        assert!(field_matches("status.phase!=Pending", &obj));
        assert!(!field_matches("bogus!=x", &obj));
        assert!(!field_matches("garbage", &obj));
    }

    #[test]
    fn jsonpath_forms() {
        let obj = json!({"metadata": {"name": "web"},
                         "items": [{"metadata": {"name": "a"}},
                                   {"metadata": {"name": "b"}}]});
        assert_eq!(jsonpath("{.metadata.name}", &obj), vec!["web"]);
        assert_eq!(jsonpath("{.items[*].metadata.name}", &obj), vec!["a", "b"]);
        assert_eq!(jsonpath("{.items[0].metadata.name}", &obj), vec!["a"]);
        let obj = json!({
            "metadata": {"annotations": {"note": "hi",
                "kubectl.kubernetes.io/last-applied-configuration": "{}"}},
            "status": {"conditions": [
                {"type": "Ready", "status": "True"},
                {"type": "Initialized", "status": "True"}]},
            "items": [{"metadata": {"name": "a"}}, {"metadata": {"name": "b"}}]
        });
        assert_eq!(
            jsonpath("{.metadata.annotations['note']}", &obj),
            vec!["hi"]
        );
        assert_eq!(
            jsonpath(
                r"{.metadata.annotations.kubectl\.kubernetes\.io/last-applied-configuration}",
                &obj
            ),
            vec!["{}"]
        );
        assert_eq!(
            jsonpath("{.status.conditions[?(@.type==\"Ready\")].status}", &obj),
            vec!["True"]
        );
        assert_eq!(
            jsonpath("{range .items[*]}{.metadata.name}{\"\\n\"}{end}", &obj),
            vec!["a\n", "b\n"]
        );
        assert_eq!(
            go_template("{{index .metadata.annotations \"note\"}}", &obj),
            "hi"
        );
    }

    #[test]
    fn image_pinning() {
        assert!(image_is_pinned("nginx:1.28"));
        assert!(image_is_pinned("localhost:5000/app:1.2"));
        assert!(image_is_pinned("app@sha256:abc123"));
        assert!(!image_is_pinned("nginx"));
        assert!(!image_is_pinned("nginx:latest"));
        assert!(!image_is_pinned("localhost:5000/app"));
    }

    #[test]
    fn arg_parsing() {
        let args: Vec<String> = ["get", "po", "-A", "-n", "prod", "-ojson"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let opts = parse_args_for("get", &args[1..]).unwrap();
        assert!(opts.all_namespaces);
        assert_eq!(opts.namespace.as_deref(), Some("prod"));
        assert_eq!(opts.output.as_deref(), Some("json"));
        let args: Vec<String> = ["exec", "pod", "--", "grep", "-n", "x"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let opts = parse_args_for("exec", &args[1..]).unwrap();
        assert_eq!(opts.after_dashdash, vec!["grep", "-n", "x"]);
        let args: Vec<String> = vec!["--color=false".into()];
        assert!(!parse_args_for("get", &args).unwrap().color);
        let args: Vec<String> = vec!["--color".into()];
        assert!(parse_args_for("get", &args).unwrap().color);
        for (args, want) in [
            (vec!["--color=never"], false),
            (vec!["--color=always"], true),
            (vec!["--color", "never"], false),
            (vec!["--color", "always"], true),
        ] {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            let opts = parse_args_for("get", &args).unwrap();
            assert_eq!(opts.color, want, "{args:?}");
            assert!(opts.rest.is_empty(), "{args:?}");
        }
        assert!(parse_args_for("get", &["--color=bogus".into()]).is_err());
        let opts = parse_args_for("get", &["--show-managed-fields".into(), "pods".into()]).unwrap();
        assert!(opts.show_managed_fields);
        assert_eq!(opts.rest, vec!["pods"]);
        assert_eq!(positionals(&["-".into()]), vec!["-"]);
        assert_eq!(
            positionals(&["-output".into(), "json".into(), "valid.yaml".into()]),
            vec!["valid.yaml"]
        );
        assert_eq!(
            format_api_error(
                r#"ApiError: Status { status: "Failure", message: "pods \"x\" not found", reason: "NotFound", code: 404 }"#
            ),
            "Error from server (NotFound): pods \"x\" not found"
        );
    }
}
