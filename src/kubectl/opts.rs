// SPDX-License-Identifier: Apache-2.0
//! Global flag parsing and per-command flag validation.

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
    /// `--watch`/`-w` was given explicitly (rollout status defaults
    /// to watching, so it must tell `--watch=false` from unset).
    pub watch_set: bool,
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
    /// `--insecure-skip-tls-verify` was given explicitly (config
    /// set-cluster must tell `=false` from unset).
    pub insecure_set: bool,
    pub server: Option<String>,
    pub rest: Vec<String>,
    /// Helm values files in CLI order (-f/--values interleaved).
    pub ordered_values: Vec<String>,
    /// Verbatim argv after `--` (exec/run/debug command).
    pub after_dashdash: Vec<String>,
    /// Typed per-command options (#84), populated by
    /// `parse_args_for` after flag-spec validation. `Unknown` for
    /// plugin commands / manually built opts.
    pub typed: super::typed::TypedCommand,
}

pub(crate) fn parse_bool(flag: &str, value: Option<&str>) -> Result<bool> {
    // pflag uses strconv.ParseBool: 1/t/T/TRUE/true/True and
    // 0/f/F/FALSE/false/False (yes/no kept as leniency).
    match value {
        None | Some("true" | "True" | "TRUE" | "t" | "T" | "1" | "yes") => Ok(true),
        Some("false" | "False" | "FALSE" | "f" | "F" | "0" | "no") => Ok(false),
        Some(other) => bail!("error: invalid boolean value \"{other}\" for {flag}"),
    }
}

