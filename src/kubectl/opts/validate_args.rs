use super::*;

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
    validate_args_a(command, opts)?;
    validate_args_b(command, opts)?;
    validate_args_c(command, opts)?;
    validate_args_d(command, opts)?;
    validate_args_e(command, opts)?;
    validate_args_f(command, opts)?;
    validate_args_g(command, opts)?;

    Ok(())
}

fn validate_args_a(command: &str, opts: &GlobalOpts) -> Result<bool> {
    let pos = positionals(&opts.rest);
    let sub = pos.first().map(|s| s.as_str()).unwrap_or("");
    let flag = |name: &str| flag_value(&opts.rest, name);
    let _unexpected = |arg: &str| validate_unexpected(command, arg);
    let at_most = |max: usize| validate_at_most(command, &pos, max);
    let exact = |n: usize, usage: &str| validate_exact(command, &pos, n, usage);
    let _type_names = |min_names: usize, usage: &str| validate_type_names(&pos, min_names, usage);
    let int_flag = |name: &str, min: i64, max: i64| validate_int_flag(opts, name, min, max);
    let _duration_flag = |name: &str| validate_duration_flag(opts, name);

    match command {
        "get" | "describe" => {
            // Upstream: (-f FILENAME | -k DIR | TYPE [NAME...]);
            // get -f/-k --watch watches those objects.
            // `get --raw=/healthz` needs no TYPE (#122): the raw
            // API path is the request.
            let raw = if command == "get" {
                flag("--raw")
            } else {
                None
            };
            if let Some(raw) = &raw {
                if !raw.starts_with('/') {
                    bail!("error: --raw must be an absolute API path");
                }
                if !pos.is_empty() || !opts.filename.is_empty() || kustomize_dir(opts).is_some() {
                    bail!(
                        "error: --raw and resource names/-f/--filename cannot be specified together"
                    );
                }
            }
            let kustomize = validate_filename_options(opts, &pos, false)?;
            if pos.is_empty() && opts.filename.is_empty() && kustomize.is_none() && raw.is_none() {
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
            if command == "events"
                && let Some(for_object) = flag("--for")
                && !for_object
                    .split_once('/')
                    .is_some_and(|(kind, name)| !kind.is_empty() && !name.is_empty())
            {
                bail!("error: --for must be TYPE/NAME");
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
            exact(1, "completion bash|zsh|fish|powershell")?;
            if !matches!(sub, "bash" | "zsh" | "fish" | "powershell") {
                bail!("error: unknown shell \"{sub}\" (bash|zsh|fish|powershell)");
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn validate_args_b(command: &str, opts: &GlobalOpts) -> Result<bool> {
    let pos = positionals(&opts.rest);
    let sub = pos.first().map(|s| s.as_str()).unwrap_or("");
    let _flag = |name: &str| flag_value(&opts.rest, name);
    let unexpected = |arg: &str| validate_unexpected(command, arg);
    let at_most = |max: usize| validate_at_most(command, &pos, max);
    let _exact = |n: usize, usage: &str| validate_exact(command, &pos, n, usage);
    let _type_names = |min_names: usize, usage: &str| validate_type_names(&pos, min_names, usage);
    let _int_flag = |name: &str, min: i64, max: i64| validate_int_flag(opts, name, min, max);
    let duration_flag = |name: &str| validate_duration_flag(opts, name);

    match command {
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
            "reconcile" => {
                if pos.len() > 1 {
                    return Err(unexpected(&pos[1]));
                }
                // `auth reconcile -f FILE` (#122): the RBAC
                // objects come from the file; without one there
                // is nothing to reconcile.
                if opts.filename.is_empty() {
                    bail!("error: must specify -f/--filename");
                }
            }
            _ => bail!("error: unknown auth subcommand \"{sub}\" (can-i|whoami|reconcile)"),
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
            // #143: a non-node resource type is an error, not a
            // node name (`taint pod web k=v:NoSchedule`).
            if let Some(first) = pos.first() {
                let ty = first.split('/').next().unwrap_or("");
                if crate::resource::registry().iter().any(|d| {
                    d.kind != "Node"
                        && !matches!(ty, "node" | "nodes" | "no")
                        && (d.gvr.resource == ty
                            || d.kind.eq_ignore_ascii_case(ty)
                            || d.aliases.contains(&ty))
                }) {
                    bail!("error: taint is only supported for nodes, got \"{ty}\"");
                }
            }
            let (nodes, taints): (Vec<&String>, Vec<&String>) = rest
                .iter()
                .partition(|a| !a.contains('=') && !a.contains(':') && !a.ends_with('-'));
            if nodes.is_empty() && opts.selector.is_none() && !opts.has("--all") {
                bail!("error: You must specify a node name.");
            }
            if taints.is_empty() {
                bail!("error: at least one taint update is required");
            }
            for taint in taints {
                let effect = taint.rsplit(':').next().unwrap_or("");
                let effect = effect.trim_suffix('-');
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
        _ => return Ok(false),
    }
    Ok(true)
}

fn validate_args_c(command: &str, opts: &GlobalOpts) -> Result<bool> {
    let pos = positionals(&opts.rest);
    let _sub = pos.first().map(|s| s.as_str()).unwrap_or("");
    let flag = |name: &str| flag_value(&opts.rest, name);
    let _unexpected = |arg: &str| validate_unexpected(command, arg);
    let at_most = |max: usize| validate_at_most(command, &pos, max);
    let _exact = |n: usize, usage: &str| validate_exact(command, &pos, n, usage);
    let type_names = |min_names: usize, usage: &str| validate_type_names(&pos, min_names, usage);
    let int_flag = |name: &str, min: i64, max: i64| validate_int_flag(opts, name, min, max);
    let duration_flag = |name: &str| validate_duration_flag(opts, name);

    match command {
        "apply" => {
            let kustomize = validate_filename_options(opts, &pos, true)?;
            if kustomize.is_none() && opts.filename.is_empty() {
                bail!("error: must specify one of -f and -k");
            }
            // #142 flag combinations, rejected before connecting.
            if opts.has("--force-conflicts") && !opts.has("--server-side") {
                bail!("error: --force-conflicts requires --server-side");
            }
            if opts.has("--server-side") && opts.has("--force") {
                bail!("error: --force cannot be used with --server-side");
            }
            if opts.has("--server-side")
                && matches!(opts.dry_run.as_deref(), Some("client" | "true"))
            {
                bail!("error: --dry-run=client cannot be used with --server-side");
            }
            if opts.has("--all") && !opts.has("--prune") {
                bail!("error: --all must be used with --prune");
            }
            let prune_allowlist = opts.flag_all("--prune-allowlist");
            if !prune_allowlist.is_empty() && !opts.has("--prune") {
                bail!("error: --prune-allowlist must be used with --prune");
            }
            parse_prune_allowlist(&prune_allowlist)?;
            if opts.has("--prune")
                && !opts.has("--all")
                && opts
                    .selector
                    .as_deref()
                    .map(|s| s.trim().is_empty())
                    .unwrap_or(true)
            {
                bail!("error: --prune requires a non-empty -l/--selector or --all");
            }
            if flag("--field-manager").as_deref() == Some("") {
                bail!("error: --field-manager must not be empty");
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
        "replace" => {
            at_most(0)?;
            if opts.filename.is_empty() {
                bail!("error: must specify -f/--filename");
            }
        }
        "diff" => {
            // diff takes FilenameOptions like apply: -f or -k
            // (#121); -k excludes -f/-R/positionals.
            let kustomize = validate_filename_options(opts, &pos, false)?;
            if kustomize.is_none() && opts.filename.is_empty() {
                bail!("error: must specify one of -f and -k");
            }
            if opts.has("--force-conflicts") && !opts.has("--server-side") {
                bail!("error: --force-conflicts requires --server-side");
            }
            if flag("--field-manager").as_deref() == Some("") {
                bail!("error: --field-manager must not be empty");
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
            // --patch-file is an alternative to --patch, and
            // --subresource (e.g. status) retargets either form
            // (#122); neither requires --patch itself.
            let patch_file = flag("--patch-file");
            if has_patch && patch_file.is_some() {
                bail!("error: --patch and --patch-file cannot be specified together");
            }
            if !has_patch && patch_file.is_none() {
                bail!("error: must specify --patch or --patch-file");
            }
            if let Some(path) = &patch_file {
                let text =
                    crate::fsutil::read_text_capped(std::path::Path::new(path), 16 * 1024 * 1024)
                        .ok_or_else(|| anyhow::anyhow!("error: cannot read --patch-file {path}"))?;
                if serde_json::from_str::<Value>(&text).is_err() {
                    bail!("error: invalid --patch-file value (not JSON)");
                }
            }
            if let Some(sub) = flag("--subresource")
                && (sub.is_empty() || !sub.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
            {
                bail!("error: invalid --subresource \"{sub}\"");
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
        _ => return Ok(false),
    }
    Ok(true)
}

fn validate_args_d(command: &str, opts: &GlobalOpts) -> Result<bool> {
    let pos = positionals(&opts.rest);
    let sub = pos.first().map(|s| s.as_str()).unwrap_or("");
    let flag = |name: &str| flag_value(&opts.rest, name);
    let _unexpected = |arg: &str| validate_unexpected(command, arg);
    let _at_most = |max: usize| validate_at_most(command, &pos, max);
    let _exact = |n: usize, usage: &str| validate_exact(command, &pos, n, usage);
    let type_names = |min_names: usize, usage: &str| validate_type_names(&pos, min_names, usage);
    let int_flag = |name: &str, min: i64, max: i64| validate_int_flag(opts, name, min, max);
    let duration_flag = |name: &str| validate_duration_flag(opts, name);

    match command {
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
        "set" => validate_set_args(opts, &pos, sub)?,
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
        _ => return Ok(false),
    }
    Ok(true)
}

fn validate_set_args(opts: &GlobalOpts, pos: &[String], sub: &str) -> Result<()> {
    let flag = |name: &str| flag_value(&opts.rest, name);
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
    } else if sub == "env" {
        // `set env TYPE NAME --from=configmap/NAME`
        // (or secret/NAME) needs no KEY=VALUE pairs
        // (#122); pairs may accompany --from.
        if let Some(from) = flag("--from") {
            let valid = from.split_once('/').is_some_and(|(kind, name)| {
                matches!(kind, "configmap" | "cm" | "secret") && !name.is_empty()
            });
            if !valid {
                bail!("error: --from must be configmap/NAME or secret/NAME");
            }
        } else if pairs.is_empty() && !opts.has("--list") {
            bail!("error: usage: set env TYPE NAME KEY=VALUE...|--from=configmap/NAME|--list");
        }
    } else if sub == "subject" {
        // `set subject rolebinding NAME --user=alice`
        // (also --group/--serviceaccount): the subjects
        // are flags, not KEY=VALUE pairs (#122).
        if !pairs.is_empty() {
            bail!("error: usage: set subject TYPE NAME --user/--group/--serviceaccount");
        }
        if opts.user.is_none() && flag("--group").is_none() && flag("--serviceaccount").is_none() {
            bail!("error: set subject requires --user/--group/--serviceaccount");
        }
    } else if matches!(sub, "serviceaccount" | "sa") {
        // `set serviceaccount TYPE NAME SA`: the SA is
        // the last positional, not a KEY=VALUE pair.
        if names.len() != 2 || !pairs.is_empty() {
            bail!("error: usage: set serviceaccount TYPE NAME SERVICEACCOUNT");
        }
    } else if pairs.is_empty() {
        bail!("error: usage: set {sub} TYPE NAME KEY=VALUE...");
    }
    Ok(())
}

fn validate_args_e(command: &str, opts: &GlobalOpts) -> Result<bool> {
    let pos = positionals(&opts.rest);
    let _sub = pos.first().map(|s| s.as_str()).unwrap_or("");
    let flag = |name: &str| flag_value(&opts.rest, name);
    let unexpected = |arg: &str| validate_unexpected(command, arg);
    let _at_most = |max: usize| validate_at_most(command, &pos, max);
    let _exact = |n: usize, usage: &str| validate_exact(command, &pos, n, usage);
    let type_names = |min_names: usize, usage: &str| validate_type_names(&pos, min_names, usage);
    let int_flag = |name: &str, min: i64, max: i64| validate_int_flag(opts, name, min, max);
    let duration_flag = |name: &str| validate_duration_flag(opts, name);

    match command {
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
            // TYPE NAME..., or TYPE with a selector selecting the
            // names (`wait pod -l app=web`, #121); the handler
            // lists+filters in the selector form.
            let selector_given = opts
                .selector
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
                || opts
                    .field_selector
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
            if pos.is_empty() {
                bail!("error: usage: wait TYPE NAME --for=condition=Ready");
            }
            type_names(
                usize::from(!selector_given),
                "wait TYPE NAME --for=condition=Ready",
            )?;
            duration_flag("--timeout")?;
            if let Some(cond) = flag("--for")
                && cond != "delete"
                && cond != "create"
                && !cond.starts_with("condition=")
                && !cond.starts_with("jsonpath=")
            {
                bail!(
                    "error: invalid --for value \"{cond}\" (condition=NAME|create|delete|jsonpath=EXPR)"
                );
            }
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn validate_args_f(command: &str, opts: &GlobalOpts) -> Result<bool> {
    let pos = positionals(&opts.rest);
    let _sub = pos.first().map(|s| s.as_str()).unwrap_or("");
    let flag = |name: &str| flag_value(&opts.rest, name);
    let unexpected = |arg: &str| validate_unexpected(command, arg);
    let at_most = |max: usize| validate_at_most(command, &pos, max);
    let exact = |n: usize, usage: &str| validate_exact(command, &pos, n, usage);
    let type_names = |min_names: usize, usage: &str| validate_type_names(&pos, min_names, usage);
    let _int_flag = |name: &str, min: i64, max: i64| validate_int_flag(opts, name, min, max);
    let duration_flag = |name: &str| validate_duration_flag(opts, name);

    match command {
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
            // `-l SELECTOR` / `--all` select the objects instead
            // of naming them (#122): `label pods -l app=web k=v`,
            // `annotate pods --all k=v`. TYPE is still required
            // (pos[0] above; a lone KEY=VALUE has no pairs left
            // in after_type and fails the pairs check below).
            let select_by_label = opts.selector.is_some() || opts.has("--all");
            if (names.is_empty() && !select_by_label) || names.iter().any(|n| n.contains('/')) {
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
                    .unwrap_or_else(|| pair.trim_suffix('-'));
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
        _ => return Ok(false),
    }
    Ok(true)
}

fn validate_args_g(command: &str, opts: &GlobalOpts) -> Result<bool> {
    let pos = positionals(&opts.rest);
    let _sub = pos.first().map(|s| s.as_str()).unwrap_or("");
    let flag = |name: &str| flag_value(&opts.rest, name);
    let unexpected = |arg: &str| validate_unexpected(command, arg);
    let at_most = |max: usize| validate_at_most(command, &pos, max);
    let exact = |n: usize, usage: &str| validate_exact(command, &pos, n, usage);
    let type_names = |min_names: usize, usage: &str| validate_type_names(&pos, min_names, usage);
    let _int_flag = |name: &str, min: i64, max: i64| validate_int_flag(opts, name, min, max);
    let _duration_flag = |name: &str| validate_duration_flag(opts, name);

    match command {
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
        _ => return Ok(false),
    }
    Ok(true)
}

fn validate_unexpected(command: &str, arg: &str) -> anyhow::Error {
    anyhow::anyhow!("error: unexpected argument \"{arg}\" for {command}")
}

// At most `max` positionals; the first extra is named.
fn validate_at_most(command: &str, pos: &[String], max: usize) -> Result<()> {
    match pos.get(max) {
        Some(extra) => Err(validate_unexpected(command, extra)),
        None => Ok(()),
    }
}

fn validate_exact(command: &str, pos: &[String], n: usize, usage: &str) -> Result<()> {
    if pos.len() < n {
        bail!("error: usage: {usage}");
    }
    validate_at_most(command, pos, n)
}

// TYPE/NAME or TYPE NAME... with at least `min_names` names.
// A slash in a later name (deploy/a deploy/b) is not a name.
fn validate_type_names(pos: &[String], min_names: usize, usage: &str) -> Result<Vec<String>> {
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
}

fn validate_int_flag(opts: &GlobalOpts, name: &str, min: i64, max: i64) -> Result<Option<i64>> {
    match flag_value(&opts.rest, name) {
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
}

fn validate_duration_flag(opts: &GlobalOpts, name: &str) -> Result<()> {
    if let Some(v) = flag_value(&opts.rest, name)
        && crate::client::parse_duration_secs(&v).is_none()
    {
        bail!("error: invalid {name} value \"{v}\"");
    }
    Ok(())
}
