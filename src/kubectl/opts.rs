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
        // Helm plugin dispatch (`helm <plugin> [args...]`): once
        // a non-builtin first word is seen, every remaining arg
        // belongs to the plugin verbatim (flags included, like
        // upstream DisableFlagParsing) — global-flag parsing
        // must not eat e.g. the plugin's own `-f`/`-n`.
        if command == "helm"
            && let Some(first) = opts.rest.first()
            && !super::HELM_BUILTIN_SUBCOMMANDS.contains(&first.as_str())
            && !first.starts_with('-')
        {
            opts.rest.push(arg.clone());
            i += 1;
            continue;
        }
        // `helm -s templates/a.yaml template ...` (#98): -s is
        // --show-only when template is the subcommand ahead.
        let helm_template_ahead = |skip: usize| {
            command == "helm"
                && opts.rest.is_empty()
                && args
                    .iter()
                    .skip(skip)
                    .find(|a| !a.starts_with('-'))
                    .map(|s| s.as_str())
                    == Some("template")
        };
        let helm_s_show_only = helm_template_ahead(i + 2);
        let helm_s_attached_show_only = helm_template_ahead(i + 1);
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
                && (opts.rest.first().map(|s| s.as_str()) == Some("template")
                    || helm_s_show_only) =>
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
            // delete --cascade is a pflag string with
            // NoOptDefVal="background": bare `--cascade` (before a
            // positional or another flag) means background and
            // consumes nothing; `--cascade=foreground` and the
            // lenient space form `--cascade foreground` name it.
            "--cascade" if command == "delete" && inline_val.is_none() => {
                match args.get(i + 1).map(|s| s.as_str()) {
                    Some(v @ ("background" | "foreground" | "orphan")) => {
                        i += 1;
                        opts.rest.push(format!("--cascade={v}"));
                    }
                    _ => opts.rest.push("--cascade=background".into()),
                }
            }
            "--" => {
                opts.after_dashdash.extend_from_slice(&args[i + 1..]);
                break;
            }
            "-output" => opts.output = Some(take(&opts)?),
            _ if flag.starts_with("-s")
                && flag.len() > 2
                && command == "helm"
                && (opts.rest.first().map(|s| s.as_str()) == Some("template")
                    || helm_s_attached_show_only) =>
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
            // Attached local -p value (`helm registry login
            // -pwit`, `patch -p...`): not a global cluster (#98).
            _ if flag.starts_with("-p")
                && flag.len() > 2
                && matches!(command, "helm" | "patch") =>
            {
                opts.rest.push(arg.clone());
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
    // `helm -s x template ...`: --show-only was pushed before
    // the subcommand; move it after `template` so subcommand
    // detection (flag spec / typed layer) sees template first.
    if command == "helm" {
        let mut leading = Vec::new();
        while opts.rest.first().map(|s| s.as_str()) == Some("--show-only") && opts.rest.len() >= 2 {
            leading.push(opts.rest.remove(0));
            leading.push(opts.rest.remove(0));
        }
        if !leading.is_empty() {
            if let Some(pos) = opts.rest.iter().position(|a| !a.starts_with('-')) {
                for (offset, item) in leading.into_iter().enumerate() {
                    opts.rest.insert(pos + 1 + offset, item);
                }
            } else {
                opts.rest.splice(0..0, leading);
            }
        }
    }
    validate_flags(command, &opts)?;
    validate_args(command, &opts)?;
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
        "events" | "api-versions" | "cluster-info" | "cordon" | "uncordon" | "completion"
        | "kustomize" | "edit" | "diff" | "tree" | "plugin" => NO_FLAGS,
        // get/describe filename options: -f FILE|DIR|URL [-R] or
        // -k DIR (never together, upstream FilenameOptions).
        "get" | "describe" => spec(&["--recursive"], &["--kustomize"], "R", "k"),
        "api-resources" => spec(
            &["--cached", "--namespaced"],
            &["--api-group", "--verbs", "--categories"],
            "",
            "",
        ),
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
        "delete" => spec(
            &["--all", "--force", "--recursive", "--wait"],
            &["--grace-period", "--kustomize", "--cascade", "--timeout"],
            "R",
            "k",
        ),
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
                &[
                    "--plain-http",
                    "--skip-tests",
                    "--include-crds",
                    "--generate-name",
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
            "history" | "status" => NO_FLAGS,
            "test" => spec(&["--logs"], &["--timeout"], "", ""),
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
                if !matches!(sub2, "repo" | "hub") {
                    bail!("error: unknown helm search subcommand \"{sub2}\" (repo|hub)");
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
            "dependency" | "dependencies" => match sub2 {
                "list" => NO_FLAGS,
                "update" | "build" => spec(
                    &["--skip-refresh", "--verify"],
                    &["--username", "--password", "--keyring"],
                    "",
                    "",
                ),
                _ => bail!("error: unknown helm dependency subcommand \"{sub2}\""),
            },
            "registry" => match sub2 {
                "login" => spec(
                    &["--password-stdin", "--plain-http", "--insecure"],
                    &[
                        "--username",
                        "--password",
                        "--ca-file",
                        "--cert-file",
                        "--key-file",
                    ],
                    "",
                    "up",
                ),
                "logout" => spec(
                    &["--insecure"],
                    &["--ca-file", "--cert-file", "--key-file"],
                    "",
                    "",
                ),
                other => {
                    bail!("error: unknown helm registry subcommand \"{other}\" (login|logout)")
                }
            },
            "plugin" => match sub2 {
                "install" => spec(&[], &["--version"], "", ""),
                "list" | "uninstall" | "update" => NO_FLAGS,
                other => {
                    bail!(
                        "error: unknown helm plugin subcommand \"{other}\" (list|install|uninstall|update)"
                    )
                }
            },
            "verify" => spec(&[], &["--keyring"], "", ""),
            other => bail!(
                "error: unknown helm subcommand \"{other}\" (template, lint, show, install, upgrade, uninstall, list, history, status, get, rollback, repo, search, package, pull, create, env, dependency, test, registry, plugin, verify, completion, help)"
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

/// `-k/--kustomize DIR` value from `rest` (space, `=`, and
/// attached `-kDIR` forms; last wins, pflag semantics).
pub(crate) fn kustomize_dir(opts: &GlobalOpts) -> Option<String> {
    let mut result = None;
    let mut iter = opts.rest.iter();
    while let Some(arg) = iter.next() {
        if arg == "-k" || arg == "--kustomize" {
            if let Some(value) = iter.next() {
                result = Some(value.clone());
            }
        } else if let Some(value) = arg
            .strip_prefix("--kustomize=")
            .or_else(|| arg.strip_prefix("-k="))
        {
            result = Some(value.to_string());
        } else if let Some(value) = arg.strip_prefix("-k").filter(|v| !v.is_empty()) {
            result = Some(value.to_string());
        }
    }
    result
}

/// Upstream FilenameOptions conflicts, shared by get/describe/
/// delete/apply: `-k` excludes `-f` (and `-R`, except apply
/// where `-R -k` has long parsed here); a manifest source
/// (`-f`/`-k`) excludes positional resource names. Returns the
/// kustomize directory when `-k` was given.
pub(crate) fn validate_filename_options(
    opts: &GlobalOpts,
    pos: &[String],
    kustomize_recursive_ok: bool,
) -> Result<Option<String>> {
    let kustomize = kustomize_dir(opts);
    if let Some(dir) = &kustomize {
        if dir.is_empty() {
            bail!("error: flag -k/--kustomize needs a value");
        }
        if !opts.filename.is_empty() {
            bail!("error: -k/--kustomize and -f/--filename cannot be specified together");
        }
        if !kustomize_recursive_ok && (opts.has("--recursive") || opts.has("-R")) {
            bail!("error: -k/--kustomize and -R/--recursive cannot be specified together");
        }
    }
    if (!opts.filename.is_empty() || kustomize.is_some()) && !pos.is_empty() {
        // Mixing them must not silently ignore the file/dir.
        bail!("error: -f/--filename and resource names cannot be specified together");
    }
    Ok(kustomize)
}

/// Argument validation that must happen before any kubeconfig is
/// loaded or cluster contacted (#4): extra/missing positionals,
/// invalid `-o` formats, and invalid flag values are usage errors
/// (exit 2 via the caller), never silently ignored and never
/// masked by a kubeconfig/cluster error. Helm/Krew have their own
/// surfaces (validated elsewhere) and unknown commands are plugins.
pub(crate) fn validate_args(command: &str, opts: &GlobalOpts) -> Result<()> {
    if matches!(command, "helm" | "krew") || !KNOWN_COMMANDS.contains(&command) {
        return Ok(());
    }
    validate_output(command, opts)?;
    if let Some(selector) = &opts.selector {
        validate_selector(selector)?;
    }
    if let Some(selector) = &opts.field_selector {
        validate_field_selector(selector)?;
    }
    let pos = positionals(&opts.rest);
    let sub = pos.first().map(|s| s.as_str()).unwrap_or("");
    let flag = |name: &str| flag_value(&opts.rest, name);
    let unexpected = |arg: &str| -> anyhow::Error {
        anyhow::anyhow!("error: unexpected argument \"{arg}\" for {command}")
    };
    // At most `max` positionals; the first extra is named.
    let at_most = |max: usize| -> Result<()> {
        match pos.get(max) {
            Some(extra) => Err(unexpected(extra)),
            None => Ok(()),
        }
    };
    let exact = |n: usize, usage: &str| -> Result<()> {
        if pos.len() < n {
            bail!("error: usage: {usage}");
        }
        at_most(n)
    };
    // TYPE/NAME or TYPE NAME... with at least `min_names` names.
    // A slash in a later name (deploy/a deploy/b) is not a name.
    let type_names = |min_names: usize, usage: &str| -> Result<Vec<String>> {
        let Some(first) = pos.first() else {
            bail!("error: usage: {usage}");
        };
        let names: Vec<String> = if let Some((ty, name)) = first.split_once('/') {
            if ty.is_empty() || name.is_empty() || name.contains('/') {
                bail!("error: invalid resource name \"{first}\" (expected TYPE/NAME)");
            }
            let mut names = vec![name.to_string()];
            names.extend_from_slice(&pos[1..]);
            names
        } else {
            pos[1..].to_vec()
        };
        if names.len() < min_names || names.iter().any(|n| n.is_empty() || n.contains('/')) {
            bail!("error: usage: {usage}");
        }
        Ok(names)
    };
    let int_flag = |name: &str, min: i64, max: i64| -> Result<Option<i64>> {
        match flag(name) {
            None => Ok(None),
            Some(v) => {
                let n: i64 = v
                    .parse()
                    .map_err(|_| anyhow::anyhow!("error: invalid {name} value \"{v}\""))?;
                if n < min || n > max {
                    bail!("error: {name} must be between {min} and {max}");
                }
                Ok(Some(n))
            }
        }
    };
    let duration_flag = |name: &str| -> Result<()> {
        if let Some(v) = flag(name)
            && crate::client::parse_duration_secs(&v).is_none()
        {
            bail!("error: invalid {name} value \"{v}\"");
        }
        Ok(())
    };
    match command {
        "get" | "describe" => {
            // Upstream: (-f FILENAME | -k DIR | TYPE [NAME...]);
            // get -f/-k --watch watches those objects.
            let kustomize = validate_filename_options(opts, &pos, false)?;
            if pos.is_empty() && opts.filename.is_empty() && kustomize.is_none() {
                bail!("error: You must specify the type of resource to {command}.");
            }
            for arg in &pos {
                // TYPE, TYPE/NAME, TYPE,TYPE or NAME: empty
                // segments (pod/, /web, pod,,svc) are usage errors.
                if arg.split(',').any(|part| {
                    part.is_empty()
                        || part.split_once('/').is_some_and(|(ty, name)| {
                            ty.is_empty() || name.is_empty() || name.contains('/')
                        })
                }) {
                    bail!("error: invalid resource \"{arg}\"");
                }
            }
        }
        "version" | "api-versions" | "cluster-info" | "events" | "proxy" | "capacity"
        | "popeye" => {
            at_most(0)?;
            if command == "proxy" {
                int_flag("--port", 1, 65535)?;
            }
        }
        "api-resources" => {
            at_most(0)?;
            if let Some(sort_by) = &opts.sort_by
                && !matches!(sort_by.as_str(), "name" | "kind")
            {
                bail!("error: invalid --sort-by value \"{sort_by}\" (name|kind)");
            }
            if flag("--api-group").as_deref() == Some("") {
                bail!("error: flag --api-group needs a value");
            }
            for verbs in opts.flag_all("--verbs") {
                if verbs
                    .split(',')
                    .any(|v| v.is_empty() || !v.chars().all(|c| c.is_ascii_lowercase()))
                {
                    bail!("error: invalid --verbs value \"{verbs}\"");
                }
            }
            for categories in opts.flag_all("--categories") {
                if categories.split(',').any(|c| {
                    c.is_empty()
                        || !c
                            .chars()
                            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
                }) {
                    bail!("error: invalid --categories value \"{categories}\"");
                }
            }
        }
        "top" => {
            // top pods|nodes [NAME]
            if let Some(what) = pos.first()
                && !matches!(
                    what.as_str(),
                    "pods" | "pod" | "po" | "nodes" | "node" | "no"
                )
            {
                bail!("error: unknown resource type \"{what}\" for top (pods|nodes)");
            }
            at_most(2)?;
        }
        "explain" => exact(1, "explain TYPE[.FIELD...]")?,
        "completion" => {
            exact(1, "completion bash|zsh|fish")?;
            if !matches!(sub, "bash" | "zsh" | "fish") {
                bail!("error: unknown shell \"{sub}\" (bash|zsh|fish)");
            }
        }
        "kustomize" => {
            at_most(1)?;
        }
        "plugin" => {
            if pos != ["list"] {
                bail!("error: usage: plugin list");
            }
        }
        "auth" => match sub {
            "can-i" => {
                if opts.has("--list") {
                    if pos.len() > 1 {
                        return Err(unexpected(&pos[1]));
                    }
                } else if !(3..=4).contains(&pos.len()) {
                    bail!("error: usage: auth can-i VERB RESOURCE [NAME]");
                }
            }
            "whoami" => {
                if pos.len() > 1 {
                    return Err(unexpected(&pos[1]));
                }
            }
            _ => bail!("error: unknown auth subcommand \"{sub}\" (can-i|whoami)"),
        },
        "certificate" => {
            if pos.len() < 2 {
                bail!("error: usage: certificate approve|deny CSR...");
            }
        }
        "cordon" | "uncordon" | "drain" => {
            if pos.is_empty() || pos.iter().any(|n| n.is_empty()) {
                bail!("error: You must specify a node name.");
            }
            duration_flag("--timeout")?;
        }
        "taint" => {
            // taint [nodes] NODE... KEY=VALUE:EFFECT... / KEY:EFFECT-
            let rest: &[String] = if matches!(sub, "nodes" | "node") {
                &pos[1..]
            } else {
                &pos
            };
            let (nodes, taints): (Vec<&String>, Vec<&String>) = rest
                .iter()
                .partition(|a| !a.contains('=') && !a.contains(':') && !a.ends_with('-'));
            if nodes.is_empty() {
                bail!("error: You must specify a node name.");
            }
            if taints.is_empty() {
                bail!("error: at least one taint update is required");
            }
            for taint in taints {
                let effect = taint.rsplit(':').next().unwrap_or("");
                let effect = effect.strip_suffix('-').unwrap_or(effect);
                // KEY- removes every effect for the key.
                if taint.contains(':')
                    && !matches!(effect, "NoSchedule" | "PreferNoSchedule" | "NoExecute")
                {
                    bail!(
                        "error: invalid taint \"{taint}\" (KEY=VALUE:EFFECT, EFFECT=NoSchedule|PreferNoSchedule|NoExecute)"
                    );
                }
            }
        }
        "create" => validate_create_args(opts, &pos)?,
        "apply" => {
            let kustomize = validate_filename_options(opts, &pos, true)?;
            if kustomize.is_none() && opts.filename.is_empty() {
                bail!("error: must specify one of -f and -k");
            }
            if opts.has("--prune")
                && opts
                    .selector
                    .as_deref()
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(true)
            {
                bail!("error: --prune requires a non-empty -l/--selector");
            }
        }
        "delete" => {
            int_flag("--grace-period", 0, i64::MAX)?;
            if let Some(cascade) = flag("--cascade")
                && !matches!(cascade.as_str(), "background" | "foreground" | "orphan")
            {
                bail!(
                    "error: invalid --cascade value \"{cascade}\" (background|foreground|orphan)"
                );
            }
            duration_flag("--timeout")?;
            let kustomize = validate_filename_options(opts, &pos, false)?;
            if !opts.filename.is_empty() || kustomize.is_some() {
                if opts.has("--all") {
                    bail!("error: --all and -f/--filename cannot be specified together");
                }
            } else if pos.is_empty() {
                bail!("error: You must specify the type of resource to delete.");
            }
        }
        "replace" | "diff" => {
            at_most(0)?;
            if opts.filename.is_empty() {
                bail!("error: must specify -f/--filename");
            }
        }
        "patch" => {
            type_names(1, "patch TYPE NAME -p PATCH")?;
            let has_patch = flag("-p").is_some()
                || flag("--patch").is_some()
                || opts
                    .rest
                    .iter()
                    .any(|a| a.starts_with("-p") && a.len() > 2 && !a.starts_with("--"));
            if !has_patch {
                bail!("error: must specify --patch");
            }
            if let Some(ty) = flag("--type")
                && !matches!(ty.as_str(), "merge" | "json" | "strategic")
            {
                bail!("error: invalid --type value \"{ty}\" (merge|json|strategic)");
            }
            // A JSON patch must at least parse before connecting.
            if let Some(text) = flag("-p").or_else(|| flag("--patch"))
                && serde_json::from_str::<Value>(&text).is_err()
            {
                bail!("error: invalid --patch value (not JSON)");
            }
        }
        "scale" => {
            type_names(1, "scale TYPE NAME --replicas N")?;
            if int_flag("--replicas", 0, i64::MAX)?.is_none() {
                bail!("error: --replicas is required");
            }
        }
        "rollout" => {
            // rollout SUB TYPE NAME... (args after the subcommand)
            let rest = &pos[1.min(pos.len())..];
            if rest.is_empty() {
                bail!("error: usage: rollout {sub} TYPE NAME");
            }
            let first = &rest[0];
            let names = if let Some((ty, name)) = first.split_once('/') {
                if ty.is_empty() || name.is_empty() || name.contains('/') {
                    bail!("error: invalid resource name \"{first}\" (expected TYPE/NAME)");
                }
                rest.len()
            } else {
                rest.len() - 1
            };
            if names == 0 || rest[1..].iter().any(|n| n.contains('/')) {
                bail!("error: usage: rollout {sub} TYPE NAME");
            }
            duration_flag("--timeout")?;
            int_flag("--to-revision", 0, i64::MAX)?;
        }
        "set" => {
            let rest = &pos[1.min(pos.len())..];
            if rest.is_empty() {
                bail!("error: usage: set {sub} TYPE NAME KEY=VALUE...");
            }
            let after_type: Vec<String> = match rest[0].split_once('/') {
                Some((_, name)) => {
                    let mut v = vec![name.to_string()];
                    v.extend_from_slice(&rest[1..]);
                    v
                }
                None => rest[1..].to_vec(),
            };
            let (names, pairs): (Vec<&String>, Vec<&String>) = after_type
                .iter()
                .partition(|a| !a.contains('=') && !a.ends_with('-'));
            if names.is_empty() {
                bail!("error: usage: set {sub} TYPE NAME KEY=VALUE...");
            }
            if sub == "resources" {
                if pairs.is_empty() && flag("--limits").is_none() && flag("--requests").is_none() {
                    bail!("error: set resources requires --limits and/or --requests");
                }
                for name in ["--limits", "--requests"] {
                    if let Some(spec) = flag(name)
                        && spec.split(',').any(|pair| {
                            pair.split_once('=')
                                .is_none_or(|(k, v)| k.is_empty() || v.is_empty())
                        })
                    {
                        bail!("error: invalid {name} value \"{spec}\" (cpu=500m,memory=512Mi)");
                    }
                }
            } else if pairs.is_empty() {
                bail!("error: usage: set {sub} TYPE NAME KEY=VALUE...");
            }
        }
        "expose" => {
            type_names(1, "expose TYPE NAME --port P")?;
            if int_flag("--port", 1, 65535)?.is_none() {
                bail!("error: --port is required");
            }
            if let Some(ty) = flag("--type")
                && !matches!(
                    ty.as_str(),
                    "ClusterIP" | "NodePort" | "LoadBalancer" | "ExternalName"
                )
            {
                bail!("error: invalid --type value \"{ty}\"");
            }
        }
        "run" => {
            if pos.is_empty() {
                bail!("error: usage: run NAME --image IMAGE");
            }
            // Extra positionals are the command (legacy form);
            // with `--` present they would be silently dropped.
            if !opts.after_dashdash.is_empty() && pos.len() > 1 {
                return Err(unexpected(&pos[1]));
            }
            match flag("--image") {
                Some(image) if !image.is_empty() => {}
                _ => bail!("error: --image is required"),
            }
            if let Some(restart) = flag("--restart")
                && !matches!(restart.as_str(), "Always" | "OnFailure" | "Never")
            {
                bail!("error: invalid --restart value \"{restart}\" (Always|OnFailure|Never)");
            }
            int_flag("--port", 1, 65535)?;
        }
        "autoscale" => {
            type_names(1, "autoscale TYPE NAME --min N --max N")?;
            let min = int_flag("--min", 0, i64::MAX)?.unwrap_or(1);
            let max = match int_flag("--max", 0, i64::MAX)? {
                Some(max) => max,
                None => bail!("error: --max is required"),
            };
            int_flag("--cpu-percent", 0, i64::MAX)?;
            if max == 0 || min > max {
                bail!("error: --max must be >= 1 and >= --min");
            }
        }
        "wait" => {
            type_names(1, "wait TYPE NAME --for=condition=Ready")?;
            duration_flag("--timeout")?;
            if let Some(cond) = flag("--for")
                && cond != "delete"
                && !cond.starts_with("condition=")
                && !cond.starts_with("jsonpath=")
            {
                bail!(
                    "error: invalid --for value \"{cond}\" (condition=NAME|delete|jsonpath=EXPR)"
                );
            }
        }
        "label" | "annotate" => {
            if pos.is_empty() {
                bail!("error: usage: {command} TYPE NAME KEY=VALUE...");
            }
            let after_type: Vec<String> = match pos[0].split_once('/') {
                Some((_, name)) => {
                    let mut v = vec![name.to_string()];
                    v.extend_from_slice(&pos[1..]);
                    v
                }
                None => pos[1..].to_vec(),
            };
            let (names, pairs): (Vec<&String>, Vec<&String>) = after_type
                .iter()
                .partition(|a| !a.contains('=') && !a.ends_with('-'));
            if names.is_empty() || names.iter().any(|n| n.contains('/')) {
                bail!("error: usage: {command} TYPE NAME KEY=VALUE...");
            }
            if pairs.is_empty() {
                bail!(
                    "error: at least one {} update is required",
                    if command == "annotate" {
                        "annotation"
                    } else {
                        "label"
                    }
                );
            }
            for pair in pairs {
                let key = pair
                    .split_once('=')
                    .map(|(k, _)| k)
                    .unwrap_or_else(|| pair.strip_suffix('-').unwrap_or(pair));
                if key.is_empty() {
                    bail!("error: invalid {command} update \"{pair}\" (KEY=VALUE or KEY-)");
                }
            }
        }
        "edit" => {
            let names = type_names(1, "edit TYPE NAME")?;
            if names.len() > 1 {
                return Err(unexpected(&names[1]));
            }
        }
        "logs" => {
            at_most(1)?;
            if pos.is_empty() && opts.selector.is_none() {
                bail!("error: You must specify a pod name or a selector.");
            }
            if let Some(tail) = flag("--tail")
                && tail != "-1"
                && tail.parse::<u32>().is_err()
            {
                bail!("error: invalid --tail value \"{tail}\"");
            }
            duration_flag("--since")?;
        }
        "exec" => {
            if pos.is_empty() {
                bail!("error: You must specify a pod name.");
            }
            if !opts.after_dashdash.is_empty() && pos.len() > 1 {
                return Err(unexpected(&pos[1]));
            }
            if opts.after_dashdash.is_empty() && pos.len() < 2 {
                bail!("error: You must specify a command to execute. Use \"--\" to separate.");
            }
        }
        "attach" => exact(1, "attach POD")?,
        "port-forward" => {
            if pos.len() < 2 {
                bail!("error: usage: port-forward TYPE/NAME [LOCAL:]REMOTE...");
            }
            for spec in &pos[1..] {
                let parts: Vec<&str> = spec.split(':').collect();
                let valid = match parts.as_slice() {
                    [remote] => valid_port_spec(remote),
                    [local, remote] => {
                        // Local 0 = OS-assigned ephemeral port
                        // (upstream allows `0:8080`, #98); remote
                        // 0 is never valid.
                        (local.is_empty() || *local == "0" || valid_port_spec(local))
                            && valid_port_spec(remote)
                    }
                    _ => false,
                };
                if !valid {
                    bail!("error: invalid port specification \"{spec}\"");
                }
            }
        }
        "cp" => exact(2, "cp SRC DST")?,
        "debug" => {
            if pos.is_empty() {
                bail!("error: You must specify a pod or node.");
            }
            if !opts.after_dashdash.is_empty() && pos.len() > 1 {
                return Err(unexpected(&pos[1]));
            }
            if let Some(node) = pos[0].strip_prefix("node/")
                && node.is_empty()
            {
                bail!("error: You must specify a node name.");
            }
        }
        "config" => validate_config_args(opts, &pos)?,
        "stern" => {
            at_most(1)?;
            if pos.is_empty()
                && opts
                    .selector
                    .as_deref()
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(true)
            {
                bail!("error: stern requires a pod query or -l selector");
            }
            if let Some(tail) = flag("--tail")
                && tail.parse::<u64>().is_err()
            {
                bail!("error: invalid --tail value \"{tail}\"");
            }
        }
        "tree" => {
            let names = type_names(1, "tree TYPE NAME")?;
            if names.len() > 1 {
                return Err(unexpected(&names[1]));
            }
        }
        "conform" | "validate" => {
            if pos.is_empty() && opts.filename.is_empty() {
                bail!("error: no manifests to validate (use -f or pass files)");
            }
        }
        "kubecm" => {
            if pos.len() < 2 && opts.filename.is_empty() {
                bail!("error: usage: kubecm merge FILE...");
            }
        }
        // ctx/ns validate their own exact-match flag scan before
        // touching the kubeconfig (cmd_ctx_ns).
        "ctx" | "ns" => {}
        _ => {}
    }
    Ok(())
}

fn valid_port_spec(spec: &str) -> bool {
    // A port number, or a named port (letters/digits/-).
    if spec.is_empty() {
        return false;
    }
    match spec.parse::<i64>() {
        Ok(n) => (1..=65535).contains(&n),
        Err(_) => {
            spec.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && spec.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        }
    }
}

fn validate_create_args(opts: &GlobalOpts, pos: &[String]) -> Result<()> {
    let flag = |name: &str| flag_value(&opts.rest, name);
    let Some(kind) = pos.first().map(|s| s.as_str()) else {
        if opts.filename.is_empty() {
            bail!("error: must specify a create type or -f/--filename");
        }
        return Ok(());
    };
    if !opts.filename.is_empty() {
        bail!("error: -f/--filename cannot be specified with a create generator");
    }
    // Generator name position: secret/service take an optional
    // subtype word before the name.
    let name_idx = if (kind == "secret"
        && matches!(
            pos.get(1).map(|s| s.as_str()),
            Some("generic" | "tls" | "docker-registry")
        ))
        || (matches!(kind, "service" | "svc")
            && matches!(
                pos.get(1).map(|s| s.to_lowercase()).as_deref(),
                Some("clusterip" | "nodeport" | "loadbalancer" | "externalname")
            )) {
        2
    } else {
        1
    };
    match kind {
        "namespace" | "ns" | "configmap" | "cm" | "secret" | "serviceaccount" | "sa"
        | "deployment" | "deploy" | "job" | "cronjob" | "cj" | "service" | "svc" | "token" => {}
        other => bail!("error: unknown create type \"{other}\""),
    }
    if pos.get(name_idx).is_none() {
        bail!("error: You must specify a name.");
    }
    if let Some(extra) = pos.get(name_idx + 1) {
        bail!("error: unexpected argument \"{extra}\" for create");
    }
    // Flag values that the generators would otherwise only check
    // after connecting.
    let int_flag = |name: &str, min: i64, max: i64| -> Result<Option<i64>> {
        match flag(name) {
            None => Ok(None),
            Some(v) => {
                let n: i64 = v
                    .parse()
                    .map_err(|_| anyhow::anyhow!("error: invalid {name} value \"{v}\""))?;
                if n < min || n > max {
                    bail!("error: {name} must be between {min} and {max}");
                }
                Ok(Some(n))
            }
        }
    };
    int_flag("--replicas", 0, i64::MAX)?;
    int_flag("--port", 1, 65535)?;
    int_flag("--node-port", 1, 65535)?;
    for tcp in opts.flag_all("--tcp") {
        for part in tcp.split(':') {
            if part
                .parse::<i64>()
                .map(|n| !(1..=65535).contains(&n))
                .unwrap_or(true)
            {
                bail!("error: invalid --tcp value \"{tcp}\"");
            }
        }
    }
    if matches!(kind, "deployment" | "deploy" | "job" | "cronjob" | "cj")
        && flag("--from").is_none()
        && flag("--image").map(|i| i.is_empty()).unwrap_or(true)
    {
        bail!("error: --image is required");
    }
    if matches!(kind, "cronjob" | "cj") && flag("--schedule").is_none() {
        bail!("error: --schedule is required");
    }
    if kind == "job"
        && let Some(from) = flag("--from")
        && !from.starts_with("cronjob/")
        && !from.starts_with("cj/")
    {
        bail!("error: --from must be cronjob/<name>");
    }
    if kind == "token"
        && let Some(duration) = flag("--duration")
    {
        match crate::client::parse_duration_secs(&duration) {
            Some(secs) if secs >= 1.0 => {}
            _ => bail!("error: invalid --duration value \"{duration}\""),
        }
    }
    for literal in opts.flag_all("--from-literal") {
        if literal.split_once('=').is_none_or(|(k, _)| k.is_empty()) {
            bail!("error: invalid --from-literal value \"{literal}\" (key=value)");
        }
    }
    Ok(())
}

fn validate_config_args(opts: &GlobalOpts, pos: &[String]) -> Result<()> {
    let sub = pos.first().map(|s| s.as_str()).unwrap_or("");
    let args = &pos[1.min(pos.len())..];
    let (min, max, usage): (usize, usize, &str) = match sub {
        "view" | "current-context" => (0, 0, "config view"),
        "get-contexts" => (0, 1, "config get-contexts [NAME]"),
        "use-context" => (1, 1, "config use-context NAME"),
        "set-context" => (0, 1, "config set-context NAME"),
        "delete-context" => (1, 1, "config delete-context NAME"),
        "rename-context" => (2, 2, "config rename-context OLD NEW"),
        "set-cluster" => (1, 1, "config set-cluster NAME --server URL"),
        "set-credentials" => (1, 1, "config set-credentials NAME"),
        "unset" => (1, 1, "config unset PATH"),
        other => bail!("error: unknown config subcommand \"{other}\""),
    };
    if args.len() < min {
        bail!("error: usage: {usage}");
    }
    if let Some(extra) = args.get(max) {
        bail!("error: unexpected argument \"{extra}\" for config {sub}");
    }
    if sub == "set-context" && args.is_empty() && !opts.has("--current") {
        bail!("error: you must specify a context name or --current");
    }
    Ok(())
}

/// `-o` is per-command in kubectl, not a global: a format the
/// command cannot produce is a usage error, not a silent no-op.
fn validate_output(command: &str, opts: &GlobalOpts) -> Result<()> {
    let Some(output) = opts.output.as_deref() else {
        return Ok(());
    };
    if command == "kubecm" {
        return Ok(()); // -o is the output file path there.
    }
    let generic = matches!(output, "json" | "yaml" | "name" | "wide")
        || [
            "jsonpath=",
            "jsonpath-as-json=",
            "go-template=",
            "go-template-file=",
            "custom-columns=",
            "custom-columns-file=",
        ]
        .iter()
        .any(|prefix| output.starts_with(prefix) && output.len() > prefix.len());
    if !generic {
        bail!("error: output format \"{output}\" not recognized");
    }
    // Template/column files must exist before connecting.
    for prefix in ["go-template-file=", "custom-columns-file="] {
        if let Some(path) = output.strip_prefix(prefix)
            && !std::path::Path::new(path).exists()
        {
            bail!("error: the path \"{path}\" does not exist");
        }
    }
    let sub = opts.rest.first().map(|s| s.as_str()).unwrap_or("");
    let allowed: bool = match command {
        // Full print_objects formats.
        "get" => true,
        // result_line formats.
        "create" | "apply" | "replace" | "patch" | "scale" | "set" | "expose" | "run"
        | "autoscale" | "label" | "annotate" | "edit" | "cordon" | "uncordon" | "taint"
        | "certificate" => matches!(output, "json" | "yaml" | "name"),
        // delete prints the deleted object(s): every generic
        // format except wide (upstream has no wide for delete).
        "delete" => output != "wide",
        "rollout" => {
            matches!(sub, "restart" | "pause" | "resume" | "undo")
                && matches!(output, "json" | "yaml" | "name")
        }
        "version" => matches!(output, "json" | "yaml"),
        "config" => match sub {
            "view" => {
                matches!(output, "json" | "yaml")
                    || output.starts_with("jsonpath=")
                    || output.starts_with("jsonpath-as-json=")
                    || output.starts_with("go-template=")
                    || output.starts_with("go-template-file=")
            }
            "get-contexts" => output == "name",
            _ => false,
        },
        "api-resources" => matches!(output, "wide" | "name" | "json" | "yaml"),
        "capacity" | "conform" | "validate" => output == "json",
        "popeye" => matches!(output, "json" | "yaml"),
        // Commands with no -o in kubectl.
        _ => false,
    };
    if !allowed {
        bail!("error: output format \"{output}\" not recognized for {command}");
    }
    Ok(())
}

fn validate_selector(selector: &str) -> Result<()> {
    if selector.trim().is_empty() {
        return Ok(());
    }
    // Split on commas outside parentheses.
    let mut terms = Vec::new();
    let mut depth = 0i64;
    let mut cur = String::new();
    for c in selector.chars() {
        match c {
            '(' => {
                depth += 1;
                cur.push(c);
            }
            ')' => {
                depth -= 1;
                if depth < 0 {
                    bail!("error: invalid label selector \"{selector}\"");
                }
                cur.push(c);
            }
            ',' if depth == 0 => terms.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if depth != 0 {
        bail!("error: invalid label selector \"{selector}\"");
    }
    terms.push(cur);
    let valid_key = |key: &str| -> bool {
        let name = key.rsplit('/').next().unwrap_or("");
        !name.is_empty()
            && name.len() <= 63
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            && name
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            && name
                .chars()
                .last()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            && key.matches('/').count() <= 1
    };
    for term in terms {
        let term = term.trim();
        if term.is_empty() {
            bail!("error: invalid label selector \"{selector}\"");
        }
        let ok = if let Some(key) = term.strip_prefix('!') {
            valid_key(key.trim())
        } else if let Some((key, rest)) = term.split_once(" in ") {
            valid_key(key.trim())
                && rest.trim().starts_with('(')
                && rest.trim().ends_with(')')
                && rest
                    .trim()
                    .trim_matches(|c| c == '(' || c == ')')
                    .split(',')
                    .all(|v| !v.trim().is_empty())
        } else if let Some((key, rest)) = term.split_once(" notin ") {
            valid_key(key.trim())
                && rest.trim().starts_with('(')
                && rest.trim().ends_with(')')
                && rest
                    .trim()
                    .trim_matches(|c| c == '(' || c == ')')
                    .split(',')
                    .all(|v| !v.trim().is_empty())
        } else if let Some((key, _)) = term
            .split_once("!=")
            .or_else(|| term.split_once("=="))
            .or_else(|| term.split_once('='))
        {
            valid_key(key.trim())
        } else {
            valid_key(term)
        };
        if !ok {
            bail!("error: invalid label selector \"{selector}\"");
        }
    }
    Ok(())
}

fn validate_field_selector(selector: &str) -> Result<()> {
    if selector.trim().is_empty() {
        return Ok(());
    }
    for term in selector.split(',') {
        let term = term.trim();
        let split = term
            .split_once("!=")
            .or_else(|| term.split_once("=="))
            .or_else(|| term.split_once('='));
        match split {
            Some((key, _))
                if !key.trim().is_empty()
                    && key.trim().chars().all(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, '.' | '/' | '-' | '_')
                    }) => {}
            _ => bail!("error: invalid field selector \"{selector}\""),
        }
    }
    Ok(())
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
    // Helm plugin dispatch: a non-builtin first word may be an
    // installed plugin; its flags belong to the plugin (the
    // dispatch in cmd_helm errors listing subcommands when no
    // such plugin exists).
    if command == "helm"
        && let Some(first) = opts.rest.first()
        && !super::HELM_BUILTIN_SUBCOMMANDS.contains(&first.as_str())
        && !first.starts_with('-')
    {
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

/// Client for paths that can complete without a server under
/// `--dry-run=client` (create/apply/replace/run/... previews):
/// with no kubeconfig present the preview still works, like
/// kubectl. `None` only for client dry-run when connecting
/// failed and the user did not explicitly name a kubeconfig /
/// context / identity — an explicit `--kubeconfig /nonexistent`
/// or `--context typo` is still an error, not a silent preview
/// against the default namespace. Any non-dry-run (or server
/// dry-run) path gets `Some(client)` or the connect error.
pub(crate) async fn connect_optional_client_dry(opts: &GlobalOpts) -> Result<Option<KubeClient>> {
    validate_server_combo(opts)?;
    if !is_client_dry(opts) {
        return Ok(Some(connect(opts).await?));
    }
    if let Some(kubeconfig) = &opts.kubeconfig {
        for path in crate::util::kubeconfig_paths(Some(kubeconfig)) {
            if !std::path::Path::new(&path).exists() {
                bail!("error: stat {path}: no such file or directory");
            }
        }
    }
    let explicit_target = opts.kubeconfig.is_some()
        // $KUBECONFIG names a config just as explicitly as the flag.
        || std::env::var_os("KUBECONFIG").is_some_and(|v| !v.is_empty())
        || opts.context.is_some()
        || opts.cluster.is_some()
        || opts.user.is_some()
        || opts.impersonate.is_some()
        || !opts.impersonate_groups.is_empty()
        || opts.token.is_some()
        || opts.server.is_some();
    match connect(opts).await {
        Ok(client) => Ok(Some(client)),
        // An explicit but empty/context-less kubeconfig is an
        // offline preview request, not a typo'd context: no
        // host config (or its exec plugin) is consulted (#99).
        Err(e)
            if opts.kubeconfig.is_some()
                && opts.context.is_none()
                && e.to_string()
                    .contains("failed to determine current context") =>
        {
            Ok(None)
        }
        Err(e) if explicit_target => Err(e),
        Err(_) => Ok(None),
    }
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
    fn port_forward_zero_and_attached_p_and_helm_s() {
        let parse = |cmd: &str, args: &[&str]| {
            parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        assert!(parse("port-forward", &["pod/worker", "0:8080"]).is_ok());
        assert!(parse("port-forward", &["pod/worker", "8080:0"]).is_err());
        assert!(parse("port-forward", &["pod/worker", ":8080"]).is_ok());
        // Attached -p value is not a global -A/-w/-i/-p/-t cluster.
        let o = parse(
            "helm",
            &["registry", "login", "myreg.example", "-u", "alice", "-pwit"],
        )
        .unwrap();
        assert!(o.rest.contains(&"-pwit".to_string()), "{:?}", o.rest);
        assert!(!o.watch);
        // helm -s before template is --show-only.
        let o = parse(
            "helm",
            &["-s", "templates/a.yaml", "template", "rel", "./chart"],
        )
        .unwrap();
        assert!(o.server.is_none());
        assert!(o.rest.contains(&"--show-only".to_string()));
        let o = parse(
            "helm",
            &["-stemplates/a.yaml", "template", "rel", "./chart"],
        )
        .unwrap();
        assert!(o.server.is_none());
        assert!(o.rest.contains(&"--show-only".to_string()));
        // helm test flags parse.
        assert!(parse("helm", &["test", "rel", "--timeout", "60s", "--logs"]).is_ok());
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

    #[test]
    fn extra_positionals_and_invalid_values_rejected_before_connect() {
        let parse = |cmd: &str, args: &[&str]| {
            parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        // Extra positionals are usage errors, never ignored.
        for (cmd, args) in [
            ("version", &["--client", "extra"][..]),
            ("api-versions", &["extra"][..]),
            ("cluster-info", &["extra"][..]),
            ("events", &["extra"][..]),
            ("completion", &["bash", "extra"][..]),
            ("explain", &["pod", "extra"][..]),
            ("attach", &["pod", "extra"][..]),
            ("cp", &["a", "b", "c"][..]),
            ("logs", &["pod", "extra"][..]),
            ("edit", &["pod/a", "b"][..]),
            ("apply", &["extra", "-f", "/tmp/cm.yaml"][..]),
            ("create", &["configmap", "cm", "extra"][..]),
            ("create", &["namespace", "ns1", "extra"][..]),
            ("config", &["view", "extra"][..]),
            ("config", &["use-context", "a", "b"][..]),
            ("auth", &["whoami", "extra"][..]),
            ("auth", &["can-i", "get", "pods", "name", "extra"][..]),
            ("top", &["pods", "a", "b"][..]),
            ("plugin", &["list", "extra"][..]),
            ("exec", &["pod", "extra", "--", "ls"][..]),
        ] {
            assert!(parse(cmd, args).is_err(), "{cmd} {args:?}");
        }
        // Missing positionals / required flags.
        for (cmd, args) in [
            ("get", &[][..]),
            ("describe", &[][..]),
            ("completion", &[][..]),
            ("scale", &["deploy/web"][..]),
            ("patch", &["pod/web"][..]),
            ("expose", &["deploy/web"][..]),
            ("run", &["web"][..]),
            ("autoscale", &["deploy/web"][..]),
            ("apply", &[][..]),
            ("create", &[][..]),
            ("create", &["bogus-kind", "x"][..]),
            ("label", &["pod/web"][..]),
            ("taint", &["node1"][..]),
            ("wait", &["pod"][..]),
        ] {
            assert!(parse(cmd, args).is_err(), "{cmd} {args:?}");
        }
        // Invalid -o values, per command.
        for (cmd, args) in [
            ("version", &["--client", "-o", "bogus"][..]),
            ("version", &["--client", "-o", "wide"][..]),
            ("get", &["pods", "-o", "bogus"][..]),
            ("get", &["pods", "-o", "jsonpath="][..]),
            ("describe", &["pod", "-o", "json"][..]),
            ("config", &["view", "-o", "wide"][..]),
            ("config", &["get-contexts", "-o", "json"][..]),
            ("delete", &["pod/web", "-o", "wide"][..]),
            ("delete", &["pod/web", "-o", "bogus"][..]),
            ("capacity", &["-o", "yaml"][..]),
        ] {
            assert!(parse(cmd, args).is_err(), "{cmd} {args:?}");
        }
        // Invalid flag values.
        for (cmd, args) in [
            ("scale", &["deploy/web", "--replicas=banana"][..]),
            ("scale", &["deploy/web", "--replicas=-1"][..]),
            ("expose", &["deploy/web", "--port=70000"][..]),
            ("run", &["web", "--image=nginx", "--restart=Sometimes"][..]),
            ("patch", &["pod/web", "-p", "{}", "--type=bogus"][..]),
            ("patch", &["pod/web", "-p", "not-json"][..]),
            ("logs", &["pod", "--tail=banana"][..]),
            ("logs", &["pod", "--since=banana"][..]),
            ("get", &["pods", "-l", "app in (web"][..]),
            ("get", &["pods", "--field-selector", "bogus"][..]),
            ("autoscale", &["deploy/web", "--min=5", "--max=2"][..]),
            ("taint", &["node1", "k=v:BogusEffect"][..]),
            ("wait", &["pod/web", "--for=bogus"][..]),
            ("top", &["bogus"][..]),
            ("completion", &["powershell"][..]),
            ("create", &["deployment", "web"][..]),
            (
                "create",
                &["configmap", "cm", "--from-literal=noequals"][..],
            ),
        ] {
            assert!(parse(cmd, args).is_err(), "{cmd} {args:?}");
        }
        // Valid forms still parse (multi-name, slash forms,
        // assignments, command after --, output formats).
        for (cmd, args) in [
            ("version", &["--client", "-o", "json"][..]),
            ("version", &["--client", "--output=yaml"][..]),
            (
                "get",
                &["pods", "a", "b", "-o", "go-template={{.items}}"][..],
            ),
            ("get", &["pod/a", "svc/b"][..]),
            ("describe", &["pod", "a", "b"][..]),
            ("scale", &["deploy", "a", "b", "--replicas=2"][..]),
            ("label", &["pod/web", "app=web", "old-"][..]),
            ("set", &["image", "deploy/web", "app=nginx:1"][..]),
            ("exec", &["pod", "--", "ls", "-la"][..]),
            ("run", &["web", "--image=nginx", "--", "sleep", "1"][..]),
            ("config", &["view", "--minify", "-o", "json"][..]),
            ("config", &["get-contexts", "-o", "name"][..]),
            ("taint", &["nodes", "node1", "k=v:NoSchedule"][..]),
            ("delete", &["pod/web", "-o", "name"][..]),
            ("top", &["pods", "web-abc"][..]),
        ] {
            assert!(parse(cmd, args).is_ok(), "{cmd} {args:?}");
        }
    }

    #[test]
    fn get_filename_delete_output_and_api_resources_flags_parse() {
        let parse = |cmd: &str, args: &[&str]| {
            parse_args_for(cmd, &args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
        };
        // get -f: file, stdin, directory+recursive, URL; no
        // positional type mixed in (upstream: -f | TYPE).
        for args in [
            &["-f", "pod.yaml"][..],
            &["-f", "-"][..],
            &["-f", "dir/", "-R"][..],
            &["--filename=https://example.com/pod.yaml", "-o", "json"][..],
            &["-f", "a.yaml", "-f", "b.yaml", "-n", "prod"][..],
        ] {
            assert!(parse("get", args).is_ok(), "get {args:?}");
        }
        assert!(parse("get", &["pods", "-f", "pod.yaml"]).is_err());
        // get -f/-k --watch (and --watch-only) watches the named
        // objects upstream; -k excludes -f/-R/positionals.
        for args in [
            &["-f", "pod.yaml", "-w"][..],
            &["-f", "pod.yaml", "--watch-only"][..],
            &["-k", "dir/"][..],
            &["--kustomize=dir/", "-w", "-o", "json"][..],
        ] {
            assert!(parse("get", args).is_ok(), "get {args:?}");
        }
        for args in [
            &["pods", "-k", "dir/"][..],
            &["-k", "dir/", "-f", "pod.yaml"][..],
            &["-k", "dir/", "-R"][..],
        ] {
            assert!(parse("get", args).is_err(), "get {args:?}");
        }
        // describe -f/-k/-R: filename options, no TYPE mixed in.
        for args in [
            &["-f", "pod.yaml"][..],
            &["-f", "dir/", "-R"][..],
            &["-k", "dir/"][..],
        ] {
            assert!(parse("describe", args).is_ok(), "describe {args:?}");
        }
        for args in [
            &["pod", "-f", "pod.yaml"][..],
            &["-k", "dir/", "-f", "pod.yaml"][..],
            &["-k", "dir/", "-R"][..],
        ] {
            assert!(parse("describe", args).is_err(), "describe {args:?}");
        }
        // delete -k and --cascade/--wait/--timeout.
        for args in [
            &["-k", "dir/"][..],
            &["pod/web", "--cascade=orphan"][..],
            &["pod/web", "--cascade", "foreground"][..],
            &["pod/web", "--cascade"][..],
            &["pod/web", "--wait=false", "--timeout=5s"][..],
            &["pod/web", "--wait", "--timeout=0"][..],
            &["-f", "*.yaml", "--cascade=background"][..],
        ] {
            assert!(parse("delete", args).is_ok(), "delete {args:?}");
        }
        for args in [
            &["pod/web", "-k", "dir/"][..],
            &["-k", "dir/", "-f", "pod.yaml"][..],
            &["-k", "dir/", "-R"][..],
            &["-k", "dir/", "--all"][..],
            &["pod/web", "--cascade=bogus"][..],
            &["pod/web", "--cascade=true"][..],
            &["pod/web", "--wait=banana"][..],
            &["pod/web", "--timeout=banana"][..],
            &["pod/web", "--timeout=-5s"][..],
        ] {
            assert!(parse("delete", args).is_err(), "delete {args:?}");
        }
        // delete -o: object formats, but not wide (upstream).
        for fmt in [
            "name",
            "json",
            "yaml",
            "jsonpath={.metadata.name}",
            "go-template={{.metadata.name}}",
            "custom-columns=NAME:.metadata.name",
        ] {
            assert!(
                parse("delete", &["pod/web", "-o", fmt]).is_ok(),
                "delete -o {fmt}"
            );
            assert!(
                parse("delete", &["-f", "pod.yaml", "-o", fmt, "-R"]).is_ok(),
                "delete -f -o {fmt}"
            );
        }
        assert!(parse("delete", &["pod/web", "-o", "wide"]).is_err());
        // api-resources filters.
        for args in [
            &["-o", "wide"][..],
            &["-o", "name", "--namespaced=false"][..],
            &["--namespaced"][..],
            &["--api-group=apps"][..],
            &["--api-group", "apps", "--verbs=list,get"][..],
            &["--verbs", "list", "--verbs=get", "--sort-by=kind"][..],
            &["--sort-by=name", "--cached=false"][..],
            &["--categories=all"][..],
            &["--categories", "all,apps", "-o", "json"][..],
            &["-o", "yaml", "--categories=all", "--categories=apps"][..],
        ] {
            assert!(
                parse("api-resources", args).is_ok(),
                "api-resources {args:?}"
            );
        }
        for args in [
            &["--sort-by=banana"][..],
            &["--verbs="][..],
            &["--verbs=list,,get"][..],
            &["--api-group="][..],
            &["--namespaced=banana"][..],
            &["--categories="][..],
            &["--categories=all,,apps"][..],
            &["extra"][..],
        ] {
            assert!(
                parse("api-resources", args).is_err(),
                "api-resources {args:?}"
            );
        }
    }
}