pub fn parse_args_for(command: &str, args: &[String]) -> Result<GlobalOpts> {
    let mut opts = GlobalOpts::default();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let (flag, inline_val) = match arg.split_once('=') {
            Some((f, v)) if f.starts_with("--") || (f.starts_with('-') && f.len() == 2) => {
                (f.to_string(), Some(v.to_string()))
            }
            _ => (arg.clone(), None),
        };
        let mut take = |opts: &GlobalOpts| -> Result<String> {
            let _ = opts;
            if let Some(v) = &inline_val {
                if v.is_empty() {
                    bail!("error: flag {flag} needs a value");
                }
                return Ok(v.clone());
            }
            i += 1;
            let value = args
                .get(i)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("error: flag {flag} needs a value"))?;
            if value.starts_with('-')
                && value.len() > 1
                && !value[1..].starts_with(|c: char| c.is_ascii_digit())
            {
                bail!("error: flag {flag} needs a value");
            }
            Ok(value)
        };
        match flag.as_str() {
            "-n" | "--namespace" => opts.namespace = Some(take(&opts)?),
            "-A" | "--all-namespaces" => {
                opts.all_namespaces = parse_bool(&flag, inline_val.as_deref())?
            }
            "-o" | "--output" => opts.output = Some(take(&opts)?),
            "-l" | "--selector" => opts.selector = Some(take(&opts)?),
            "--field-selector" => opts.field_selector = Some(take(&opts)?),
            "--sort-by" => opts.sort_by = Some(take(&opts)?),
            "--show-labels" => opts.show_labels = parse_bool(&flag, inline_val.as_deref())?,
            "--no-headers" => opts.no_headers = parse_bool(&flag, inline_val.as_deref())?,
            "-w" | "--watch" => {
                opts.watch = parse_bool(&flag, inline_val.as_deref())?;
                opts.watch_set = true;
            }
            "--show-managed-fields" => {
                opts.show_managed_fields = parse_bool(&flag, inline_val.as_deref())?
            }
            "--ignore-not-found" => {
                opts.ignore_not_found = parse_bool(&flag, inline_val.as_deref())?
            }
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
                let value = parse_bool(&flag, inline_val.as_deref())?;
                opts.watch = value;
                opts.watch_set = true;
                opts.watch_only = value;
            }
            "-f" if command == "logs" || command == "stern" => opts.rest.push("--follow".into()),
            "-f" | "--filename" => {
                let v = take(&opts)?;
                if command == "helm" {
                    opts.ordered_values.push(v.clone());
                }
                opts.filename.push(v);
            }
            "--dry-run" => {
                // pflag string flag: `--dry-run server` consumes the
                // value; a bare `--dry-run` before a flag/positional
                // defaults to client (helm-style). Only a recognized
                // value is consumed, so `--dry-run pod web` keeps
                // `pod` as the resource type.
                let value = match &inline_val {
                    Some(v) => v.clone(),
                    None => match args.get(i + 1).map(|s| s.as_str()) {
                        Some(v @ ("client" | "server" | "none" | "true" | "false")) => {
                            i += 1;
                            v.to_string()
                        }
                        _ => "client".into(),
                    },
                };
                match value.as_str() {
                    // Explicit none/false clears an earlier --dry-run.
                    "none" | "false" => opts.dry_run = None,
                    "client" | "server" | "true" => opts.dry_run = Some(value),
                    other => {
                        bail!("error: invalid --dry-run value \"{other}\" (client|server|none)")
                    }
                }
            }
            "--context" | "--kube-context" => opts.context = Some(take(&opts)?),
            "--kubeconfig" => opts.kubeconfig = Some(take(&opts)?),
            "--cluster" => opts.cluster = Some(take(&opts)?),
            "--user" => opts.user = Some(take(&opts)?),
            "--as" => opts.impersonate = Some(take(&opts)?),
            "--as-group" => opts.impersonate_groups.push(take(&opts)?),
            "--token" => opts.token = Some(take(&opts)?),
            "-s" if command == "helm"
                && opts.rest.first().map(|s| s.as_str()) == Some("template") =>
            {
                let v = take(&opts)?;
                opts.rest.push("--show-only".into());
                opts.rest.push(v);
            }
            "--values" if command == "helm" => {
                let v = take(&opts)?;
                opts.ordered_values.push(v.clone());
                opts.rest.push("--values".into());
                opts.rest.push(v);
            }
            "--server" | "-s" => opts.server = Some(take(&opts)?),
            "--insecure-skip-tls-verify" => {
                opts.insecure = parse_bool(&flag, inline_val.as_deref())?;
                opts.insecure_set = true;
            }
            "--" => {
                opts.after_dashdash.extend_from_slice(&args[i + 1..]);
                break;
            }
            "-output" => opts.output = Some(take(&opts)?),
            _ if flag.starts_with("-s")
                && flag.len() > 2
                && command == "helm"
                && opts.rest.first().map(|s| s.as_str()) == Some("template") =>
            {
                opts.rest.push("--show-only".into());
                opts.rest.push(
                    flag[2..]
                        .strip_prefix('=')
                        .unwrap_or(&flag[2..])
                        .to_string(),
                );
            }
            _ if flag.starts_with("-f")
                && flag.len() > 2
                && command != "logs"
                && command != "stern" =>
            {
                if command == "helm" {
                    opts.ordered_values.push(
                        flag[2..]
                            .strip_prefix('=')
                            .unwrap_or(&flag[2..])
                            .to_string(),
                    );
                }
                opts.filename.push(
                    flag[2..]
                        .strip_prefix('=')
                        .unwrap_or(&flag[2..])
                        .to_string(),
                )
            }
            _ if flag.starts_with("-o") && flag.len() > 2 => {
                opts.output = Some(
                    flag[2..]
                        .strip_prefix('=')
                        .unwrap_or(&flag[2..])
                        .to_string(),
                )
            }
            _ if flag.starts_with("-n") && flag.len() > 2 && command != "exec" => {
                opts.namespace = Some(
                    flag[2..]
                        .strip_prefix('=')
                        .unwrap_or(&flag[2..])
                        .to_string(),
                )
            }
            _ if flag.starts_with("-l") && flag.len() > 2 => {
                opts.selector = Some(
                    flag[2..]
                        .strip_prefix('=')
                        .unwrap_or(&flag[2..])
                        .to_string(),
                )
            }
            _ if flag.starts_with('-')
                && !flag.starts_with("--")
                && flag.len() > 2
                && flag[1..].chars().all(|c| "Awipt".contains(c)) =>
            {
                for c in flag[1..].chars() {
                    match c {
                        'A' => opts.all_namespaces = true,
                        'w' => {
                            opts.watch = true;
                            opts.watch_set = true;
                        }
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
    // Space-form empty values (`--context ''`, `-n ''`, `--token ''`)
    // bypass the inline `--flag=` check in take(). An empty context
    // or token silently falling back to the default context /
    // unauthenticated identity is a wrong-cluster hazard, so reject
    // empty identity/target values outright. (Empty selectors stay
    // legal: they match everything, like kubectl.)
    for (flag, value) in [
        ("-n/--namespace", &opts.namespace),
        ("-o/--output", &opts.output),
        ("--sort-by", &opts.sort_by),
        ("--context", &opts.context),
        ("--kubeconfig", &opts.kubeconfig),
        ("--cluster", &opts.cluster),
        ("--user", &opts.user),
        ("--as", &opts.impersonate),
        ("--token", &opts.token),
        ("--server", &opts.server),
    ] {
        if value.as_deref() == Some("") {
            bail!("error: flag {flag} needs a value");
        }
    }
    if opts.impersonate_groups.iter().any(|g| g.is_empty())
        || opts.filename.iter().any(|f| f.is_empty())
    {
        bail!("error: flag needs a value");
    }
    validate_flags(command, &opts)?;
    opts.typed = super::typed::TypedCommand::from_command(command, &opts);
    Ok(opts)
}

/// Per-command flag specification (#29). Only flags the command
/// actually implements are accepted; anything else is an error
/// (exit 2 via the caller), never silently ignored or treated as a
/// positional. Global flags are consumed by `parse_args_for` before
/// this runs, so `rest` holds only command-specific flags.
struct FlagSpec {
    bool_flags: &'static [&'static str],
    value_flags: &'static [&'static str],
    short_bool: &'static str,
    short_value: &'static str,
}

