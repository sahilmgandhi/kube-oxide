use super::*;

pub(crate) async fn resolve_pod(
    client: &KubeClient,
    opts: &GlobalOpts,
    target: &str,
) -> Result<(String, String)> {
    // pod name, or deploy/name, svc/name, job/name -> a pod behind it.
    if target.is_empty() {
        bail!("error: You must specify a pod name.");
    }
    let ns = opts
        .namespace
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if client.default_namespace.is_empty() {
                "default".into()
            } else {
                client.default_namespace.clone()
            }
        });
    if let Some((ty, name)) = target.split_once('/') {
        if ty.is_empty() || name.is_empty() {
            bail!("error: You must specify a pod name.");
        }
        let def = resolve_def(client, ty).await?;
        if def.gvr.resource == "pods" {
            return Ok((ns, name.to_string()));
        }
        let obj = client.get(&def.gvr, Some(&ns), name).await?;
        // Workload selector.matchLabels wins; a plain
        // spec.selector map is a Service selector. A present but
        // non-object matchLabels means no usable selector.
        let workload = crate::types::Deployment::parse(&obj);
        let service = crate::types::Service::parse(&obj);
        let selector_map = match workload
            .spec
            .selector
            .as_ref()
            .and_then(|s| s.match_labels.as_ref())
        {
            Some(map) => Some(map),
            None => match service.spec.selector.as_ref() {
                Some(Some(map)) if !map.contains_key("matchLabels") => Some(map),
                _ => None,
            },
        };
        let mut sel = selector_map
            .map(|m| {
                m.iter()
                    .map(|(k, v)| format!("{k}={}", v.unwrap_or("")))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        if sel.is_empty() && def.gvr.resource == "jobs" {
            // Job pods carry job-name=<job> even when the Job
            // has no explicit selector.
            sel = format!("job-name={name}");
        }
        if sel.is_empty() {
            bail!("error: {target} has no selector; specify a pod directly");
        }
        // Selector to the apiserver, not list-all-then-filter.
        let pods = client
            .list_label_selector(&Gvr::new("", "v1", "pods"), Some(&ns), &sel)
            .await
            .unwrap_or_default();
        // Prefer Running, but a completed Job's Succeeded pod
        // still has logs (#118): fall back to any live pod.
        let matching: Vec<&Value> = pods
            .iter()
            .filter(|p| {
                let pod = crate::types::Pod::parse(p);
                let labels = labels_value(&pod.metadata);
                selector_matches(&sel, &labels) && pod.metadata.deletion_timestamp.is_none()
            })
            .collect();
        let pod = matching
            .iter()
            .find(|p| crate::types::Pod::parse(p).status.phase == Some("Running"))
            .or_else(|| matching.first())
            .ok_or_else(|| anyhow::anyhow!("error: no pods found for {target}"))?;
        return Ok((ns, obj_name(pod).to_string()));
    }
    Ok((ns, target.to_string()))
}

/// Typed labels back to the generic map the selector engine
/// consumes (non-string values stay non-matching nulls).
pub(crate) fn labels_value(meta: &crate::types::ObjectMeta<'_>) -> Value {
    match &meta.labels {
        Some(map) => Value::Object(
            map.iter()
                .map(|(k, v)| {
                    (
                        k.to_string(),
                        v.map(|v| Value::String(v.to_string()))
                            .unwrap_or(Value::Null),
                    )
                })
                .collect(),
        ),
        None => json!({}),
    }
}

pub(crate) async fn default_container(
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
    let pod = crate::types::Pod::parse(&pod_obj);
    if let Some(name) = pod
        .metadata
        .annotation("kubectl.kubernetes.io/default-container")
    {
        return Ok(Some(name.to_string()));
    }
    let names: Vec<String> = pod
        .spec
        .containers
        .iter()
        .flatten()
        .filter_map(|c| c.name.map(String::from))
        .collect();
    if names.len() > 1 {
        eprintln!(
            "Defaulted container \"{}\" out of: {}",
            crate::ui::clean_text(&names[0]),
            crate::ui::clean_text(&names.join(", "))
        );
    }
    Ok(names.into_iter().next())
}

/// All containers for `--all-containers`: init containers
/// first, then regular, then ephemeral (#118).
pub(crate) fn pod_container_names(pod: &Value) -> Vec<String> {
    let parsed = crate::types::Pod::parse(pod);
    let mut names: Vec<String> = parsed
        .spec
        .init_containers
        .iter()
        .flatten()
        .chain(parsed.spec.containers.iter().flatten())
        .filter_map(|c| c.name.map(String::from))
        .collect();
    if let Some(ephemeral) = pod
        .pointer("/spec/ephemeralContainers")
        .and_then(|v| v.as_array())
    {
        names.extend(
            ephemeral
                .iter()
                .filter_map(|c| c.get("name").and_then(|n| n.as_str()).map(String::from)),
        );
    }
    names
}

pub(crate) fn pod_main_container_names(pod: &Value) -> Vec<String> {
    crate::types::Pod::parse(pod)
        .spec
        .containers
        .iter()
        .flatten()
        .filter_map(|c| c.name.map(String::from))
        .collect()
}

/// `--tail`/`--since` validation: invalid values error instead of
/// silently meaning "all logs" / "no since filter".
/// Unset/`-1` = omit tailLines (#144), not u32::MAX.
pub(crate) fn parse_logs_tail(tail: Option<&str>) -> Result<Option<u32>> {
    match tail {
        None | Some("-1") => Ok(None),
        Some(v) => v
            .parse::<u32>()
            .map(Some)
            .map_err(|_| anyhow::anyhow!("error: invalid --tail value \"{v}\"")),
    }
}

/// Selector-mode tail: upstream defaults to 10 when unset;
/// explicit `--tail=-1` still means all (#144).
pub(crate) fn selector_logs_tail(tail: Option<&str>) -> Result<Option<u32>> {
    if tail.is_none() {
        Ok(Some(10))
    } else {
        parse_logs_tail(tail)
    }
}

pub(crate) fn parse_max_log_requests(v: Option<&str>) -> Result<usize> {
    match v {
        None => Ok(5),
        Some(v) => v
            .parse::<usize>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or_else(|| anyhow::anyhow!("error: invalid --max-log-requests value \"{v}\"")),
    }
}

/// Default container for a pod object: the
/// `kubectl.kubernetes.io/default-container` annotation wins
/// over containers[0] (#144).
pub(crate) fn pod_default_container_name(pod: &Value) -> Option<String> {
    let parsed = crate::types::Pod::parse(pod);
    if let Some(name) = parsed
        .metadata
        .annotation("kubectl.kubernetes.io/default-container")
    {
        return Some(name.to_string());
    }
    pod_main_container_names(pod).into_iter().next()
}

pub(crate) fn parse_logs_since(since: Option<&str>) -> Result<Option<u64>> {
    match since {
        None => Ok(None),
        Some(v) => crate::client::parse_duration_secs(v)
            .map(|s| Some(s as u64))
            .ok_or_else(|| anyhow::anyhow!("error: invalid --since value \"{v}\"")),
    }
}

pub(crate) fn parse_logs_limit_bytes(v: Option<&str>) -> Result<Option<u64>> {
    match v {
        None => Ok(None),
        Some(v) => v
            .parse::<u64>()
            .ok()
            .filter(|n| *n > 0)
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("error: invalid --limit-bytes value \"{v}\"")),
    }
}

