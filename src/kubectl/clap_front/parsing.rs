use super::*;

/// Matches chain from the top command down to the leaf, with the
/// subcommand path. An external subcommand (helm plugin, unknown
/// subcommand word) ends the chain with its verbatim args.
pub(super) struct Parsed {
    pub(super) chain: Vec<ArgMatches>,
    pub(super) path: Vec<String>,
    pub(super) external: Option<Vec<String>>,
}

pub(super) fn parse_tree(tree: Command, command: &str, args: &[String]) -> Result<Parsed> {
    let argv: Vec<String> = std::iter::once(command.to_string())
        .chain(args.iter().cloned())
        .collect();
    let matches = tree
        .clone()
        .try_get_matches_from(&argv)
        .map_err(|e| map_error(e, command, args, &tree))?;
    // Walk the subcommand chain, remembering which names are
    // defined subcommands at each level.
    let mut chain = vec![matches];
    let mut path = Vec::new();
    let mut level = tree;
    let mut external = None;
    while let Some((name, sub)) = chain.last().unwrap().subcommand() {
        let name = name.to_string();
        let sub = sub.clone();
        let defined: Option<Command> = level
            .get_subcommands()
            .find(|c| c.get_name() == name || c.get_aliases().any(|a| a == name))
            .cloned();
        path.push(name);
        match defined {
            Some(cmd) => {
                // Canonical name (ls -> list, dependencies -> dependency).
                *path.last_mut().unwrap() = cmd.get_name().to_string();
                level = cmd;
                chain.push(sub);
            }
            None => {
                external = Some(
                    sub.get_many::<std::ffi::OsString>("")
                        .map(|v| v.map(|s| s.to_string_lossy().to_string()).collect())
                        .unwrap_or_default(),
                );
                break;
            }
        }
    }
    Ok(Parsed {
        chain,
        path,
        external,
    })
}

/// Last value of a single-value global across the chain
/// (leaf level wins over parent levels).
pub(super) fn global_string(chain: &[ArgMatches], id: &str) -> Option<String> {
    chain
        .iter()
        .rev()
        .find_map(|m| m.get_one::<String>(id).cloned())
}

pub(super) fn global_bool(chain: &[ArgMatches], id: &str) -> bool {
    // try_get_one: not every level defines every global
    // (`debug` exists only on helm levels, #105).
    chain
        .iter()
        .rev()
        .find_map(|m| m.try_get_one::<bool>(id).ok().flatten().copied())
        .unwrap_or(false)
}

pub(super) fn global_present(chain: &[ArgMatches], id: &str) -> bool {
    chain.iter().any(|m| {
        m.contains_id(id) && m.value_source(id) == Some(clap::parser::ValueSource::CommandLine)
    })
}

pub(super) fn global_append(chain: &[ArgMatches], id: &str) -> Vec<String> {
    let mut out = Vec::new();
    for m in chain {
        if let Some(values) = m.get_many::<String>(id) {
            out.extend(values.cloned());
        }
    }
    out
}

/// Reconstruct `rest` for a leaf command: subcommand path, then
/// local-flag and positional occurrences in argv order (clap
/// occurrence indices), local flags normalized to `--long[=v]`.
pub(super) fn leaf_rest(tree_leaf: &Command, matches: &ArgMatches, path: &[String]) -> Vec<String> {
    let mut occurrences: Vec<(usize, String)> = Vec::new();
    for arg in tree_leaf.get_arguments() {
        let id = arg.get_id().as_str();
        if GLOBAL_IDS.contains(&id) || id == "after_dashdash" {
            continue;
        }
        let Some(indices) = matches.indices_of(id) else {
            continue;
        };
        let indices: Vec<usize> = indices.collect();
        if id == "args" {
            if let Some(values) = matches.get_many::<String>(id) {
                for (idx, value) in indices.iter().zip(values) {
                    occurrences.push((*idx, value.clone()));
                }
            }
            continue;
        }
        let long = arg.get_long().unwrap_or(id);
        let is_bool = arg.is_require_equals_set()
            && arg
                .get_num_args()
                .is_some_and(|r| r.min_values() == 0 && r.max_values() == 1);
        if is_bool {
            let values = matches.get_many::<bool>(id).into_iter().flatten();
            for (idx, value) in indices.iter().zip(values) {
                occurrences.push((
                    *idx,
                    if *value {
                        format!("--{long}")
                    } else {
                        format!("--{long}=false")
                    },
                ));
            }
        } else if let Some(values) = matches.get_many::<String>(id) {
            for (idx, value) in indices.iter().zip(values) {
                occurrences.push((*idx, format!("--{long}={value}")));
            }
        }
    }
    occurrences.sort_by_key(|(idx, _)| *idx);
    let mut rest: Vec<String> = path.to_vec();
    rest.extend(occurrences.into_iter().map(|(_, tok)| tok));
    rest
}

