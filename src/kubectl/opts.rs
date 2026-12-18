// SPDX-License-Identifier: Apache-2.0
//! kubectl::opts — split from the former monolithic kubectl.rs.

use super::*;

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
pub(crate) fn validate_flags(rest: &[String]) -> Result<()> {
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
        "--plain-http",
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
    pub(crate) fn has(&self, flag: &str) -> bool {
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
    pub(crate) fn flag_all(&self, name: &str) -> Vec<String> {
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
    pub(crate) fn flag(&self, name: &str) -> Option<String> {
        flag_value(&self.rest, name)
    }
}

pub(crate) fn make_cli(opts: &GlobalOpts) -> Cli {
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

pub(crate) async fn connect(opts: &GlobalOpts) -> Result<KubeClient> {
    if let Some(server) = &opts.server {
        return KubeClient::from_url(server, opts.namespace.as_deref().unwrap_or("default"));
    }
    KubeClient::connect(&make_cli(opts)).await
}
