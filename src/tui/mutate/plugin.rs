// SPDX-License-Identifier: Apache-2.0
//! k9s plugin execution (split from mutate.rs, #87).

use super::super::*;
use super::shell::{
    plugin_shell_script_indices, substitute_plugin_vars, substitute_plugin_vars_shell,
};

struct PluginInvocation {
    command: String,
    args: Vec<String>,
    name: String,
    namespace: String,
    pod: String,
    container: String,
    image: String,
}

pub(crate) async fn run_plugin(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    idx: usize,
) -> Result<()> {
    let Some(plugin) = app.plugins.get(idx).cloned() else {
        return Ok(());
    };
    if app.readonly {
        app.status = "read-only mode: plugins disabled (they can mutate)".into();
        return Ok(());
    }
    let obj = app.target_obj();
    let name = obj
        .as_ref()
        .map(|o| obj_name(o).to_string())
        .unwrap_or_default();
    let namespace = obj
        .as_ref()
        .map(|o| obj_namespace(o).to_string())
        .unwrap_or_default();
    let (owned_vars, pod, container, image) =
        plugin_owned_vars(app, obj.as_ref(), &name, &namespace);
    let vars: Vec<(&str, &str)> = owned_vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let substitute = |text: &str| substitute_plugin_vars(text, &vars);
    // `command: sh, args: [-c, "... $IMAGE ..."]` is the standard
    // k9s plugin shape: cluster-controlled values substituted
    // into the shell string must be quoted for the context they
    // land in, or a crafted image name is shell injection
    // (#110). Detection runs on substituted command/args and
    // sees through wrappers (`env`/`sudo`/`timeout`/`kubectl
    // exec ... -- sh -c ...`); only the shell script arg is
    // quoted, direct-exec args keep the verbatim value.
    let verbatim_args: Vec<String> = plugin.args.iter().map(|a| substitute(a)).collect();
    let script_indices = plugin_shell_script_indices(&substitute(&plugin.command), &verbatim_args);
    // Command-position substitution is quoted too: a crafted
    // value must not become an arbitrary executable path/name
    // with spaces or metacharacters (safe names/paths pass).
    let command = substitute_plugin_vars_shell(&plugin.command, &vars, true);
    let args: Vec<String> = plugin
        .args
        .iter()
        .enumerate()
        .map(|(i, a)| substitute_plugin_vars_shell(a, &vars, script_indices.contains(&i)))
        .collect();
    let inv = PluginInvocation {
        command,
        args,
        name,
        namespace,
        pod,
        container,
        image,
    };
    if plugin.background {
        return run_plugin_background(app, &plugin, &inv).await;
    }
    run_plugin_foreground(terminal, app, runtime, &plugin, &inv).await
}