/// The leaf `Command` definition for a resolved path, for
/// rest reconstruction.
pub(super) fn leaf_command(tree: &Command, path: &[String]) -> Option<Command> {
    let mut level = tree.clone();
    for name in path {
        let subs: Vec<Command> = level.get_subcommands().cloned().collect();
        level = subs.into_iter().find(|c| c.get_name() == name)?;
    }
    Some(level)
}

/// Subcommand-name validation with the established messages.
/// Runs after inapplicable-global validation, matching the old
/// order. Helm plugins and unknown kubectl commands skip it.
pub(super) fn validate_subcommand(command: &str, path: &[String], rest: &[String]) -> Result<()> {
    let sub = path.first().map(|s| s.as_str()).unwrap_or("");
    let sub2 = path.get(1).map(|s| s.as_str()).unwrap_or("");
    match command {
        "auth" => {
            if !matches!(sub, "can-i" | "whoami" | "reconcile") {
                bail!("error: unknown auth subcommand \"{sub}\" (can-i|whoami|reconcile)");
            }
        }
        "certificate" => {
            if !matches!(sub, "approve" | "deny") {
                bail!("error: unknown certificate subcommand \"{sub}\" (approve|deny)");
            }
        }
        "rollout" => {
            if !matches!(
                sub,
                "status" | "history" | "restart" | "pause" | "resume" | "undo"
            ) {
                bail!("error: unknown rollout subcommand \"{sub}\"");
            }
        }
        "set" => {
            if !matches!(
                sub,
                "image" | "env" | "resources" | "selector" | "subject" | "serviceaccount" | "sa"
            ) {
                bail!(
                    "error: unknown set subcommand \"{sub}\" (image|env|resources|selector|subject|serviceaccount)"
                );
            }
        }
        "config" => {
            if !matches!(
                sub,
                "view"
                    | "current-context"
                    | "get-contexts"
                    | "use-context"
                    | "set-context"
                    | "delete-context"
                    | "rename-context"
                    | "set-cluster"
                    | "set-credentials"
                    | "unset"
                    | "get-clusters"
                    | "get-users"
                    | "set"
                    | "delete-cluster"
                    | "delete-user"
            ) {
                bail!("error: unknown config subcommand \"{sub}\"");
            }
        }
        "kubecm" => {
            if sub != "merge" {
                bail!("error: unknown kubecm subcommand \"{sub}\" (merge)");
            }
        }
        "helm" => validate_helm_subcommand(sub, sub2, rest)?,
        "krew" => validate_krew_subcommand(sub, sub2)?,
        _ => {}
    }
    Ok(())
}

fn validate_helm_subcommand(sub: &str, sub2: &str, rest: &[String]) -> Result<()> {
    match sub {
        "" => bail!(
            "error: unknown helm subcommand \"\" (template, lint, show, install, upgrade, uninstall, list, history, status, get, rollback, repo, search, package, pull, create, env, dependency, test, registry, plugin, verify, completion, help)"
        ),
        "repo" => {
            if !matches!(sub2, "add" | "list" | "update" | "remove" | "index") {
                bail!("error: unknown helm repo subcommand \"{sub2}\"");
            }
        }
        "search" => {
            if !matches!(sub2, "repo" | "hub") {
                bail!("error: unknown helm search subcommand \"{sub2}\" (repo|hub)");
            }
        }
        "get" => {
            let what = rest.get(1).map(|s| s.as_str()).unwrap_or("");
            if !matches!(
                what,
                "manifest" | "values" | "notes" | "hooks" | "metadata" | "all"
            ) {
                bail!("error: unknown helm get subcommand \"{what}\"");
            }
        }
        "dependency" => {
            if !matches!(sub2, "list" | "update" | "build") {
                bail!("error: unknown helm dependency subcommand \"{sub2}\"");
            }
        }
        "registry" => {
            if !matches!(sub2, "login" | "logout") {
                bail!("error: unknown helm registry subcommand \"{sub2}\" (login|logout)");
            }
        }
        "plugin" if !matches!(sub2, "install" | "list" | "uninstall" | "update") => {
            bail!(
                "error: unknown helm plugin subcommand \"{sub2}\" (list|install|uninstall|update)"
            );
        }
        _ => {}
    }
    Ok(())
}

fn validate_krew_subcommand(sub: &str, sub2: &str) -> Result<()> {
    match sub {
        "index" => {
            if !matches!(sub2, "list" | "add" | "remove") {
                bail!("error: unknown krew index subcommand \"{sub2}\" (list|add|remove)");
            }
        }
        "update" | "search" | "info" | "list" | "install" | "uninstall" | "upgrade" | "version"
        | "help" => {}
        other => bail!(
            "error: unknown krew subcommand \"{other}\" (index, update, search, info, list, install, uninstall, upgrade, version)"
        ),
    }
    Ok(())
}

