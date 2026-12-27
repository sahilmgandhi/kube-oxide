// SPDX-License-Identifier: Apache-2.0
//! k9s plugin execution (split from mutate.rs, #87).

use super::super::*;
use super::shell::{
    plugin_shell_script_indices, substitute_plugin_vars, substitute_plugin_vars_shell,
};

struct PluginInvocation {
    command: String,
    args: Vec<String>,
    env: Vec<(String, String)>,
    pipes: Vec<String>,
}

pub(crate) async fn run_plugin(
    terminal: &mut Terminal<CrosstermBackend<Stdout>>,
    app: &mut App,
    runtime: &mut Runtime,
    idx: usize,
    inputs: &[(String, String)],
) -> Result<()> {
    let Some(plugin) = app.plugins.get(idx).cloned() else {
        return Ok(());
    };
    if app.readonly && plugin.dangerous {
        app.status = format!("read-only mode: dangerous plugin {} disabled", plugin.name);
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
    let owned_vars = plugin_owned_vars(app, obj.as_ref(), &name, &namespace, inputs);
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
    let env: Vec<(String, String)> = owned_vars
        .iter()
        .filter_map(|(k, v)| {
            let name = k.strip_prefix('$')?;
            // $COL-* names are not valid env names; substitution
            // in args still works for them.
            (!name.contains('-')).then(|| (name.to_string(), v.clone()))
        })
        .collect();
    let pipes: Vec<String> = plugin
        .pipes
        .iter()
        .map(|pipe| substitute_plugin_vars_shell(pipe, &vars, true))
        .collect();
    let inv = PluginInvocation {
        command,
        args,
        env,
        pipes,
    };
    if plugin.background {
        run_plugin_background(app, runtime, &plugin, inv);
        return Ok(());
    }
    if !inv.pipes.is_empty() {
        return run_plugin_piped(app, &plugin, &inv).await;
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
    inputs: &[(String, String)],
) -> Vec<(String, String)> {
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
    // $CLUSTER is the kubeconfig cluster name, not the URL;
    // $FILTER falls back to $NAME so log-stern-style plugins
    // stream the selected pod, not the whole namespace (#155).
    let cluster = if app.cluster_name.is_empty() {
        app.cluster_url.clone()
    } else {
        app.cluster_name.clone()
    };
    let filter = if app.filter.is_empty() {
        name.to_string()
    } else {
        app.filter.clone()
    };
    let mut owned_vars: Vec<(String, String)> = vec![
        ("$RESOURCE_NAME".into(), app.def.gvr.resource.clone()),
        ("$RESOURCE_GROUP".into(), app.def.gvr.group.clone()),
        ("$RESOURCE_VERSION".into(), app.def.gvr.version.clone()),
        ("$NAMESPACE".into(), namespace.to_string()),
        ("$CONTEXT".into(), app.context_name.clone()),
        ("$CLUSTER".into(), cluster),
        ("$USER".into(), app.user_name.clone()),
        ("$GROUPS".into(), app.groups.join(",")),
        ("$KUBECONFIG".into(), app.kubeconfig_path.clone()),
        ("$FILTER".into(), filter),
        ("$IMAGE".into(), image),
        ("$POD".into(), pod),
        ("$CONTAINER".into(), container),
        ("$NAME".into(), name.to_string()),
    ];
    for (input_name, value) in inputs {
        owned_vars.push((
            format!("$INPUT_{}", input_name.to_ascii_uppercase()),
            value.clone(),
        ));
    }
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
    owned_vars
}

fn plugin_command(inv: &PluginInvocation) -> tokio::process::Command {
    // `pipes:` run the (already var-substituted) command through
    // user-authored shell pipe stages (#155).
    let mut cmd = if inv.pipes.is_empty() {
        let mut cmd = tokio::process::Command::new(&inv.command);
        cmd.args(&inv.args);
        cmd
    } else {
        let mut script = shell_quote(&inv.command);
        for arg in &inv.args {
            script.push(' ');
            script.push_str(&shell_quote(arg));
        }
        for pipe in &inv.pipes {
            script.push_str(" | ");
            script.push_str(pipe);
        }
        let mut cmd = tokio::process::Command::new("sh");
        cmd.arg("-c").arg(script);
        cmd
    };
    cmd.env_remove("KUBE_OXIDE_TOKEN");
    for (key, value) in &inv.env {
        cmd.env(key, value);
    }
    cmd
}

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Completion flash for a captured (background/piped) plugin:
/// `overwriteOutput` replaces the generic message with stdout.
fn plugin_flash(
    plugin: &crate::config::Plugin,
    status: std::process::ExitStatus,
    body: &str,
) -> (bool, String) {
    if !status.success() {
        let detail = body.trim();
        return (
            true,
            if detail.is_empty() {
                format!("plugin {} exited {status}", plugin.name)
            } else {
                format!(
                    "plugin {} exited {status}: {}",
                    plugin.name,
                    detail.lines().next().unwrap_or_default()
                )
            },
        );
    }
    if plugin.overwrite_output && !body.trim().is_empty() {
        return (false, body.trim().to_string());
    }
    (false, format!("plugin {} done", plugin.name))
}

/// `background: true` spawns off the event loop and flashes
/// on completion instead of blocking/opening text (#155).
fn run_plugin_background(
    app: &mut App,
    runtime: &mut Runtime,
    plugin: &crate::config::Plugin,
    inv: PluginInvocation,
) {
    let plugin = plugin.clone();
    let tx = runtime.plugin_tx.clone();
    app.status = format!("plugin {} launched", plugin.name);
    tokio::spawn(async move {
        let cmd = plugin_command(&inv);
        let message = match run_capped(cmd, Duration::from_secs(300)).await {
            Ok((status, body)) => plugin_flash(&plugin, status, &body),
            Err(e) => (true, format!("plugin {}: {e}", plugin.name)),
        };
        let _ = tx.send(message).await;
    });
}

/// Foreground plugin with `pipes:`: captured output in text view.
async fn run_plugin_piped(
    app: &mut App,
    plugin: &crate::config::Plugin,
    inv: &PluginInvocation,
) -> Result<()> {
    let cmd = plugin_command(inv);
    match run_capped(cmd, Duration::from_secs(300)).await {
        Ok((status, body)) => {
            if plugin.overwrite_output {
                let (is_error, message) = plugin_flash(plugin, status, &body);
                if is_error {
                    app.error = Some(message);
                } else {
                    app.set_toast(message);
                }
            } else if status.success() {
                app.show_text(format!("Plugin {}", plugin.name), &body);
            } else {
                app.error = Some(plugin_flash(plugin, status, &body).1);
            }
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
    let status = plugin_command(inv).status().await;
    resume_terminal(terminal, app.mouse, true)?;
    match status {
        Ok(s) => app.status = format!("plugin {} exited {s}", plugin.name),
        Err(e) => app.error = Some(format!("plugin {}: {e}", plugin.name)),
    }
    load(app, runtime).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue_155_plugin_vars_and_flash() {
        let def = crate::resource::registry()
            .into_iter()
            .find(|d| d.gvr.resource == "pods")
            .unwrap();
        let mut app = App::new(def, Scope::All);
        app.context_name = "ctx".into();
        app.cluster_url = "https://10.0.0.1:6443".into();
        app.cluster_name = "prod-cluster".into();
        app.user_name = "sahil".into();
        app.groups = vec!["dev".into(), "ops".into()];
        app.kubeconfig_path = "/home/x/.kube/config".into();
        let obj = serde_json::json!({
            "metadata": {"name": "web", "namespace": "prod"},
            "spec": {"containers": [{"name": "web", "image": "nginx:1"}]}
        });
        let vars = plugin_owned_vars(
            &app,
            Some(&obj),
            "web",
            "prod",
            &[("message".into(), "hi".into())],
        );
        let get = |k: &str| {
            vars.iter()
                .find(|(name, _)| name == k)
                .map(|(_, v)| v.as_str())
                .unwrap_or("<missing>")
        };
        assert_eq!(get("$CLUSTER"), "prod-cluster");
        assert_eq!(get("$USER"), "sahil");
        assert_eq!(get("$GROUPS"), "dev,ops");
        assert_eq!(get("$KUBECONFIG"), "/home/x/.kube/config");
        assert_eq!(get("$RESOURCE_GROUP"), "");
        assert_eq!(get("$RESOURCE_VERSION"), "v1");
        // No filter: $FILTER falls back to $NAME.
        assert_eq!(get("$FILTER"), "web");
        assert_eq!(get("$INPUT_MESSAGE"), "hi");

        // overwriteOutput flash replaces the generic message.
        let mut plugin = crate::config::Plugin {
            name: "x".into(),
            overwrite_output: true,
            ..Default::default()
        };
        let ok = std::process::Command::new("true").status().unwrap();
        assert_eq!(
            plugin_flash(&plugin, ok, "copied hosts\n"),
            (false, "copied hosts".to_string())
        );
        plugin.overwrite_output = false;
        assert_eq!(
            plugin_flash(&plugin, ok, "ignored"),
            (false, "plugin x done".to_string())
        );
        // Pipes build a shell pipeline around quoted argv.
        let inv = PluginInvocation {
            command: "kubectl".into(),
            args: vec!["get".into(), "po".into(), "a'b".into()],
            env: vec![],
            pipes: vec!["grep fred".into(), "wc -l".into()],
        };
        let cmd = plugin_command(&inv);
        assert_eq!(cmd.as_std().get_program(), "sh");
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            args,
            vec![
                "-c".to_string(),
                "'kubectl' 'get' 'po' 'a'\\''b' | grep fred | wc -l".to_string()
            ]
        );
    }
}