const fn spec(
    bool_flags: &'static [&'static str],
    value_flags: &'static [&'static str],
    short_bool: &'static str,
    short_value: &'static str,
) -> FlagSpec {
    FlagSpec {
        bool_flags,
        value_flags,
        short_bool,
        short_value,
    }
}

const NO_FLAGS: FlagSpec = spec(&[], &[], "", "");
const HELM_VALUES: &[&str] = &[
    "--values",
    "--set",
    "--set-string",
    "--set-literal",
    "--set-json",
    "--set-file",
    "--version",
    "--username",
    "--password",
    "--kube-version",
    "--api-versions",
];
const HELM_CHART_BOOL: &[&str] = &["--plain-http"];

fn flag_spec(command: &str, rest: &[String]) -> Result<FlagSpec> {
    let sub = rest.first().map(|s| s.as_str()).unwrap_or("");
    let sub2 = rest.get(1).map(|s| s.as_str()).unwrap_or("");
    Ok(match command {
        // Read commands: globals only, plus their own switches.
        "get" | "describe" | "events" | "api-versions" | "cluster-info" | "cordon" | "uncordon"
        | "completion" | "kustomize" | "edit" | "diff" | "tree" | "plugin" => NO_FLAGS,
        "api-resources" => spec(&["--cached"], &[], "", ""),
        "version" => spec(&["--client"], &[], "", ""),
        "top" => spec(&["--containers"], &[], "", ""),
        "explain" => spec(&["--recursive"], &[], "", ""),
        "auth" => {
            if !matches!(sub, "can-i" | "whoami") {
                bail!("error: unknown auth subcommand \"{sub}\" (can-i|whoami)");
            }
            spec(&["--list"], &[], "", "")
        }
        "certificate" => {
            if !matches!(sub, "approve" | "deny") {
                bail!("error: unknown certificate subcommand \"{sub}\" (approve|deny)");
            }
            NO_FLAGS
        }
        "create" => spec(
            &[],
            &[
                "--duration",
                "--from-literal",
                "--from-file",
                "--from-env-file",
                "--cert",
                "--key",
                "--docker-server",
                "--docker-username",
                "--docker-password",
                "--docker-email",
                "--image",
                "--replicas",
                "--port",
                "--schedule",
                "--tcp",
                "--external-name",
                "--clusterip",
                "--from",
                "--node-port",
            ],
            "",
            "",
        ),
        "apply" => spec(
            &[
                "--server-side",
                "--prune",
                "--force-conflicts",
                "--recursive",
            ],
            &["--kustomize", "--field-manager"],
            "R",
            "k",
        ),
        "delete" => spec(&["--all", "--force"], &["--grace-period"], "", ""),
        "replace" => spec(&["--force"], &[], "", ""),
        "patch" => spec(&[], &["--patch", "--type"], "", "p"),
        "scale" => spec(&[], &["--replicas"], "", ""),
        "rollout" => {
            if !matches!(
                sub,
                "status" | "history" | "restart" | "pause" | "resume" | "undo"
            ) {
                bail!("error: unknown rollout subcommand \"{sub}\"");
            }
            spec(&[], &["--timeout", "--to-revision"], "", "")
        }
        "set" => {
            if !matches!(sub, "image" | "env" | "resources") {
                bail!("error: unknown set subcommand \"{sub}\" (image|env|resources)");
            }
            spec(&[], &["--limits", "--requests"], "", "")
        }
        "expose" => spec(
            &[],
            &["--port", "--target-port", "--type", "--name"],
            "",
            "",
        ),
        "run" => spec(&["--command"], &["--image", "--restart", "--port"], "", ""),
        "autoscale" => spec(&[], &["--min", "--max", "--cpu-percent", "--name"], "", ""),
        "wait" => spec(&[], &["--for", "--timeout"], "", ""),
        "label" | "annotate" => spec(&["--overwrite"], &[], "", ""),
        "logs" => spec(
            &[
                "--all-containers",
                "--prefix",
                "--previous",
                "--timestamps",
                "--follow",
            ],
            &["--container", "--tail", "--since"],
            "pf",
            "c",
        ),
        "exec" => spec(&["--stdin", "--tty"], &["--container"], "it", "c"),
        "attach" => spec(&["--stdin", "--tty"], &["--container"], "it", "c"),
        "port-forward" => spec(&[], &["--address"], "", ""),
        "cp" => spec(&[], &["--container"], "", "c"),
        "debug" => spec(&[], &["--image", "--container"], "it", "c"),
        "proxy" => spec(&[], &["--port", "--address"], "", ""),
        "drain" => spec(
            &["--ignore-daemonsets", "--delete-emptydir-data", "--force"],
            &["--timeout"],
            "",
            "",
        ),
        "taint" => spec(&["--overwrite"], &[], "", ""),
        "config" => match sub {
            "view" => spec(&["--minify", "--flatten", "--raw"], &[], "", ""),
            "current-context" | "get-contexts" | "delete-context" | "rename-context" | "unset" => {
                NO_FLAGS
            }
            "use-context" => NO_FLAGS,
            "set-context" => spec(&["--current"], &[], "", ""),
            "set-cluster" => spec(
                &["--embed-certs"],
                &[
                    "--certificate-authority",
                    "--tls-server-name",
                    "--proxy-url",
                ],
                "",
                "",
            ),
            "set-credentials" => spec(&[], &["--username", "--password"], "", ""),
            other => bail!("error: unknown config subcommand \"{other}\""),
        },
        "stern" => spec(
            &["--timestamps", "--no-follow", "--follow"],
            &["--container", "--since", "--tail", "--include", "--exclude"],
            "ft",
            "c",
        ),
        "capacity" => spec(&["--util", "--pods"], &[], "", ""),
        "popeye" => NO_FLAGS,
        "ctx" => spec(&["--delete", "--unset", "--current"], &[], "duc", ""),
        "ns" => spec(&["--unset", "--current"], &[], "uc", ""),
        "conform" | "validate" => spec(
            &[
                "--live",
                "--ignore-missing-schemas",
                "--summary",
                "--strict",
                "-live",
                "-ignore-missing-schemas",
                "-summary",
                "-strict",
            ],
            &[
                "--kubernetes-version",
                "-kubernetes-version",
                "--schema-location",
            ],
            "",
            "",
        ),
        "kubecm" => {
            if sub != "merge" {
                bail!("error: unknown kubecm subcommand \"{sub}\" (merge)");
            }
            NO_FLAGS
        }
        "helm" => match sub {
            "template" => spec(
                &["--plain-http", "--skip-tests", "--include-crds"],
                &[
                    "--values",
                    "--set",
                    "--set-string",
                    "--set-literal",
                    "--set-json",
                    "--set-file",
                    "--version",
                    "--username",
                    "--password",
                    "--kube-version",
                    "--api-versions",
                    "--show-only",
                    "--output-dir",
                ],
                "",
                "",
            ),
            "lint" | "show" => spec(HELM_CHART_BOOL, HELM_VALUES, "", ""),
            "install" | "upgrade" => spec(
                &[
                    "--plain-http",
                    "--create-namespace",
                    "--generate-name",
                    "--replace",
                    "--install",
                    "--reuse-values",
                    "--wait",
                    "--atomic",
                    "--include-crds",
                ],
                &[
                    "--values",
                    "--set",
                    "--set-string",
                    "--set-literal",
                    "--set-json",
                    "--set-file",
                    "--version",
                    "--username",
                    "--password",
                    "--kube-version",
                    "--api-versions",
                    "--timeout",
                ],
                "",
                "",
            ),
            "uninstall" => spec(
                &[
                    "--keep-history",
                    "--no-hooks",
                    "--ignore-not-found",
                    "--wait",
                ],
                &["--timeout", "--cascade", "--description"],
                "",
                "",
            ),
            "list" | "ls" => spec(&["--short"], &[], "q", ""),
            "history" | "status" | "test" => NO_FLAGS,
            "get" => {
                if !matches!(
                    sub2,
                    "manifest" | "values" | "notes" | "hooks" | "metadata" | "all"
                ) {
                    bail!("error: unknown helm get subcommand \"{sub2}\"");
                }
                spec(&["--all"], &[], "", "")
            }
            "rollback" => spec(&["--no-hooks"], &["--timeout"], "", ""),
            "repo" => match sub2 {
                "add" => spec(
                    &["--force-update", "--plain-http"],
                    &["--username", "--password"],
                    "",
                    "",
                ),
                "list" | "update" | "remove" => NO_FLAGS,
                other => bail!("error: unknown helm repo subcommand \"{other}\""),
            },
            "search" => {
                if sub2 != "repo" {
                    bail!("error: unknown helm search subcommand \"{sub2}\" (repo)");
                }
                NO_FLAGS
            }
            "package" => spec(&[], &["--destination"], "", "d"),
            "pull" => spec(
                &["--plain-http", "--untar"],
                &["--version", "--username", "--password", "--destination"],
                "",
                "d",
            ),
            "create" | "env" | "version" | "completion" | "help" => NO_FLAGS,
            "dependency" | "dependencies" => {
                if !matches!(sub2, "list" | "update" | "build") {
                    bail!("error: unknown helm dependency subcommand \"{sub2}\"");
                }
                NO_FLAGS
            }
            "registry" | "plugin" | "verify" => NO_FLAGS,
            other => bail!(
                "error: unknown helm subcommand \"{other}\" (template, lint, show, install, upgrade, uninstall, list, history, status, get, rollback, repo, search, package, pull, create, env, dependency, test, version, completion, help)"
            ),
        },
        "krew" => match sub {
            "index" => {
                if !matches!(sub2, "list" | "add" | "remove") {
                    bail!("error: unknown krew index subcommand \"{sub2}\" (list|add|remove)");
                }
                NO_FLAGS
            }
            "update" | "search" | "info" | "list" | "install" | "uninstall" | "upgrade"
            | "version" | "help" => NO_FLAGS,
            other => bail!(
                "error: unknown krew subcommand \"{other}\" (index, update, search, info, list, install, uninstall, upgrade, version)"
            ),
        },
        // Unknown command: plugin discovery decides; still reject
        // flag-shaped positionals after it via the generic check in
        // the caller (command itself starting with '-' is rejected).
        _ => return Ok(NO_FLAGS),
    })
}