pub(crate) fn parse(command: &str, args: &[String]) -> Result<GlobalOpts> {
    let known = KNOWN_COMMANDS.contains(&command);
    let rewritten = rewrite_args(command, args)?;
    let tree = command_tree(command);
    let parsed = parse_tree(tree.clone(), command, &rewritten)?;
    let chain = &parsed.chain;
    let leaf_matches = chain.last().unwrap();

    let mut opts = GlobalOpts {
        namespace: global_string(chain, "namespace"),
        all_namespaces: global_bool(chain, "all_namespaces"),
        output: global_string(chain, "output"),
        selector: global_string(chain, "selector"),
        field_selector: global_string(chain, "field_selector"),
        sort_by: global_string(chain, "sort_by"),
        show_labels: global_bool(chain, "show_labels"),
        no_headers: global_bool(chain, "no_headers"),
        ..Default::default()
    };
    parse_globals(
        &mut opts,
        chain,
        command,
        &tree,
        &parsed,
        leaf_matches,
        known,
    )?;

    let helm_plugin = command == "helm"
        && parsed.external.is_some()
        && parsed.path.first().is_some_and(|first| {
            !crate::helm::cli::HELM_BUILTIN_SUBCOMMANDS.contains(&first.as_str())
        });
    if let Some(external) = &parsed.external {
        opts.rest = parsed.path.clone();
        opts.rest.extend(external.iter().cloned());
    } else if !known {
        // Unknown kubectl command: trailing verbatim args, with
        // `--` split out like every other command.
        let mut rest: Vec<String> = leaf_matches
            .get_many::<String>("args")
            .map(|v| v.cloned().collect())
            .unwrap_or_default();
        if let Some(pos) = rest.iter().position(|a| a == "--") {
            opts.after_dashdash = rest.split_off(pos + 1);
            rest.pop();
        }
        opts.rest = rest;
    } else if let Some(leaf_cmd) = leaf_command(&tree, &parsed.path) {
        // A parent with no subcommand chosen has no positional
        // args of its own; rest is just the path and subcommand
        // validation below reports the missing word.
        let is_leaf = leaf_cmd.get_subcommands().next().is_none();
        opts.rest = if is_leaf {
            leaf_rest(&leaf_cmd, leaf_matches, &parsed.path)
        } else {
            parsed.path.clone()
        };
        if is_leaf {
            opts.after_dashdash = leaf_matches
                .get_many::<String>("after_dashdash")
                .map(|v| v.cloned().collect())
                .unwrap_or_default();
        }
        // `--` only separates a command for exec/run/debug (and
        // `create deployment|job|cronjob`, whose container command
        // it is, #121); everywhere else the tokens after it are
        // ordinary positionals (`helm verify -- -chart.tgz`,
        // #105). Fold them back into rest behind the `--`
        // marker so positionals() sees them verbatim while flag
        // scanners stop at the marker.
        let dashdash_is_command = matches!(command, "exec" | "run" | "debug")
            || (command == "create"
                && matches!(
                    positionals(&opts.rest).first().map(|s| s.as_str()),
                    Some("deployment" | "deploy" | "job" | "cronjob" | "cj")
                ));
        if !dashdash_is_command && !opts.after_dashdash.is_empty() {
            opts.rest.push("--".into());
            opts.rest.append(&mut opts.after_dashdash);
        }
    }

    parse_validate_empty(&opts, &rewritten, known, helm_plugin, command, &parsed)?;
    validate_args(command, &opts)?;
    opts.typed = super::typed::TypedCommand::from_command(command, &opts);
    Ok(opts)
}

