// SPDX-License-Identifier: Apache-2.0
//! helm dispatch + template/install subcommands (split from helm_cmd.rs, #87).

use super::*;

mod install;
pub(crate) use install::helm_cmd_install;

/// Subcommands, shared by shell completion and man/completion
/// generation (`src/manpages.rs`).
pub(crate) const HELM_COMMANDS: &[&str] = &[
    "template",
    "lint",
    "show",
    "install",
    "upgrade",
    "uninstall",
    "list",
    "ls",
    "history",
    "status",
    "get",
    "rollback",
    "repo",
    "search",
    "package",
    "version",
    "env",
    "create",
    "pull",
    "push",
    "dependency",
    "dependencies",
    "test",
    "registry",
    "plugin",
    "verify",
    "completion",
    "help",
];

/// Positional arity per helm subcommand. Extra positionals used
/// to be silently ignored (`helm template a b c` rendered chart
/// `c`), which hides typos and diverges from Helm/cobra.
/// `args` is the typed positional list: for repo/search/
/// dependency the nested subcommand is already stripped, for
/// registry/plugin it is `args[0]`. Commands Helm allows to
/// repeat (lint/package/uninstall/repo remove/update) keep an
/// unbounded maximum and are looped by their handlers.
pub(crate) fn validate_helm_positionals(
    sub: &str,
    nested: Option<&str>,
    args: &[String],
    generate_name: bool,
) -> Result<()> {
    let (min, max, usage): (usize, usize, &str) = match (sub, nested) {
        ("template", _) => (1, 2, "[NAME] CHART"),
        ("lint", _) => (1, usize::MAX, "CHART..."),
        ("show", _) => (1, 2, "[chart|values|readme|crds|all] CHART"),
        ("install" | "upgrade", _) if generate_name => (1, 1, "CHART (--generate-name)"),
        ("install" | "upgrade", _) => (2, 2, "RELEASE CHART"),
        ("uninstall", _) => (1, usize::MAX, "RELEASE..."),
        ("list" | "ls", _) => (0, 0, ""),
        ("history" | "status" | "test", _) => (1, 1, "RELEASE"),
        ("get", _) => (2, 2, "manifest|values|notes|hooks|metadata|all RELEASE"),
        ("rollback", _) => (1, 2, "RELEASE [REVISION]"),
        ("repo", Some("add")) => (2, 2, "NAME URL"),
        ("repo", Some("list")) => (0, 0, ""),
        ("repo", Some("update")) => (0, usize::MAX, "[REPO...]"),
        ("repo", Some("remove")) => (1, usize::MAX, "NAME..."),
        ("repo", Some("index")) => (0, 1, "[DIR]"),
        ("search", _) => (0, 1, "[KEYWORD]"),
        ("package", _) => (1, usize::MAX, "CHART..."),
        ("env" | "version", _) => (0, 0, ""),
        ("completion", _) => (0, 1, "[bash|zsh|fish|powershell]"),
        ("help", _) => (0, usize::MAX, "[COMMAND...]"),
        ("create", _) => (1, 1, "NAME"),
        ("pull", _) => (1, 1, "CHART"),
        ("push", _) => (2, 2, "CHART.tgz oci://HOST[/REPO]"),
        ("dependency" | "dependencies", _) => (0, 1, "[CHART]"),
        ("verify", _) => (1, 1, "CHART.tgz"),
        ("registry", Some("login" | "logout")) => (1, 1, "HOST"),
        ("plugin", Some("list")) => (0, 0, ""),
        ("plugin", Some("install")) => (1, 1, "SOURCE"),
        ("plugin", Some("uninstall")) => (1, usize::MAX, "NAME..."),
        ("plugin", Some("update")) => (0, usize::MAX, "[NAME...]"),
        // Unknown nested subcommands get their specific error
        // from the handler; arity is not meaningful yet.
        ("repo" | "registry" | "plugin", _) => return Ok(()),
        _ => return Ok(()),
    };
    // registry/plugin args still carry the nested subcommand.
    let count = if matches!(sub, "registry" | "plugin") {
        args.len().saturating_sub(1)
    } else {
        args.len()
    };
    let label = match nested {
        Some(nested)
            if matches!(
                sub,
                "repo" | "search" | "dependency" | "registry" | "plugin"
            ) =>
        {
            format!("helm {sub} {nested}")
        }
        _ => format!("helm {sub}"),
    };
    if count < min {
        bail!(
            "Error: {label} requires {} argument(s) ({usage}), got {count}",
            if min == max {
                min.to_string()
            } else {
                format!("at least {min}")
            }
        );
    }
    if count > max {
        bail!("Error: {label} accepts at most {max} argument(s) ({usage}), got {count}");
    }
    Ok(())
}