/// Globals that make no sense for a command are errors, not no-ops.
fn validate_globals(command: &str, opts: &GlobalOpts) -> Result<()> {
    let used: &[(&str, bool)] = &[
        ("-n/--namespace", opts.namespace.is_some()),
        ("-A/--all-namespaces", opts.all_namespaces),
        ("-o/--output", opts.output.is_some()),
        ("-l/--selector", opts.selector.is_some()),
        ("--field-selector", opts.field_selector.is_some()),
        ("--sort-by", opts.sort_by.is_some()),
        ("--show-labels", opts.show_labels),
        ("--no-headers", opts.no_headers),
        ("-w/--watch", opts.watch),
        ("--show-managed-fields", opts.show_managed_fields),
        ("--ignore-not-found", opts.ignore_not_found),
        ("-f/--filename", !opts.filename.is_empty()),
        ("--dry-run", opts.dry_run.is_some()),
        ("--context", opts.context.is_some()),
        ("--kubeconfig", opts.kubeconfig.is_some()),
        ("--cluster", opts.cluster.is_some()),
        ("--user", opts.user.is_some()),
        ("--as", opts.impersonate.is_some()),
        ("--as-group", !opts.impersonate_groups.is_empty()),
        ("--token", opts.token.is_some()),
        ("--server", opts.server.is_some()),
    ];
    // --dry-run is a per-command flag in kubectl, not a global:
    // commands that cannot honor it must reject it rather than
    // silently execute/mutate (exec, cp, config, debug, edit...).
    if opts.dry_run.is_some() {
        const DRY_RUN_OK: &[&str] = &[
            "create",
            "apply",
            "delete",
            "replace",
            "patch",
            "scale",
            "rollout",
            "set",
            "expose",
            "run",
            "autoscale",
            "label",
            "annotate",
            "cordon",
            "uncordon",
            "drain",
            "taint",
            "certificate",
            "kustomize",
            "helm",
        ];
        let sub = opts.rest.first().map(|s| s.as_str()).unwrap_or("");
        let ignored_sub = (command == "rollout" && matches!(sub, "status" | "history"))
            || (command == "create" && sub == "token")
            // Helm subcommands that write local files/config and
            // ignore --dry-run (repo add, package, pull, create,
            // dependency update/build) must not silently execute.
            || (command == "helm"
                && matches!(
                    sub,
                    "repo" | "package" | "pull" | "create" | "plugin" | "registry"
                        | "dependency" | "dependencies"
                        // rollback/test mutate the cluster and do
                        // not honor --dry-run yet.
                        | "rollback" | "test"
                ));
        if !DRY_RUN_OK.contains(&command) || ignored_sub {
            bail!("error: unknown flag: --dry-run for {command}");
        }
    }
    // Which globals each non-kubectl surface honors.
    let allowed: &[&str] = match command {
        "krew" => &[],
        "helm" => &[
            "--ignore-not-found",
            "-n/--namespace",
            "-A/--all-namespaces",
            "-o/--output",
            "-f/--filename",
            "--dry-run",
            "--context",
            "--kubeconfig",
            "--cluster",
            "--user",
            "--as",
            "--as-group",
            "--token",
            "--server",
        ],
        "stern" => &[
            "-n/--namespace",
            "-A/--all-namespaces",
            "-l/--selector",
            "--context",
            "--kubeconfig",
            "--cluster",
            "--user",
            "--as",
            "--as-group",
            "--token",
            "--server",
        ],
        "tree" | "capacity" | "popeye" => &[
            "-n/--namespace",
            "-A/--all-namespaces",
            "-o/--output",
            "--no-headers",
            "--context",
            "--kubeconfig",
            "--cluster",
            "--user",
            "--as",
            "--as-group",
            "--token",
            "--server",
        ],
        "ctx" | "ns" => &["--kubeconfig", "--context"],
        "conform" | "validate" => &["-o/--output", "-f/--filename", "--kubeconfig", "--context"],
        "kubecm" => &["-o/--output", "-f/--filename"],
        // kubectl commands accept kubectl's global flags anywhere.
        _ => return Ok(()),
    };
    for (name, is_used) in used {
        if *is_used && !allowed.contains(name) {
            bail!("error: flag {name} is not supported for {command}");
        }
    }
    Ok(())
}