pub(super) fn parse_globals(
    opts: &mut GlobalOpts,
    chain: &[ArgMatches],
    command: &str,
    tree: &Command,
    parsed: &Parsed,
    leaf_matches: &ArgMatches,
    _known: bool,
) -> Result<()> {
    // --watch / --watch-only: last occurrence wins for `watch`.
    {
        let mut events: Vec<(usize, usize, bool, bool)> = Vec::new();
        for (level, m) in chain.iter().enumerate() {
            for (id, only) in [("watch", false), ("watch_only", true)] {
                if let (Some(values), Some(indices)) = (m.get_many::<bool>(id), m.indices_of(id)) {
                    for (idx, value) in indices.zip(values) {
                        events.push((level, idx, only, *value));
                    }
                }
            }
        }
        events.sort_by_key(|(level, idx, _, _)| (*level, *idx));
        for (_, _, only, value) in events {
            opts.watch = value;
            opts.watch_set = true;
            if only {
                opts.watch_only = value;
            }
        }
    }
    opts.color = match global_string(chain, "color").as_deref() {
        None => false,
        Some("always" | "true" | "yes" | "1") => true,
        Some("never" | "false" | "no" | "0") => false,
        Some("auto") => std::io::IsTerminal::is_terminal(&std::io::stdout()),
        Some(other) => bail!("error: invalid --color value \"{other}\" (always|never|auto)"),
    };
    opts.show_managed_fields = global_bool(chain, "show_managed_fields");
    opts.ignore_not_found = global_bool(chain, "ignore_not_found");
    opts.ignore_not_found_set = global_present(chain, "ignore_not_found");
    opts.filename = global_append(chain, "filename");
    opts.dry_run = match global_string(chain, "dry_run").as_deref() {
        None => None,
        Some("none" | "false") => None,
        Some(v @ ("client" | "server" | "true")) => Some(v.to_string()),
        Some(other) => {
            bail!("error: invalid --dry-run value \"{other}\" (client|server|none)")
        }
    };
    opts.context = global_string(chain, "context");
    opts.kubeconfig = global_string(chain, "kubeconfig");
    opts.cluster = global_string(chain, "cluster");
    opts.user = global_string(chain, "user");
    opts.impersonate = global_string(chain, "impersonate");
    opts.impersonate_groups = global_append(chain, "impersonate_groups");
    opts.token = global_string(chain, "token");
    opts.token_file = global_string(chain, "token_file");
    opts.insecure = global_bool(chain, "insecure");
    opts.insecure_set = global_present(chain, "insecure");
    opts.server = global_string(chain, "server");
    opts.debug = global_bool(chain, "debug");
    opts.request_timeout = global_string(chain, "request_timeout");
    opts.verbosity = global_string(chain, "verbosity");
    opts.certificate_authority = global_string(chain, "certificate_authority");
    opts.client_certificate = global_string(chain, "client_certificate");
    opts.client_key = global_string(chain, "client_key");
    opts.impersonate_uid = global_string(chain, "impersonate_uid");
    opts.cache_dir = global_string(chain, "cache_dir");
    opts.tls_server_name = global_string(chain, "tls_server_name");

    // Helm values files in CLI order: -f occurrences before the
    // subcommand, then -f/--values interleaved at the leaf.
    if command == "helm" {
        let mut ordered: Vec<String> = Vec::new();
        for m in &chain[..chain.len() - 1] {
            if let Some(values) = m.get_many::<String>("filename") {
                ordered.extend(values.cloned());
            }
        }
        let mut leaf_events: Vec<(usize, String)> = Vec::new();
        let leaf_has_values = leaf_command(tree, &parsed.path)
            .is_some_and(|c| c.get_arguments().any(|a| a.get_id() == "values"));
        for id in ["filename", "values"] {
            if id == "values" && !leaf_has_values {
                continue;
            }
            if let (Some(values), Some(indices)) = (
                leaf_matches.get_many::<String>(id),
                leaf_matches.indices_of(id),
            ) {
                for (idx, value) in indices.zip(values) {
                    leaf_events.push((idx, value.clone()));
                }
            }
        }
        leaf_events.sort_by_key(|(idx, _)| *idx);
        ordered.extend(leaf_events.into_iter().map(|(_, v)| v));
        opts.ordered_values = ordered;
    }
    Ok(())
}

pub(super) fn parse_validate_empty(
    opts: &GlobalOpts,
    rewritten: &[String],
    known: bool,
    helm_plugin: bool,
    command: &str,
    parsed: &Parsed,
) -> Result<()> {
    // Inline empty values (`--flag=`, `-f=`) are usage errors;
    // space-form empty identity values likewise (an empty context
    // or token silently falling back is a wrong-cluster hazard).
    for tok in rewritten.iter().take_while(|a| a.as_str() != "--") {
        if let Some((flag, value)) = tok.split_once('=')
            && flag.starts_with('-')
            && value.is_empty()
            && !matches!(flag, "--color" | "--dry-run" | "--cascade")
        {
            bail!("error: flag {flag} needs a value");
        }
    }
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
        ("--token-file", &opts.token_file),
        ("--server", &opts.server),
        ("--request-timeout", &opts.request_timeout),
        ("-v/--v", &opts.verbosity),
        ("--certificate-authority", &opts.certificate_authority),
        ("--client-certificate", &opts.client_certificate),
        ("--client-key", &opts.client_key),
        ("--as-uid", &opts.impersonate_uid),
        ("--cache-dir", &opts.cache_dir),
        ("--tls-server-name", &opts.tls_server_name),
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

    if known && !helm_plugin {
        validate_globals(command, opts)?;
        validate_subcommand(command, &parsed.path, &opts.rest)?;
    }
    Ok(())
}