pub(crate) fn validate_since_time(v: Option<&str>) -> Result<Option<String>> {
    match v {
        None => Ok(None),
        Some(v)
            if v.len() >= 20
                && v.as_bytes().get(4) == Some(&b'-')
                && v.as_bytes().get(10) == Some(&b'T') =>
        {
            Ok(Some(v.to_string()))
        }
        Some(v) => bail!("error: invalid --since-time value \"{v}\" (want RFC3339)"),
    }
}

/// Follow several pod/container streams concurrently, prefixing
/// lines when asked. Sequential following would block forever
/// on the first container (#118).
#[allow(clippy::too_many_arguments)]
pub(crate) async fn follow_logs_multi(
    client: &KubeClient,
    ns: &str,
    targets: Vec<(String, String)>,
    tail: Option<u32>,
    timestamps: bool,
    since: Option<u64>,
    since_time: Option<String>,
    limit_bytes: Option<u64>,
    prefix: bool,
    max_requests: Option<usize>,
    ignore_errors: bool,
) -> Result<()> {
    if let Some(max) = max_requests
        && targets.len() > max
    {
        bail!(
            "error: you are attempting to follow {} log streams, but the maximum allowed concurrency is {max}, use --max-log-requests to increase the limit",
            targets.len()
        );
    }
    use futures::StreamExt;
    let mut tasks = Vec::new();
    for (pod, container) in targets {
        let stream = match client
            .pod_logs_stream_full(
                ns,
                &pod,
                Some(&container),
                tail,
                timestamps,
                since,
                crate::client::MAX_CLI_LOG_LINE_BYTES,
                since_time.as_deref(),
                limit_bytes,
            )
            .await
        {
            Ok(stream) => stream,
            Err(e) if ignore_errors => {
                eprintln!("error: logs {pod}/{container}: {e}");
                continue;
            }
            Err(e) => return Err(e),
        };
        tasks.push(tokio::spawn(async move {
            let mut lines = stream;
            while let Some(line) = lines.next().await {
                match line {
                    Ok(line) => {
                        if prefix {
                            println!(
                                "[pod/{}/{}] {}",
                                crate::ui::clean_text(&pod),
                                crate::ui::clean_text(&container),
                                crate::ui::clean_for_terminal(&line)
                            );
                        } else {
                            println!("{}", crate::ui::clean_for_terminal(&line));
                        }
                    }
                    Err(e) => {
                        eprintln!("error: logs {pod}/{container}: {e}");
                        return Err(e);
                    }
                }
            }
            Ok::<(), std::io::Error>(())
        }));
    }
    let mut first_err = None;
    for task in tasks {
        match task.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
            Err(e) => {
                if first_err.is_none() {
                    first_err = Some(std::io::Error::other(e.to_string()));
                }
            }
        }
    }
    if let Some(e) = first_err
        && !ignore_errors
    {
        return Err(e.into());
    }
    Ok(())
}