/// Plugin variables ($NAME/$NAMESPACE/$IMAGE/$POD/$CONTAINER/
/// $COL-<column> etc, #124) plus the pod/container/image
/// values also exported in the plugin environment.
fn plugin_owned_vars(
    app: &App,
    obj: Option<&serde_json::Value>,
    name: &str,
    namespace: &str,
) -> (Vec<(String, String)>, String, String, String) {
    let image = obj
        .and_then(|o| {
            crate::types::Pod::parse(o)
                .spec
                .containers
                .as_ref()
                .and_then(|cs| cs.first())
                .and_then(|c| c.image)
                .map(|s| s.to_string())
        })
        .unwrap_or_default();
    // $POD/$CONTAINER/$CLUSTER/$COL-<column> (#124).
    let pod = if app.def.gvr.resource == "pods" || app.synthetic_context.is_some() {
        name.to_string()
    } else {
        String::new()
    };
    let container = app
        .selected_synthetic()
        .filter(|_| app.special == Some(SpecialView::Containers))
        .and_then(|row| row.first().cloned())
        .or_else(|| {
            obj.and_then(|o| {
                crate::types::Pod::parse(o)
                    .spec
                    .containers
                    .as_ref()
                    .and_then(|cs| cs.first())
                    .and_then(|c| c.name)
                    .map(str::to_string)
            })
        })
        .unwrap_or_default();
    let mut owned_vars: Vec<(String, String)> = vec![
        ("$RESOURCE_NAME".into(), app.def.gvr.resource.clone()),
        ("$NAMESPACE".into(), namespace.to_string()),
        ("$CONTEXT".into(), app.context_name.clone()),
        ("$CLUSTER".into(), app.cluster_url.clone()),
        ("$FILTER".into(), app.filter.clone()),
        ("$IMAGE".into(), image.clone()),
        ("$POD".into(), pod.clone()),
        ("$CONTAINER".into(), container.clone()),
        ("$NAME".into(), name.to_string()),
    ];
    // $COL-NAME etc: displayed column values for the row.
    let displayed = app.columns();
    let cells: Vec<String> = if let Some(row) = app.selected_synthetic() {
        row
    } else if let Some(obj) = obj {
        let full = crate::resource::columns_for(&app.def, app.all_namespaces());
        let mut row = crate::resource::row_for(
            &app.def,
            obj,
            app.all_namespaces(),
            crate::resource::now_unix(),
        );
        if let Some((cpu, mem)) = app.metrics.get(&format!("{namespace}/{name}")) {
            for (col, val) in [("CPU", cpu), ("MEM", mem)] {
                if let Some(i) = full.iter().position(|c| *c == col)
                    && let Some(cell) = row.get_mut(i)
                {
                    *cell = val.clone();
                }
            }
        }
        displayed
            .iter()
            .map(|col| {
                full.iter()
                    .position(|c| c == col)
                    .and_then(|i| row.get(i).cloned())
                    .unwrap_or_default()
            })
            .collect()
    } else {
        Vec::new()
    };
    for (col, cell) in displayed.iter().zip(cells.iter()) {
        owned_vars.push((format!("$COL-{col}"), cell.clone()));
    }
    (owned_vars, pod, container, image)
}

fn plugin_command(app: &App, inv: &PluginInvocation) -> tokio::process::Command {
    let mut cmd = tokio::process::Command::new(&inv.command);
    cmd.args(&inv.args)
        .env_remove("KUBE_OXIDE_TOKEN")
        .env("NAME", &inv.name)
        .env("NAMESPACE", &inv.namespace)
        .env("CONTEXT", &app.context_name)
        .env("CLUSTER", &app.cluster_url)
        .env("POD", &inv.pod)
        .env("CONTAINER", &inv.container)
        .env("FILTER", &app.filter)
        .env("IMAGE", &inv.image)
        .env("RESOURCE_NAME", &app.def.gvr.resource);
    cmd
}

async fn run_plugin_background(
    app: &mut App,
    plugin: &crate::config::Plugin,
    inv: &PluginInvocation,
) -> Result<()> {
    let cmd = plugin_command(app, inv);
    match run_capped(cmd, Duration::from_secs(300)).await {
        Ok((_status, body)) => {
            app.show_text(format!("Plugin {}", plugin.name), &body);
        }
        Err(e) => app.error = Some(format!("plugin {}: {e}", plugin.name)),
    }
    Ok(())
}

async fn run_plugin_foreground(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    plugin: &crate::config::Plugin,
    inv: &PluginInvocation,
) -> Result<()> {
    // Foreground: suspend TUI, run attached, resume.
    disable_raw_mode()?;
    leave_screen(terminal)?;
    let status = plugin_command(app, inv).status().await;
    resume_terminal(terminal, app.mouse, true)?;
    match status {
        Ok(s) => app.status = format!("plugin {} exited {s}", plugin.name),
        Err(e) => app.error = Some(format!("plugin {}: {e}", plugin.name)),
    }
    load(app, runtime).await;
    Ok(())
}
