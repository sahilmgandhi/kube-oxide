use super::*;

pub(crate) fn valid_port_spec(spec: &str) -> bool {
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

pub(crate) fn validate_create_args(opts: &GlobalOpts, pos: &[String]) -> Result<()> {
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
    validate_create_kind(kind)?;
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

fn validate_create_kind(kind: &str) -> Result<()> {
    match kind {
        "namespace"
        | "ns"
        | "configmap"
        | "cm"
        | "secret"
        | "serviceaccount"
        | "sa"
        | "deployment"
        | "deploy"
        | "job"
        | "cronjob"
        | "cj"
        | "service"
        | "svc"
        | "token"
        | "ingress"
        | "ing"
        | "role"
        | "clusterrole"
        | "rolebinding"
        | "clusterrolebinding"
        | "quota"
        | "resourcequota"
        | "priorityclass"
        | "pc"
        | "pdb"
        | "poddisruptionbudget" => {}
        other => bail!("error: unknown create type \"{other}\""),
    }
    Ok(())
}

pub(crate) fn validate_config_args(opts: &GlobalOpts, pos: &[String]) -> Result<()> {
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
        "get-clusters" => (0, 0, "config get-clusters"),
        "get-users" => (0, 0, "config get-users"),
        "set" => (2, 2, "config set PROPERTY VALUE"),
        "delete-cluster" => (1, 1, "config delete-cluster NAME"),
        "delete-user" => (1, 1, "config delete-user NAME"),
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
pub(crate) fn validate_output(command: &str, opts: &GlobalOpts) -> Result<()> {
    let Some(output) = opts.output.as_deref() else {
        return Ok(());
    };
    if command == "kubecm" {
        return Ok(()); // -o is the output file path there.
    }
    let generic = matches!(output, "json" | "yaml" | "kyaml" | "name" | "wide")
        || [
            "jsonpath=",
            "jsonpath-file=",
            "jsonpath-as-json=",
            "jsonpath-as-json-file=",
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
    // Template/column/jsonpath files must exist before connecting.
    for prefix in [
        "go-template-file=",
        "custom-columns-file=",
        "jsonpath-file=",
        "jsonpath-as-json-file=",
    ] {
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
        | "certificate" => matches!(output, "json" | "yaml" | "kyaml" | "name"),
        // delete prints the deleted object(s): every generic
        // format except wide (upstream has no wide for delete).
        "delete" => output != "wide",
        "rollout" => {
            matches!(sub, "restart" | "pause" | "resume" | "undo")
                && matches!(output, "json" | "yaml" | "kyaml" | "name")
        }
        "version" => matches!(output, "json" | "yaml" | "kyaml"),
        // auth whoami prints the SelfSubjectReview (#136);
        // can-i/reconcile have no -o upstream.
        "auth" => sub == "whoami" && matches!(output, "json" | "yaml" | "kyaml"),
        // events prints the Event list via print_objects (#120).
        "events" => matches!(output, "json" | "yaml" | "kyaml"),
        "config" => match sub {
            "view" => {
                matches!(output, "json" | "yaml" | "kyaml")
                    || output.starts_with("jsonpath=")
                    || output.starts_with("jsonpath-file=")
                    || output.starts_with("jsonpath-as-json=")
                    || output.starts_with("jsonpath-as-json-file=")
                    || output.starts_with("go-template=")
                    || output.starts_with("go-template-file=")
            }
            "get-contexts" => output == "name",
            _ => false,
        },
        "api-resources" => matches!(output, "wide" | "name" | "json" | "yaml" | "kyaml"),
        "capacity" | "conform" | "validate" => output == "json",
        "popeye" => matches!(output, "json" | "yaml" | "kyaml"),
        // Commands with no -o in kubectl.
        _ => false,
    };
    if !allowed {
        bail!("error: output format \"{output}\" not recognized for {command}");
    }
    Ok(())
}

pub(crate) fn validate_selector(selector: &str) -> Result<()> {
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

pub(crate) fn validate_field_selector(selector: &str) -> Result<()> {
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

/// #136: --as-uid/--as-group without --as is a client error
/// (rc=1, upstream), checked after parsing so cached/offline
/// paths (api-resources warm cache) cannot bypass it; connect
/// re-checks the merged kubeconfig impersonation.
pub(crate) fn validate_impersonation(opts: &GlobalOpts) -> Result<()> {
    if opts.impersonate.is_none()
        && (opts.impersonate_uid.is_some() || !opts.impersonate_groups.is_empty())
    {
        bail!("error: --as-uid and --as-group require --as to be specified");
    }
    Ok(())
}

/// Globals that make no sense for a command are errors, not no-ops.
pub(crate) fn validate_globals(command: &str, opts: &GlobalOpts) -> Result<()> {
    // #126: value semantics for the connection globals, checked
    // for every command (including offline ones like config)
    // rather than silently ignored or failing at connect time.
    if let Some(timeout) = &opts.request_timeout
        && crate::client::parse_duration_secs(timeout).is_none()
    {
        bail!("error: invalid --request-timeout value \"{timeout}\"");
    }
    if let Some(level) = &opts.verbosity
        && !matches!(level.parse::<i64>(), Ok(n) if n >= 0)
    {
        bail!("error: invalid --v value \"{level}\" (non-negative integer)");
    }
    let used = globals_used(opts);
    validate_globals_dry_run(command, opts)?;
    // --filename/--watch are per-command flags in kubectl, not
    // globals: commands that cannot honor them must reject them
    // rather than silently ignore them (`logs --filename x`,
    // `logs -w`, `exec --filename x` all exited 0, #105). The
    // non-kubectl surfaces are covered by the allowed table
    // below (helm honors -f as values files; stern/tree/... do
    // not list either flag).
    // `auth reconcile -f FILE` is the one auth subcommand that
    // takes a filename (#122); can-i/whoami still reject it.
    let auth_reconcile =
        command == "auth" && opts.rest.first().map(|s| s.as_str()) == Some("reconcile");
    if !opts.filename.is_empty()
        && !auth_reconcile
        && !matches!(
            command,
            "get"
                | "describe"
                | "create"
                | "apply"
                | "delete"
                | "replace"
                | "diff"
                | "conform"
                | "validate"
                | "kubecm"
                | "helm"
                | "stern"
                | "tree"
                | "capacity"
                | "popeye"
                | "ctx"
                | "ns"
                | "krew"
        )
    {
        bail!("error: unknown flag: --filename for {command}");
    }
    if opts.watch_set
        && !matches!(
            command,
            "get"
                | "events"
                | "helm"
                | "krew"
                | "stern"
                | "tree"
                | "capacity"
                | "popeye"
                | "ctx"
                | "ns"
        )
        && !(command == "rollout" && opts.rest.first().map(|s| s.as_str()) == Some("status"))
    {
        bail!("error: unknown flag: --watch for {command}");
    }
    if opts.watch_only && command != "get" {
        bail!("error: unknown flag: --watch-only for {command}");
    }
    // Which globals each non-kubectl surface honors.
    let Some(allowed) = validate_globals_allowed(command) else {
        return Ok(());
    };
    for (name, is_used) in &used {
        if *is_used && !allowed.contains(name) {
            bail!("error: flag {name} is not supported for {command}");
        }
    }
    Ok(())
}

fn globals_used(opts: &GlobalOpts) -> [(&'static str, bool); 30] {
    [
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
        ("--token-file", opts.token_file.is_some()),
        ("--server", opts.server.is_some()),
        ("--request-timeout", opts.request_timeout.is_some()),
        ("-v/--v", opts.verbosity.is_some()),
        (
            "--certificate-authority",
            opts.certificate_authority.is_some(),
        ),
        ("--client-certificate", opts.client_certificate.is_some()),
        ("--client-key", opts.client_key.is_some()),
        ("--as-uid", opts.impersonate_uid.is_some()),
        ("--cache-dir", opts.cache_dir.is_some()),
        ("--tls-server-name", opts.tls_server_name.is_some()),
    ]
}

fn validate_globals_dry_run(command: &str, opts: &GlobalOpts) -> Result<()> {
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
    Ok(())
}

fn validate_globals_allowed(command: &str) -> Option<&'static [&'static str]> {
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
            "--token-file",
            "--server",
            "--request-timeout",
            "-v/--v",
            "--certificate-authority",
            "--client-certificate",
            "--client-key",
            "--as-uid",
            "--cache-dir",
            "--tls-server-name",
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
            "--token-file",
            "--server",
            "--request-timeout",
            "-v/--v",
            "--certificate-authority",
            "--client-certificate",
            "--client-key",
            "--as-uid",
            "--cache-dir",
            "--tls-server-name",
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
            "--token-file",
            "--server",
            "--request-timeout",
            "-v/--v",
            "--certificate-authority",
            "--client-certificate",
            "--client-key",
            "--as-uid",
            "--cache-dir",
            "--tls-server-name",
        ],
        "ctx" | "ns" => &["--kubeconfig", "--context"],
        "conform" | "validate" => &["-o/--output", "-f/--filename", "--kubeconfig", "--context"],
        "kubecm" => &["-o/--output", "-f/--filename"],
        // kubectl commands accept kubectl's global flags anywhere.
        _ => return None,
    };
    Some(allowed)
}