/// Parsed `logs` flags shared by the single/multi/follow paths.
struct LogsParams {
    container: Option<String>,
    tail: Option<u32>,
    previous: bool,
    follow: bool,
    timestamps: bool,
    since: Option<u64>,
    since_time: Option<String>,
    limit_bytes: Option<u64>,
    all_containers: bool,
    prefix: bool,
    ignore_errors: bool,
}

pub(crate) async fn cmd_logs(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Logs(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    if let Some(selector) = &opts.selector {
        return cmd_logs_selector(opts, args, &client, selector).await;
    }
    let target = args
        .pod
        .clone()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    // positional <pod> <container> (#144)
    let positional_container = args.args.get(1).cloned();
    if positional_container.is_some() && args.container.is_some() {
        bail!("error: --container and positional container cannot both be set");
    }
    let params = LogsParams {
        container: args.container.clone().or(positional_container),
        tail: parse_logs_tail(args.tail.as_deref())?,
        previous: args.previous,
        follow: args.follow,
        timestamps: args.timestamps,
        since: parse_logs_since(args.since.as_deref())?,
        since_time: validate_since_time(args.since_time.as_deref())?,
        limit_bytes: parse_logs_limit_bytes(args.limit_bytes.as_deref())?,
        all_containers: args.all_containers,
        prefix: args.prefix,
        ignore_errors: args.ignore_errors,
    };
    if params.all_containers {
        return logs_all_containers(&client, &ns, &pod, &params).await;
    }
    if params.follow {
        return logs_follow(&client, &ns, &pod, &params).await;
    }
    logs_once(&client, &ns, &pod, &params).await
}

async fn logs_all_containers(
    client: &KubeClient,
    ns: &str,
    pod: &str,
    params: &LogsParams,
) -> Result<()> {
    if params.all_containers && params.follow {
        let pod_obj = client
            .get(&Gvr::new("", "v1", "pods"), Some(ns), pod)
            .await?;
        let targets = pod_container_names(&pod_obj)
            .into_iter()
            .map(|c| (pod.to_string(), c))
            .collect();
        return follow_logs_multi(
            client,
            ns,
            targets,
            params.tail,
            params.timestamps,
            params.since,
            params.since_time.clone(),
            params.limit_bytes,
            params.prefix,
            None,
            params.ignore_errors,
        )
        .await;
    }
    if params.all_containers {
        let pod_obj = client
            .get(&Gvr::new("", "v1", "pods"), Some(ns), pod)
            .await?;
        let containers: Vec<String> = pod_container_names(&pod_obj);
        for c in containers {
            let text = client
                .pod_logs_full(
                    ns,
                    pod,
                    Some(&c),
                    params.tail,
                    params.previous,
                    params.since,
                    params.timestamps,
                    params.since_time.as_deref(),
                    params.limit_bytes,
                )
                .await?;
            for line in text.lines() {
                if params.prefix {
                    println!(
                        "[pod/{}/{}] {}",
                        crate::ui::clean_text(pod),
                        crate::ui::clean_text(&c),
                        crate::ui::clean_for_terminal(line)
                    );
                } else {
                    println!("{}", crate::ui::clean_for_terminal(line));
                }
            }
        }
        return Ok(());
    }
    Ok(())
}

async fn logs_follow(client: &KubeClient, ns: &str, pod: &str, params: &LogsParams) -> Result<()> {
    let container = default_container(client, ns, pod, params.container.clone()).await?;
    use futures::StreamExt;
    let stream = client
        .pod_logs_stream_full(
            ns,
            pod,
            container.as_deref(),
            params.tail,
            params.timestamps,
            params.since,
            crate::client::MAX_CLI_LOG_LINE_BYTES,
            params.since_time.as_deref(),
            params.limit_bytes,
        )
        .await?;
    let mut lines = stream;
    while let Some(line) = lines.next().await {
        let line = line.map_err(|e| anyhow::anyhow!("error: logs {ns}/{pod}: {e}"))?;
        if params.prefix {
            println!(
                "[pod/{}/{}] {}",
                crate::ui::clean_text(pod),
                crate::ui::clean_text(container.as_deref().unwrap_or("")),
                crate::ui::clean_for_terminal(&line)
            );
        } else {
            println!("{}", crate::ui::clean_for_terminal(&line));
        }
    }
    Ok(())
}

async fn logs_once(client: &KubeClient, ns: &str, pod: &str, params: &LogsParams) -> Result<()> {
    let container = default_container(client, ns, pod, params.container.clone()).await?;
    let text = client
        .pod_logs_full(
            ns,
            pod,
            container.as_deref(),
            params.tail,
            params.previous,
            params.since,
            params.timestamps,
            params.since_time.as_deref(),
            params.limit_bytes,
        )
        .await?;
    if params.prefix {
        for line in text.lines() {
            println!(
                "[pod/{}/{}] {}",
                crate::ui::clean_text(pod),
                crate::ui::clean_text(container.as_deref().unwrap_or("")),
                crate::ui::clean_for_terminal(line)
            );
        }
    } else {
        print!("{}", crate::ui::clean_for_terminal(&text));
        if !text.ends_with('\n') && !text.is_empty() {
            println!();
        }
    }
    Ok(())
}

async fn cmd_logs_selector(
    opts: &GlobalOpts,
    args: &super::typed::LogsArgs,
    client: &KubeClient,
    _selector: &str,
) -> Result<()> {
    if let Some(selector) = &opts.selector {
        // kubectl logs -l app=web [--all-containers] [--prefix]
        let ns = opts
            .namespace
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| {
                if client.default_namespace.is_empty() {
                    "default"
                } else {
                    &client.default_namespace
                }
            })
            .to_string();
        let pods = client.list(&Gvr::new("", "v1", "pods"), Some(&ns)).await?;
        let tail = selector_logs_tail(args.tail.as_deref())?;
        let all_containers = args.all_containers;
        let prefix = args.prefix;
        let positional_container = args.args.get(1).cloned();
        if positional_container.is_some() && args.container.is_some() {
            bail!("error: --container and positional container cannot both be set");
        }
        let container_owned = args.container.clone().or(positional_container);
        let container = &container_owned;
        let previous = args.previous;
        let timestamps = args.timestamps;
        let since = parse_logs_since(args.since.as_deref())?;
        let since_time = validate_since_time(args.since_time.as_deref())?;
        let limit_bytes = parse_logs_limit_bytes(args.limit_bytes.as_deref())?;
        if args.follow {
            let mut targets = Vec::new();
            for pod in &pods {
                let labels = labels_value(&crate::types::Pod::parse(pod).metadata);
                if !selector_matches(selector, &labels) {
                    continue;
                }
                let name = obj_name(pod).to_string();
                let containers = if all_containers {
                    pod_container_names(pod)
                } else if let Some(c) = container {
                    vec![c.clone()]
                } else {
                    pod_default_container_name(pod).into_iter().collect()
                };
                targets.extend(containers.into_iter().map(|c| (name.clone(), c)));
            }
            return follow_logs_multi(
                client,
                &ns,
                targets,
                tail,
                timestamps,
                since,
                since_time,
                limit_bytes,
                prefix,
                Some(parse_max_log_requests(args.max_log_requests.as_deref())?),
                args.ignore_errors,
            )
            .await;
        }
        for pod in pods {
            let labels = labels_value(&crate::types::Pod::parse(&pod).metadata);
            if !selector_matches(selector, &labels) {
                continue;
            }
            let name = obj_name(&pod).to_string();
            let containers = if all_containers {
                pod_container_names(&pod)
            } else if let Some(c) = &container {
                vec![c.clone()]
            } else {
                pod_default_container_name(&pod).into_iter().collect()
            };
            for c in containers {
                // Propagate API errors unless --ignore-errors
                // (#144): silently exiting 0 hid 403/404 and
                // invalid-container failures.
                let text = match client
                    .pod_logs_full(
                        &ns,
                        &name,
                        Some(&c),
                        tail,
                        previous,
                        since,
                        timestamps,
                        since_time.as_deref(),
                        limit_bytes,
                    )
                    .await
                {
                    Ok(text) => text,
                    Err(e) if args.ignore_errors => {
                        eprintln!("error: logs {name}/{c}: {e}");
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                for line in text.lines() {
                    if prefix {
                        println!(
                            "[pod/{}/{}] {}",
                            crate::ui::clean_text(&name),
                            crate::ui::clean_text(&c),
                            crate::ui::clean_for_terminal(line)
                        );
                    } else {
                        println!("{}", crate::ui::clean_for_terminal(line));
                    }
                }
            }
        }
        return Ok(());
    }
    Ok(())
}

pub(crate) fn status_exit_code(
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

pub(crate) async fn run_attached(
    mut attached: kube::api::AttachedProcess,
    stdin_enabled: bool,
    tty: bool,
) -> Result<i32> {
    // A TTY session needs the local terminal in raw mode, or the
    // local line discipline echoes input, buffers it until Enter,
    // and Ctrl-C kills kubectl instead of reaching the container.
    struct RawGuard(bool);
    impl Drop for RawGuard {
        fn drop(&mut self) {
            if self.0 {
                let _ = crossterm::terminal::disable_raw_mode();
            }
        }
    }
    let _raw = RawGuard(
        tty && std::io::IsTerminal::is_terminal(&std::io::stdin())
            && crossterm::terminal::enable_raw_mode().is_ok(),
    );
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stdin = attached.stdin();
    let mut stdout = attached.stdout();
    let mut stderr = attached.stderr();
    let status = attached.take_status();
    let mut resize = attached.terminal_size();
    let resize_task = tokio::spawn(async move {
        use futures::SinkExt;
        let mut tracker = crate::client::ResizeTracker::default();
        loop {
            if let Ok((w, h)) = crossterm::terminal::size()
                && let Some((width, height)) = tracker.next(w, h)
                && let Some(tx) = resize.as_mut()
            {
                let _ = tx.send(kube::api::TerminalSize { width, height }).await;
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    });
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
    resize_task.abort();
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
            eprintln!("{}", crate::ui::clean_lines(message));
        }
        return Ok(1);
    }
    Ok(0)
}

/// Upstream kubectl: `-t` with non-terminal stdin prints
/// "Unable to use a TTY..." and forces tty=false. Sending
/// tty=true anyway lets the immediate stdin EOF shut down the
/// remote PTY master and race container stdout (#106).
pub(crate) fn effective_tty(requested: bool, stdin_is_terminal: bool) -> bool {
    requested && stdin_is_terminal
}

fn tty_or_warn(requested: bool) -> bool {
    let tty = effective_tty(
        requested,
        std::io::IsTerminal::is_terminal(&std::io::stdin()),
    );
    if requested && !tty {
        eprintln!("Unable to use a TTY - input is not a terminal or the right kind of file");
    }
    tty
}

pub(crate) async fn cmd_exec(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Exec(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let positional = &args.args;
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    let container = args.container.clone();
    let tty = tty_or_warn(args.tty);
    let command: Vec<String> = if !args.command_args.is_empty() {
        args.command_args.clone()
    } else {
        positional[1..].to_vec()
    };
    if command.is_empty() {
        bail!("error: You must specify a command to execute. Use \"--\" to separate.");
    }
    let container = default_container(&client, &ns, &pod, container).await?;
    let attached = client
        .exec_command_io(
            &ns,
            &pod,
            container.as_deref(),
            &command,
            tty,
            tty || args.stdin,
        )
        .await?;
    let stdin_enabled = tty || args.stdin;
    let code = run_attached(attached, stdin_enabled, tty).await?;
    if code != 0 {
        return Err(crate::util::ExitError(code).into());
    }
    Ok(())
}

pub(crate) async fn cmd_attach(opts: &GlobalOpts) -> Result<()> {
    let super::typed::TypedCommand::Attach(args) = &opts.typed else {
        unreachable!("dispatch")
    };
    let client = connect(opts).await?;
    let positional = &args.args;
    let target = positional
        .first()
        .cloned()
        .ok_or_else(|| anyhow::anyhow!("error: You must specify a pod name."))?;
    let (ns, pod) = resolve_pod(&client, opts, &target).await?;
    let container = args.container.clone();
    let container = default_container(&client, &ns, &pod, container).await?;
    // Honor -i/-t exactly: forcing tty on a non-TTY container
    // hangs and never delivers stdin (#118); a requested TTY
    // on non-terminal stdin is downgraded like exec (#106).
    let tty = tty_or_warn(args.tty);
    let attached = client
        .attach_with(&ns, &pod, container.as_deref(), args.stdin || tty, tty)
        .await?;
    let code = run_attached(attached, args.stdin || tty, tty).await?;
    if code != 0 {
        return Err(crate::util::ExitError(code).into());
    }
    Ok(())
}

#[cfg(test)]
mod tty_tests {
    use super::effective_tty;

    #[test]
    fn tty_requires_terminal_stdin() {
        // #106: exec -it in a pipe must not send tty=true.
        assert!(!effective_tty(true, false));
        assert!(effective_tty(true, true));
        assert!(!effective_tty(false, true));
        assert!(!effective_tty(false, false));
    }
}