/// Every command the kubectl front-end implements (unknown names
/// fall through to kubectl plugin discovery).
pub(crate) const KNOWN_COMMANDS: &[&str] = &[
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
    "validate",
    "kubecm",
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
    "helm",
    "krew",
    "plugin",
];

pub(crate) fn validate_flags(command: &str, opts: &GlobalOpts) -> Result<()> {
    // Unknown commands go to kubectl plugin discovery; their flags
    // belong to the plugin, not us.
    if !KNOWN_COMMANDS.contains(&command) {
        return Ok(());
    }
    validate_globals(command, opts)?;
    let rest = &opts.rest;
    let flags = flag_spec(command, rest)?;
    let mut i = 0;
    while i < rest.len() {
        let arg = &rest[i];
        if arg == "--" || arg == "-" {
            break;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (format!("--{n}"), Some(v)),
                None => (format!("--{long}"), None),
            };
            if flags.bool_flags.contains(&name.as_str()) {
                parse_bool(&name, inline)?;
            } else if flags.value_flags.contains(&name.as_str()) {
                if inline.is_none() {
                    let value = rest
                        .get(i + 1)
                        .ok_or_else(|| anyhow::anyhow!("error: flag {name} needs a value"))?;
                    if value.starts_with('-')
                        && value.len() > 1
                        && !value[1..].starts_with(|c: char| c.is_ascii_digit())
                    {
                        bail!("error: flag {name} needs a value");
                    }
                    i += 1;
                } else if inline == Some("") {
                    bail!("error: flag {name} needs a value");
                }
            } else {
                bail!("error: unknown flag: {name} for {command}");
            }
        } else if arg.starts_with('-')
            && arg.len() > 1
            && !arg[1..].starts_with(|c: char| c.is_ascii_digit())
        {
            // Single-dash long flags (conform: -summary, -output is
            // consumed by the global parser).
            let body = arg[1..].split('=').next().unwrap_or("");
            let single = format!("-{body}");
            if body.len() > 1 && flags.bool_flags.contains(&single.as_str()) {
                parse_bool(&single, arg.split_once('=').map(|(_, v)| v))?;
            } else if body.len() > 1 && flags.value_flags.contains(&single.as_str()) {
                if !arg.contains('=') {
                    if rest.get(i + 1).is_none() {
                        bail!("error: flag {single} needs a value");
                    }
                    i += 1;
                }
            } else {
                // Short cluster: bools, optionally ending in a
                // value flag (attached `-cfoo` or separate `-c foo`).
                let chars: Vec<char> = body.chars().collect();
                let mut j = 0;
                while j < chars.len() {
                    let c = chars[j];
                    if flags.short_bool.contains(c) {
                        j += 1;
                    } else if flags.short_value.contains(c) {
                        if j + 1 == chars.len() && !arg.contains('=') {
                            let value = rest
                                .get(i + 1)
                                .ok_or_else(|| anyhow::anyhow!("error: flag -{c} needs a value"))?;
                            if value.starts_with('-') && value.len() > 1 {
                                bail!("error: flag -{c} needs a value");
                            }
                            i += 1;
                        }
                        break;
                    } else {
                        bail!("error: unknown shorthand flag: -{c} for {command}");
                    }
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

/// `--server` builds an anonymous client against that URL; it
/// cannot honor kubeconfig/context/token/impersonation/TLS flags.
/// Refuse the combination instead of silently dropping the auth
/// the user asked for (wrong identity, or unauthenticated).
pub(crate) fn validate_server_combo(opts: &GlobalOpts) -> Result<()> {
    if opts.server.is_some()
        && (opts.context.is_some()
            || opts.kubeconfig.is_some()
            || opts.cluster.is_some()
            || opts.user.is_some()
            || opts.impersonate.is_some()
            || !opts.impersonate_groups.is_empty()
            || opts.token.is_some()
            || opts.insecure)
    {
        bail!(
            "error: --server cannot be combined with --context/--kubeconfig/--cluster/--user/--as/--as-group/--token/--insecure-skip-tls-verify (auth would be dropped)"
        );
    }
    Ok(())
}

pub(crate) async fn connect(opts: &GlobalOpts) -> Result<KubeClient> {
    validate_server_combo(opts)?;
    if let Some(server) = &opts.server {
        return KubeClient::from_url(
            server,
            opts.namespace
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or("default"),
        );
    }
    KubeClient::connect(&make_cli(opts)).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bool_and_parse() {
        assert!(parse_bool("--x", None).unwrap());
        assert!(!parse_bool("--x", Some("false")).unwrap());
        assert!(parse_bool("--x", Some("banana")).is_err());
        let o = parse_args_for("", &["-n".into(), "prod".into(), "pods".into()]).unwrap();
        assert_eq!(o.namespace.as_deref(), Some("prod"));
    }

    #[test]
    fn attached_short_values_keep_equals_and_bool_forms() {
        let o = parse_args_for("get", &["pods".into(), "-lapp=web".into()]).unwrap();
        assert_eq!(o.selector.as_deref(), Some("app=web"));
        let o = parse_args_for("get", &["pods".into(), "-l=app=web".into()]).unwrap();
        assert_eq!(o.selector.as_deref(), Some("app=web"));
        let o = parse_args_for("get", &["pods".into(), "--watch=t".into()]).unwrap();
        assert!(o.watch);
        let o = parse_args_for("get", &["pods".into(), "--watch=False".into()]).unwrap();
        assert!(!o.watch);
        // helm global flags before the subcommand: -s is still
        // --show-only, not --server.
        let o = parse_args_for(
            "helm",
            &[
                "-n".into(),
                "ns".into(),
                "template".into(),
                "rel".into(),
                "chart".into(),
                "-s".into(),
                "templates/cm.yaml".into(),
            ],
        )
        .unwrap();
        assert!(o.server.is_none());
        assert!(o.rest.contains(&"--show-only".to_string()));
    }

    #[test]
    fn empty_identity_values_and_server_combo_rejected() {
        for args in [
            vec!["pods", "--context", ""],
            vec!["pods", "-n", ""],
            vec!["pods", "--token", ""],
            vec!["pods", "--kubeconfig", ""],
            vec!["pods", "--as", ""],
            vec!["pods", "--server", ""],
        ] {
            let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
            assert!(parse_args_for("get", &args).is_err(), "{args:?}");
        }
        // --server + auth flags would silently drop the auth.
        let o = parse_args_for(
            "get",
            &[
                "pods".into(),
                "--server".into(),
                "https://example.com:6443".into(),
                "--token".into(),
                "secret".into(),
            ],
        )
        .unwrap();
        assert!(validate_server_combo(&o).is_err());
        let o = parse_args_for(
            "get",
            &[
                "pods".into(),
                "--server".into(),
                "https://example.com:6443".into(),
                "-n".into(),
                "prod".into(),
            ],
        )
        .unwrap();
        assert!(validate_server_combo(&o).is_ok());
        // Helm rollback/test ignore --dry-run in their
        // implementations; reject rather than mutate.
        for sub in ["rollback", "test"] {
            assert!(
                parse_args_for("helm", &[sub.into(), "rel".into(), "--dry-run".into()]).is_err(),
                "{sub}"
            );
        }
        assert!(
            parse_args_for(
                "helm",
                &["uninstall".into(), "rel".into(), "--dry-run".into()]
            )
            .is_ok()
        );
    }
}