pub(crate) fn generated_release_name() -> String {
    let suffix: String = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| format!("{}", d.as_secs() % 100000))
        .unwrap_or_default();
    format!("release-{suffix}")
}

pub(crate) async fn cmd_helm(opts: &GlobalOpts) -> Result<()> {
    crate::helm::set_capabilities(
        opts.typed.helm().kube_version().map(|s| s.to_string()),
        opts.typed.helm().api_versions(),
    );
    let sub = opts.typed.helm().subcommand().to_string();
    if matches!(
        sub.as_str(),
        "install"
            | "upgrade"
            | "uninstall"
            | "list"
            | "ls"
            | "history"
            | "status"
            | "get"
            | "rollback"
            | "test"
    ) {
        helm_validate_driver()?;
    }
    let mut args: Vec<String> = opts.typed.helm().args().to_vec();
    // Plugin dispatch: a non-builtin first word is an installed
    // plugin (`helm <plugin> [args...]`, args verbatim from raw
    // argv — the typed layer maps unknown words to template).
    // Builtins shadow plugins of the same name. Unknown words
    // keep the subcommand-listing error.
    if let Some(raw_sub) = opts.rest.first().map(|s| s.as_str())
        && !HELM_BUILTIN_SUBCOMMANDS.contains(&raw_sub)
        && !raw_sub.starts_with('-')
    {
        let namespace = opts
            .namespace
            .clone()
            .unwrap_or_else(|| context_namespace(opts).unwrap_or_else(|| "default".into()));
        return match find_plugin(&helm_plugins_dir(), raw_sub) {
            Some((meta, dir)) => {
                let code = run_plugin(&meta, &dir, &opts.rest[1..], &namespace)?;
                if code != 0 {
                    // Propagate the plugin's exit code exactly,
                    // via the typed exit error (no process::exit
                    // in library code, #97).
                    return Err(crate::util::ExitError(code).into());
                }
                Ok(())
            }
            None => {
                let plugins = list_plugins(&helm_plugins_dir());
                let plugin_list = if plugins.is_empty() {
                    String::new()
                } else {
                    format!(
                        "; installed plugins: {}",
                        plugins
                            .iter()
                            .map(|(meta, _)| meta.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                };
                bail!(
                    "error: unknown helm subcommand \"{raw_sub}\" (template, lint, show, \
                     install, upgrade, uninstall, list, history, status, get, rollback, \
                     repo, search, package, pull, push, create, env, dependency, test, registry, \
                     plugin, verify, completion, help){plugin_list}"
                )
            }
        };
    }
    if sub == "registry" {
        // Typed positionals do not know `-u` takes a value, so
        // `registry login HOST -u alice` counted alice as a
        // positional. Rebuild from raw argv for this subcommand.
        const VALUE_FLAGS: &[&str] = &[
            "--username",
            "-u",
            "--password",
            "-p",
            "--ca-file",
            "--cert-file",
            "--key-file",
        ];
        let mut cleaned = Vec::new();
        let mut iter = opts.rest.iter().skip(1);
        while let Some(arg) = iter.next() {
            if arg == "--" {
                cleaned.extend(iter.by_ref().cloned());
                break;
            } else if VALUE_FLAGS.contains(&arg.as_str()) {
                iter.next();
            } else if arg.starts_with('-') {
                continue;
            } else {
                cleaned.push(arg.clone());
            }
        }
        args = cleaned;
    }
    validate_helm_positionals(
        &sub,
        opts.rest.get(1).map(|s| s.as_str()),
        &args,
        opts.typed.helm().generate_name(),
    )?;
    let namespace = opts
        .namespace
        .clone()
        .unwrap_or_else(|| context_namespace(opts).unwrap_or_else(|| "default".into()));
    if let Some(r) = helm_dispatch_a(opts, &sub, &args, &namespace).await {
        return r;
    }
    if let Some(r) = helm_dispatch_b(opts, &sub, &args, &namespace).await {
        return r;
    }
    unreachable!("helm_dispatch dispatch")
}

async fn helm_dispatch_a(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    namespace: &str,
) -> Option<Result<()>> {
    if !matches!(
        sub,
        "template"
            | "show"
            | "lint"
            | "install"
            | "upgrade"
            | "uninstall"
            | "list"
            | "ls"
            | "history"
            | "status"
            | "get"
            | "rollback"
            | "repo"
            | "search"
            | "package"
            | "env"
    ) {
        return None;
    }
    let result: Result<()> = async {
        match sub {
            "template" | "show" => helm_cmd_template(opts, sub, args, namespace).await,
            // Helm lint accepts several charts; lint each in order.
            "lint" => {
                for chart in args {
                    helm_cmd_template(opts, sub, std::slice::from_ref(chart), namespace).await?;
                }
                Ok(())
            }
            "install" | "upgrade" => helm_cmd_install(opts, sub, args, namespace).await,
            // Helm uninstall accepts several releases.
            "uninstall" => {
                for release in args {
                    helm_cmd_uninstall(opts, sub, std::slice::from_ref(release), namespace).await?;
                }
                Ok(())
            }
            "list" | "ls" => helm_cmd_list(opts, sub, args, namespace).await,
            "history" => helm_cmd_history(opts, sub, args, namespace).await,
            "status" => helm_cmd_status(opts, sub, args, namespace).await,
            "get" => helm_cmd_get(opts, sub, args, namespace).await,
            "rollback" => helm_dispatch_rollback(opts, args, namespace).await,
            "repo" => cmd_helm_repo(opts).await,
            "search" => cmd_helm_search(opts).await,
            // Helm package accepts several charts.
            "package" => {
                for chart in args {
                    helm_cmd_package(opts, sub, std::slice::from_ref(chart), namespace).await?;
                }
                Ok(())
            }
            "env" => {
                println!("HELM_BIN=\"{}\"", current_helm_bin());
                println!("HELM_CACHE_HOME=\"{}\"", helm_cache_home().display());
                println!("HELM_CONFIG_HOME=\"{}\"", helm_config_dir().display());
                println!("HELM_DATA_HOME=\"{}\"", helm_data_dir().display());
                println!("HELM_REPOSITORY_CACHE=\"{}\"", helm_cache_dir().display());
                println!(
                    "HELM_REPOSITORY_CONFIG=\"{}\"",
                    helm_repositories_file().display()
                );
                println!(
                    "HELM_DRIVER=\"{}\"",
                    std::env::var("HELM_DRIVER").unwrap_or_else(|_| "secret".into())
                );
                println!("HELM_DEBUG=\"{}\"", opts.debug);
                println!("HELM_NAMESPACE=\"{namespace}\"");
                Ok(())
            }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

async fn helm_dispatch_rollback(opts: &GlobalOpts, args: &[String], namespace: &str) -> Result<()> {
    let release_name = args.first().cloned().unwrap_or_default();
    let target: u64 = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(0);
    let history_max = helm_history_max(opts)?;
    let client = connect(opts).await?;
    let rollback_result = helm_rollback_release(
        &client,
        namespace,
        &release_name,
        target,
        RollbackOpts {
            hook_timeout: parse_timeout_secs(opts.typed.helm().timeout()),
            no_hooks: opts.typed.helm().no_hooks(),
            dry_run: opts.dry_run.is_some(),
            wait: opts.typed.helm().wait(),
            force: opts.typed.helm().force(),
        },
    )
    .await;
    // --cleanup-on-fail: rollback creates no tracked objects
    // to clean; deleting every pod matching the release label
    // would kill live workloads on any error (even a missing
    // revision), so it is a no-op here.
    let _ = opts.typed.helm().cleanup_on_fail();
    rollback_result?;
    if opts.typed.helm().recreate_pods() {
        let def = resolve_def(&client, "pods").await?;
        let pods = client
            .list_label_selector(
                &def.gvr,
                Some(namespace),
                &format!("app.kubernetes.io/instance={release_name}"),
            )
            .await
            .unwrap_or_default();
        for pod in &pods {
            let _ = client
                .delete(&def.gvr, Some(namespace), obj_name(pod))
                .await;
        }
    }
    helm_prune_history(&client, namespace, &release_name, history_max).await?;
    opts.emit("Rollback was a success! Happy Helming!");
    Ok(())
}
async fn helm_dispatch_b(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    namespace: &str,
) -> Option<Result<()>> {
    if !matches!(
        sub,
        "help"
            | "completion"
            | "create"
            | "pull"
            | "push"
            | "dependency"
            | "dependencies"
            | "test"
            | "registry"
            | "plugin"
            | "verify"
            | "version"
    ) {
        return None;
    }
    let result: Result<()> = async {
        match sub {
        "help" => {
            println!(
                "helm-oxide: Rust port of Helm (compatible subset)\n\nCommands:\n  template, lint, show, install, upgrade, uninstall, list, history,\n  status, get, rollback, repo, search, package, version, env,\n  create, pull, dependency, test, registry, plugin, verify,\n  completion, help"
            );
            let plugins = list_plugins(&helm_plugins_dir());
            if !plugins.is_empty() {
                println!("\nPlugins:");
                for (meta, _) in &plugins {
                    println!(
                        "  {}{}",
                        meta.name,
                        if meta.description.is_empty() {
                            String::new()
                        } else {
                            format!(" - {}", crate::ui::clean_text(&meta.description))
                        }
                    );
                }
            }
            Ok(())
        }
        "completion" => {
            let shell = args.first().map(|s| s.as_str()).unwrap_or("bash");
            let commands = HELM_COMMANDS.join(" ");
            match shell {
                "bash" => println!(
                    "_helm_oxide() {{\n  local cur=\"${{COMP_WORDS[COMP_CWORD]}}\"\n  COMPREPLY=( $(compgen -W \"{commands}\" -- \"$cur\") )\n}}\ncomplete -F _helm_oxide helm-oxide h-o"
                ),
                "zsh" => println!(
                    "#compdef helm-oxide h-o\n_helm_oxide() {{\n  local -a commands\n  commands=({commands})\n  _describe 'command' commands\n}}\ncompdef _helm_oxide helm-oxide h-o"
                ),
                "fish" => {
                    for cmd in commands.split_whitespace() {
                        println!(
                            "complete -c helm-oxide -c h-o -n '__fish_use_subcommand' -a {cmd}"
                        );
                    }
                }
                "powershell" => println!(
                    "Register-ArgumentCompleter -CommandName 'helm-oxide','h-o' -ScriptBlock {{ param($wordToComplete) \"{commands}\" -split ' ' | Where-Object {{ $_ -like \"$wordToComplete*\" }} | ForEach-Object {{ [System.Management.Automation.CompletionResult]::new($_, $_, 'ParameterValue', $_) }} }}"
                ),
                other => bail!("error: unknown shell \"{other}\" (bash|zsh|fish|powershell)"),
            }
            Ok(())
        }
        "create" => helm_cmd_create(opts, sub, args, namespace).await,
        "pull" => helm_cmd_pull(opts, sub, args, namespace).await,
        "push" => helm_cmd_push(opts, args).await,
        "dependency" | "dependencies" => helm_cmd_dependency(opts, sub, args, namespace).await,
        "test" => helm_cmd_test(opts, sub, args, namespace).await,
        "registry" => helm_cmd_registry(opts, args).await,
        "plugin" => helm_cmd_plugin(opts, args).await,
        "verify" => helm_cmd_verify(opts, args).await,
        "version" => {
            let version = format!("v{}", env!("CARGO_PKG_VERSION"));
            match opts.typed.helm() {
                crate::kubectl::typed::HelmCommand::Version(a) if a.template.is_some() => {
                    let template = a.template.clone().unwrap_or_default();
                    println!(
                        "{}",
                        template
                            .replace("{{.Version}}", &version)
                            .replace("{{ .Version }}", &version)
                            .replace("{{.GitCommit}}", "")
                            .replace("{{ .GitCommit }}", "")
                            .replace("{{.GoVersion}}", "rust")
                            .replace("{{ .GoVersion }}", "rust")
                    );
                }
                crate::kubectl::typed::HelmCommand::Version(a) if a.short => {
                    println!("{version}");
                }
                _ => println!(
                    "version.BuildInfo{{Version:\"{version}\", GitCommit:\"\", GoVersion:\"rust\"}}"
                ),
            }
            Ok(())
        }
            _ => unreachable!(),
        }
    }
    .await;
    Some(result)
}

/// Local-input validation that must precede fetching a remote
/// chart: a bad values file / `--set` / `--output-dir` / show
/// target is a usage error and must not be masked by (or wait
/// on) a network fetch.
fn validate_template_inputs(opts: &GlobalOpts, sub: &str, args: &[String]) -> Result<()> {
    if sub == "show" {
        let what = if args.len() > 1 {
            args[0].as_str()
        } else {
            "chart"
        };
        if !matches!(what, "chart" | "values" | "readme" | "crds" | "all") {
            bail!("Error: unknown command \"{what}\" for \"helm show\"");
        }
        return Ok(());
    }
    helm_values_precheck(opts)?;
    if let Some(dir) = opts.typed.helm().output_dir() {
        // The dir is created at write time; here only refuse a
        // target that can never be a directory.
        let mut ancestor = std::path::Path::new(&dir);
        loop {
            match std::fs::metadata(ancestor) {
                Ok(meta) => {
                    if !meta.is_dir() {
                        bail!("Error: --output-dir {dir} is not a directory");
                    }
                    break;
                }
                Err(_) => match ancestor.parent() {
                    Some(parent) if !parent.as_os_str().is_empty() => ancestor = parent,
                    _ => break,
                },
            }
        }
    }
    if opts
        .typed
        .helm()
        .show_only()
        .iter()
        .any(|path| path.trim().is_empty())
    {
        bail!("Error: --show-only requires a template path");
    }
    Ok(())
}

pub(crate) async fn helm_cmd_template(
    opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    namespace: &str,
) -> Result<()> {
    let namespace = namespace.to_string();
    let chart_path = args.last().cloned().unwrap_or_default();
    validate_template_inputs(opts, sub, args)?;
    let chart = helm_load_chart_ref(&chart_path, opts).await?;
    if helm_template_show(opts, sub, args, &chart)? {
        return Ok(());
    }
    let release_name = if args.len() > 1 {
        args[0].clone()
    } else if opts.typed.helm().generate_name() {
        generated_release_name()
    } else {
        "release-name".into()
    };
    let (values, _config) = helm_values_async(opts.clone(), chart.clone(), None).await?;
    let include_tests = sub == "template" && !opts.typed.helm().skip_tests();
    // Helm semantics: `template`/`lint` render offline (`lookup`
    // returns {}), except `template --dry-run=server`, which
    // contacts the cluster so lookups resolve live.
    let lookup = if sub == "template" && opts.dry_run.as_deref() == Some("server") {
        let client = connect(opts).await?;
        helm_refresh_live_capabilities(opts, &client).await?;
        Some(helm_lookup_fn(client))
    } else {
        None
    };
    let manifests = crate::helm::render_chart_opts_async_lookup(
        chart.clone(),
        release_name.clone(),
        namespace.clone(),
        values.clone(),
        1,
        false,
        include_tests,
        lookup,
        sub == "lint",
    )
    .await?;
    if helm_template_lint(opts, sub, &chart, &manifests, &chart_path)? {
        return Ok(());
    }
    helm_template_output(opts, manifests, &chart, &values)?;
    Ok(())
}

fn helm_template_show(
    _opts: &GlobalOpts,
    sub: &str,
    args: &[String],
    chart: &crate::helm::Chart,
) -> Result<bool> {
    if sub != "show" {
        return Ok(false);
    }
    let what = if args.len() > 1 {
        args[0].as_str()
    } else {
        "chart"
    };
    match what {
        "chart" => print!("{}", crate::ui::clean_for_terminal(&chart.chart_yaml)),
        "values" => {
            if chart.values_yaml.is_empty() {
                print!(
                    "{}",
                    crate::yaml::to_string(&chart.values).unwrap_or_default()
                );
            } else {
                // Verbatim: comments survive (#117).
                print!("{}", crate::ui::clean_for_terminal(&chart.values_yaml));
                if !chart.values_yaml.ends_with('\n') {
                    println!();
                }
            }
        }
        "readme" => print!("{}", crate::ui::clean_for_terminal(&chart.readme)),
        "crds" => {
            for crd in &crate::helm::chart_crds(chart, &chart.values)? {
                println!("---");
                print!("{}", crate::ui::clean_for_terminal(crd));
                if !crd.ends_with('\n') {
                    println!();
                }
            }
        }
        "all" => {
            print!("{}", crate::ui::clean_for_terminal(&chart.chart_yaml));
            println!("---");
            if chart.values_yaml.is_empty() {
                print!(
                    "{}",
                    crate::yaml::to_string(&chart.values).unwrap_or_default()
                );
            } else {
                print!("{}", crate::ui::clean_for_terminal(&chart.values_yaml));
                if !chart.values_yaml.ends_with('\n') {
                    println!();
                }
            }
            if !chart.readme.is_empty() {
                println!("---");
                print!("{}", crate::ui::clean_for_terminal(&chart.readme));
            }
            for crd in &crate::helm::chart_crds(chart, &chart.values)? {
                println!("---");
                print!("{}", crate::ui::clean_for_terminal(crd));
                if !crd.ends_with('\n') {
                    println!();
                }
            }
        }
        other => bail!("Error: unknown command \"{other}\" for \"helm show\""),
    }
    Ok(true)
}

/// Lint findings shared by the CLI and the MCP helm_lint
/// tool (which previously duplicated this logic, dropped
/// --strict, and split docs differently): (errors, warnings).
/// Strict promotes the directory-name warning to an error.
pub(crate) fn helm_lint_findings(
    chart: &crate::helm::Chart,
    manifests: &[(String, String)],
    chart_path: &str,
    strict: bool,
) -> (Vec<String>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    // SemVer version check (prerelease/build metadata are valid
    // SemVer: 1.0.0-alpha.1 linted as an error before, #114).
    if !crate::helm::valid_semver(&chart.version) {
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
        let warning = format!(
            "[WARNING] Chart.yaml: directory name ({dir_name}) and chart name ({}) must be the same",
            chart.name
        );
        if strict {
            errors.push(warning.replace("[WARNING]", "[ERROR]"));
        } else {
            warnings.push(warning);
        }
    }
    for (path, rendered) in manifests {
        if path.ends_with("NOTES.txt") {
            continue;
        }
        for doc in split_manifest_docs(rendered) {
            let doc = doc.trim();
            if doc.is_empty() {
                continue;
            }
            if crate::yaml::from_str::<Value>(doc).is_err() {
                // Parser errors embed source snippets; the
                // rendered doc may contain secret values.
                errors.push(format!("[ERROR] {}: invalid YAML", clean_control(path)));
            }
        }
    }
    (errors, warnings)
}

fn helm_template_lint(
    opts: &GlobalOpts,
    sub: &str,
    chart: &crate::helm::Chart,
    manifests: &[(String, String)],
    chart_path: &str,
) -> Result<bool> {
    if sub != "lint" {
        return Ok(false);
    }
    let (strict, quiet, with_subcharts) = match opts.typed.helm() {
        crate::kubectl::typed::HelmCommand::Lint(a) => (a.strict, a.quiet, a.with_subcharts),
        _ => (false, false, false),
    };
    if !quiet {
        println!("==> Linting {}", chart_path);
    }
    if with_subcharts {
        // Subcharts under charts/ must themselves load/lint.
        let charts_dir = chart.dir.join("charts");
        if charts_dir.is_dir()
            && let Ok(entries) = std::fs::read_dir(&charts_dir)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() && path.join("Chart.yaml").exists() {
                    crate::helm::load_chart(&path).map_err(|e| {
                        anyhow::anyhow!("Error: subchart {} failed lint: {e}", path.display())
                    })?;
                }
            }
        }
    }
    let (errors, warnings) = helm_lint_findings(chart, manifests, chart_path, strict);
    if !quiet {
        for warning in &warnings {
            println!("{warning}");
        }
    }
    if !quiet {
        for error in &errors {
            println!("{error}");
        }
        println!("[INFO] Chart.yaml: icon is recommended");
    }
    if errors.is_empty() {
        if !quiet {
            println!("\n1 chart(s) linted, 0 chart(s) failed");
        }
        return Ok(true);
    }
    if !quiet {
        println!("\n1 chart(s) linted, 1 chart(s) failed");
    }
    bail!("Error: 1 chart(s) linted, 1 chart(s) failed");
}

fn helm_template_output(
    opts: &GlobalOpts,
    manifests: Vec<(String, String)>,
    chart: &crate::helm::Chart,
    values: &Value,
) -> Result<()> {
    let show_only = opts.typed.helm().show_only();
    let output_dir = opts.typed.helm().output_dir();
    if opts.typed.helm().include_crds() {
        // Root + enabled subchart CRDs (#149).
        for crd in &crate::helm::chart_crds(chart, values)? {
            println!("---");
            print!("{}", crate::ui::clean_for_terminal(crd));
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
        let rendered = normalize_manifest_separators(&rendered);
        if rendered.trim().is_empty() {
            continue;
        }
        if let Some(dir) = &output_dir {
            // chart.name and template paths come from the chart
            // (untrusted): confine writes to the output dir,
            // refusing pre-planted symlinks below it.
            let out_path = crate::fsutil::write_contained(
                std::path::Path::new(dir),
                &format!("{}/{path}", chart.name),
                rendered.as_bytes(),
            )?;
            println!("wrote {}", out_path.display());
            continue;
        }
        println!("---\n{}", source_comment(&chart.name, &path));
        print!("{}", crate::ui::clean_for_terminal(&rendered));
        if !rendered.ends_with('\n') {
            println!();
        }
    }
    Ok(())
}

/// Populate `.Capabilities` from live cluster discovery
/// (#149): real KubeVersion plus every GroupVersion and
/// GroupVersion/Kind (incl. CRDs). Explicit --kube-version /
/// --api-versions flags still win/are appended.
pub(crate) async fn helm_refresh_live_capabilities(
    opts: &GlobalOpts,
    client: &KubeClient,
) -> Result<()> {
    let version = match opts.typed.helm().kube_version() {
        Some(v) => Some(v.to_string()),
        None => Some(client.server_version().await?),
    };
    let mut versions = client.api_versions().await?;
    for resource in client.discover_resources().await? {
        let gv = if resource.gvr.group.is_empty() {
            resource.gvr.version.clone()
        } else {
            format!("{}/{}", resource.gvr.group, resource.gvr.version)
        };
        versions.push(format!("{gv}/{}", resource.kind));
        versions.push(gv);
    }
    versions.extend(opts.typed.helm().api_versions());
    versions.sort();
    versions.dedup();
    crate::helm::set_capabilities(version, versions);
    Ok(())
}

/// Live `lookup` callback for install/upgrade renders: resolves
/// apiVersion/kind through discovery (cached for the render),
/// then GETs the named object or LISTs when name is empty.
/// NotFound returns an empty dict (Helm semantics); other errors
/// fail the render instead of silently rendering `{}`.
fn helm_lookup_fn(client: KubeClient) -> crate::helm::LookupFn {
    let handle = tokio::runtime::Handle::current();
    let discovered: std::sync::Mutex<Option<Vec<crate::client::DiscoveredResource>>> =
        std::sync::Mutex::new(None);
    std::sync::Arc::new(move |api_version, kind, namespace, name| {
        let (api_version, kind, namespace, name) = (
            api_version.to_string(),
            kind.to_string(),
            namespace.to_string(),
            name.to_string(),
        );
        let client = client.clone();
        let discovered = &discovered;
        handle.block_on(helm_lookup_async(
            client,
            discovered,
            api_version,
            kind,
            namespace,
            name,
        ))
    })
}

async fn helm_lookup_async(
    client: KubeClient,
    discovered: &std::sync::Mutex<Option<Vec<crate::client::DiscoveredResource>>>,
    api_version: String,
    kind: String,
    namespace: String,
    name: String,
) -> Result<Value> {
    let (group, version) = match api_version.rsplit_once('/') {
        Some((group, version)) => (group.to_string(), version.to_string()),
        None => (String::new(), api_version.clone()),
    };
    let resources = {
        let cached = discovered
            .lock()
            .map_err(|_| anyhow::anyhow!("error: lookup discovery cache poisoned"))?
            .clone();
        match cached {
            Some(resources) => resources,
            None => {
                let resources = client.discover_resources().await.map_err(|e| {
                    anyhow::anyhow!("error: lookup {api_version} {kind}: discovery: {e}")
                })?;
                if let Ok(mut slot) = discovered.lock() {
                    *slot = Some(resources.clone());
                }
                resources
            }
        }
    };
    let resource = match resources
        .iter()
        .find(|r| r.gvr.group == group && r.gvr.version == version && r.kind == kind)
        .cloned()
    {
        Some(resource) => resource,
        None => {
            // Aggregated discovery serves preferred
            // versions only; a chart may look up a
            // non-preferred version (autoscaling/v2beta2,
            // batch/v1beta1, ...). Ask that
            // group-version's resource list directly.
            let valid = !version.is_empty()
                && version.chars().all(|c| c.is_ascii_alphanumeric())
                && group
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
            if !valid {
                bail!("error: lookup: no kind {kind} in apiVersion {api_version}");
            }
            let path = if group.is_empty() {
                format!("/api/{version}")
            } else {
                format!("/apis/{group}/{version}")
            };
            let doc = client.raw_request("GET", &path, None).await.map_err(|e| {
                anyhow::anyhow!("error: lookup: no kind {kind} in apiVersion {api_version}: {e}")
            })?;
            let doc = crate::types::ApiResourceList::parse(&doc);
            let found = doc
                .resources
                .iter()
                .flatten()
                .find(|r| r.kind == Some(kind.as_str()) && r.name.is_some_and(|n| !n.contains('/')))
                .ok_or_else(|| {
                    anyhow::anyhow!("error: lookup: no kind {kind} in apiVersion {api_version}")
                })?;
            let resource = crate::client::DiscoveredResource {
                gvr: crate::resource::Gvr::new(&group, &version, found.name.unwrap_or_default()),
                namespaced: found.namespaced,
                kind: kind.clone(),
                shortnames: Vec::new(),
                verbs: Vec::new(),
                categories: found.categories.iter().map(|c| c.to_string()).collect(),
                singular_name: found.singular_name.unwrap_or_default().to_string(),
            };
            if let Ok(mut slot) = discovered.lock()
                && let Some(cached) = slot.as_mut()
            {
                cached.push(resource.clone());
            }
            resource
        }
    };
    let ns = if resource.namespaced && !namespace.is_empty() {
        Some(namespace.as_str())
    } else {
        None
    };
    if name.is_empty() {
        let items = client
            .list(&resource.gvr, ns)
            .await
            .map_err(|e| anyhow::anyhow!("error: lookup {api_version} {kind} list: {e}"))?;
        return Ok(json!({
            "apiVersion": api_version,
            "kind": format!("{kind}List"),
            "items": items,
        }));
    }
    if resource.namespaced && namespace.is_empty() {
        bail!(
            "error: lookup {api_version} {kind} {name}: namespace is required \
                     for a namespaced resource"
        );
    }
    match client.get(&resource.gvr, ns, &name).await {
        Ok(object) => Ok(object),
        Err(e) if crate::kubectl::is_not_found(&e.to_string()) => Ok(json!({})),
        Err(e) => Err(anyhow::anyhow!(
            "error: lookup {api_version} {kind} {namespace}/{name}: {e}"
        )),
    }
}

#[cfg(test)]
mod positional_tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn extra_positionals_rejected() {
        // The reported case: template takes [NAME] CHART only.
        assert!(
            validate_helm_positionals("template", None, &args(&["a", "b", "c"]), false).is_err()
        );
        assert!(validate_helm_positionals("template", None, &args(&["a", "b"]), false).is_ok());
        assert!(validate_helm_positionals("template", None, &args(&["b"]), false).is_ok());
        assert!(validate_helm_positionals("template", None, &args(&[]), false).is_err());
        assert!(
            validate_helm_positionals("install", None, &args(&["r", "c", "x"]), false).is_err()
        );
        assert!(validate_helm_positionals("install", None, &args(&["c"]), true).is_ok());
        assert!(validate_helm_positionals("install", None, &args(&["r", "c"]), true).is_err());
        assert!(validate_helm_positionals("list", None, &args(&["x"]), false).is_err());
        assert!(validate_helm_positionals("status", None, &args(&["r", "x"]), false).is_err());
        assert!(
            validate_helm_positionals("get", None, &args(&["manifest", "r", "x"]), false).is_err()
        );
        assert!(
            validate_helm_positionals("rollback", None, &args(&["r", "1", "x"]), false).is_err()
        );
        assert!(validate_helm_positionals("create", None, &args(&["a", "b"]), false).is_err());
        assert!(validate_helm_positionals("pull", None, &args(&["a", "b"]), false).is_err());
        assert!(validate_helm_positionals("env", None, &args(&["x"]), false).is_err());
        assert!(
            validate_helm_positionals("verify", None, &args(&["a.tgz", "b.tgz"]), false).is_err()
        );
        // Nested commands: args arrive with the nested word
        // stripped (repo/search/dependency) or not (registry/plugin).
        assert!(
            validate_helm_positionals("repo", Some("add"), &args(&["n", "u", "x"]), false).is_err()
        );
        assert!(validate_helm_positionals("repo", Some("list"), &args(&["x"]), false).is_err());
        assert!(
            validate_helm_positionals("search", Some("hub"), &args(&["a", "b"]), false).is_err()
        );
        assert!(
            validate_helm_positionals("dependency", Some("update"), &args(&["a", "b"]), false)
                .is_err()
        );
        assert!(
            validate_helm_positionals(
                "registry",
                Some("login"),
                &args(&["login", "h", "x"]),
                false
            )
            .is_err()
        );
        assert!(
            validate_helm_positionals("registry", Some("login"), &args(&["login", "h"]), false)
                .is_ok()
        );
        assert!(
            validate_helm_positionals("plugin", Some("list"), &args(&["list", "x"]), false)
                .is_err()
        );
        assert!(
            validate_helm_positionals("plugin", Some("install"), &args(&["install", "src"]), false)
                .is_ok()
        );
        // Repeatable commands stay unbounded.
        assert!(validate_helm_positionals("lint", None, &args(&["a", "b", "c"]), false).is_ok());
        assert!(validate_helm_positionals("uninstall", None, &args(&["a", "b"]), false).is_ok());
        assert!(validate_helm_positionals("package", None, &args(&["a", "b"]), false).is_ok());
        assert!(
            validate_helm_positionals("repo", Some("remove"), &args(&["a", "b"]), false).is_ok()
        );
        assert!(validate_helm_positionals("repo", Some("update"), &args(&[]), false).is_ok());
    }
}
