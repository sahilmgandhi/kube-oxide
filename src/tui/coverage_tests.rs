// SPDX-License-Identifier: Apache-2.0
//! TUI load/action coverage against the mock apiserver and demo
//! data: every resource view, special view, and safe action.

use super::*;
use crate::coverage_tests::mock;

fn runtime(client: Option<KubeClient>, demo: bool) -> Runtime {
    let (plugin_tx, plugin_rx) = tokio::sync::mpsc::channel(64);
    Runtime {
        cli: Cli::try_parse_from(["k9s-oxide"]).unwrap(),
        client,
        demo,
        log_rx: None,
        log_task: None,
        watch_rx: None,
        watch_task: None,
        watch_key: String::new(),
        watch_failures: 0,
        watch_retry_at: None,
        forwards: Vec::new(),
        plugin_tx,
        plugin_rx,
        log_target: None,
        fast_forwards: Vec::new(),
        port_forward_address: None,
        screen_dump_dir: None,
        helm_cache: Default::default(),
    }
}

fn app_for(resource: &str) -> App {
    let def = match resolve(resource, &[]) {
        Some(Resolved::Resource(def)) => def,
        _ => panic!("{resource} resolves"),
    };
    let mut app = App::new(def, Scope::All);
    app.context_name = "mock".into();
    app.cluster_url = "http://mock".into();
    app
}

#[tokio::test]
async fn cov_tui_load_all_views_mock_and_demo() {
    let m = mock();
    let client = KubeClient::from_url(&m.url, "default").unwrap();
    let mut rt = runtime(Some(client), false);
    for resource in [
        "pods",
        "services",
        "deployments",
        "replicasets",
        "statefulsets",
        "daemonsets",
        "jobs",
        "cronjobs",
        "configmaps",
        "secrets",
        "nodes",
        "namespaces",
        "events",
        "persistentvolumeclaims",
        "serviceaccounts",
        "roles",
        "rolebindings",
        "clusterroles",
        "clusterrolebindings",
        "ingresses",
        "leases",
        "endpoints",
    ] {
        let mut app = app_for(resource);
        load(&mut app, &mut rt).await;
        assert!(!app.rows.is_empty(), "{resource} rows: {:?}", app.error);
        if let Some(client) = &rt.client {
            refresh_metrics(&mut app, client).await;
        }
        load_workloads(&mut app, &mut rt).await;
    }
    // Special views.
    for special in [
        SpecialView::Pulses,
        SpecialView::Helm,
        SpecialView::HelmHistory,
        SpecialView::Xrays,
        SpecialView::Contexts,
        SpecialView::Benchmarks,
        SpecialView::PortForwards,
        SpecialView::Aliases,
        SpecialView::Sanitizers,
        SpecialView::Scans,
        SpecialView::Rbac,
        SpecialView::Cpu,
        SpecialView::Memory,
        SpecialView::References,
        SpecialView::Workloads,
        SpecialView::Containers,
        SpecialView::Users,
        SpecialView::Groups,
        SpecialView::Dirs,
        SpecialView::Help,
        SpecialView::ScreenDumps,
        SpecialView::FastForwards,
    ] {
        let mut app = app_for("pods");
        app.special = Some(special);
        load(&mut app, &mut rt).await;
        load_special(&mut app, &mut rt).await;
    }
    // Demo mode loads.
    let mut demo_rt = runtime(None, true);
    for resource in ["pods", "deployments", "services", "nodes", "secrets"] {
        let mut app = app_for(resource);
        app.demo = true;
        load(&mut app, &mut demo_rt).await;
        assert!(!app.rows.is_empty(), "demo {resource}");
    }
}

#[tokio::test]
async fn cov_tui_actions_against_mock() {
    let m = mock();
    let client = KubeClient::from_url(&m.url, "default").unwrap();
    let mut rt = runtime(Some(client), false);
    let mut terminal = Terminal::with_options(
        CrosstermBackend::new(std::io::stdout()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 120, 40)),
        },
    )
    .unwrap();
    for resource in [
        "pods",
        "deployments",
        "services",
        "nodes",
        "secrets",
        "configmaps",
    ] {
        let mut app = app_for(resource);
        load(&mut app, &mut rt).await;
        for action in [
            Action::None,
            Action::Load,
            Action::ShowLogs {
                previous: false,
                container: None,
            },
            Action::ReloadLogs {
                all_containers: true,
                timestamps: true,
                since_seconds: Some(60),
                previous: false,
            },
            Action::DescribeEvents,
            Action::Copy("web-abc".into()),
            Action::StopForward,
            Action::ScaleSelected(3),
            Action::HelmValues,
            Action::RbacPolicy,
            Action::AllNamespaces,
            Action::PickNamespace,
        ] {
            let _ = handle_action(&mut terminal, &mut app, &mut rt, action).await;
        }
    }
    // Mutations + delete + bulk on pods/deployments.
    for resource in ["pods", "deployments", "nodes"] {
        let mut app = app_for(resource);
        load(&mut app, &mut rt).await;
        for mutation in [
            Mutation::Restart,
            Mutation::Cordon(true),
            Mutation::Cordon(false),
            Mutation::Label {
                key: "team".into(),
                value: "core".into(),
                annotate: false,
            },
            Mutation::Label {
                key: "team-note".into(),
                value: "hi".into(),
                annotate: true,
            },
            Mutation::SetImage("nginx:1.28".into()),
            Mutation::Kill,
            Mutation::TriggerCronJob,
            Mutation::ToggleSuspendCronJob,
            Mutation::RerunJob,
            Mutation::Rollback,
        ] {
            let _ = handle_action(&mut terminal, &mut app, &mut rt, Action::Mutate(mutation)).await;
        }
        let _ = handle_action(
            &mut terminal,
            &mut app,
            &mut rt,
            Action::DeleteSelected {
                propagation: Propagation::Background,
                force: false,
            },
        )
        .await;
        let _ = handle_action(
            &mut terminal,
            &mut app,
            &mut rt,
            Action::BulkDelete {
                propagation: Propagation::Background,
                force: false,
            },
        )
        .await;
        let _ = handle_action(&mut terminal, &mut app, &mut rt, Action::BulkKill).await;
        let _ = handle_action(&mut terminal, &mut app, &mut rt, Action::HelmRollback).await;
    }
    assert!(
        handle_action(&mut terminal, &mut app_for("pods"), &mut rt, Action::Quit)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn cov_tui_watch_and_logs() {
    let m = mock();
    let client = KubeClient::from_url(&m.url, "default").unwrap();
    let mut rt = runtime(Some(client), false);
    let mut app = app_for("pods");
    load(&mut app, &mut rt).await;
    start_watch(&mut app, &mut rt, Some("7".into())).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    if let Some(rx) = &mut rt.watch_rx {
        while rx.try_recv().is_ok() {}
    }
    rt.stop_watch();
    reload_logs(&mut app, &mut rt, false, true, Some(60), false).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    if let Some(rx) = &mut rt.log_rx {
        while rx.try_recv().is_ok() {}
    }
    rt.stop_logs();
}

#[tokio::test]
async fn cov_tui_more_actions() {
    let m = mock();
    let client = KubeClient::from_url(&m.url, "default").unwrap();
    let mut rt = runtime(Some(client), false);
    let mut terminal = Terminal::with_options(
        CrosstermBackend::new(std::io::stdout()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 120, 40)),
        },
    )
    .unwrap();
    for resource in ["pods", "nodes"] {
        let mut app = app_for(resource);
        load(&mut app, &mut rt).await;
        for action in [
            Action::PortForward {
                local: 0,
                remote: 80,
            },
            Action::StopForward,
            Action::ScanImage,
            Action::ScreenDump,
            Action::SaveLogs,
            Action::Benchmark(m.url.clone()),
            Action::SwitchContext("mock".into()),
            Action::CycleContext(1),
            Action::CycleContext(-1),
        ] {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                handle_action(&mut terminal, &mut app, &mut rt, action),
            )
            .await;
        }
    }
}

#[tokio::test]
async fn cov_tui_demo_all_resources() {
    let mut rt = runtime(None, true);
    for resource in [
        "pods",
        "deployments",
        "services",
        "nodes",
        "namespaces",
        "configmaps",
        "secrets",
        "jobs",
        "cronjobs",
        "statefulsets",
        "daemonsets",
        "replicasets",
        "ingresses",
        "persistentvolumeclaims",
        "persistentvolumes",
        "serviceaccounts",
        "roles",
        "rolebindings",
        "clusterroles",
        "clusterrolebindings",
        "events",
        "endpoints",
    ] {
        let mut app = app_for(resource);
        app.demo = true;
        load(&mut app, &mut rt).await;
    }
    let mut app = app_for("pods");
    load_workloads(&mut app, &mut rt).await;
    for view in [
        SpecialView::Pulses,
        SpecialView::Helm,
        SpecialView::Xrays,
        SpecialView::Rbac,
        SpecialView::Cpu,
        SpecialView::Memory,
        SpecialView::Workloads,
        SpecialView::Containers,
        SpecialView::Scans,
        SpecialView::Sanitizers,
        SpecialView::References,
    ] {
        let mut app = app_for("pods");
        app.special = Some(view);
        app.demo = true;
        load(&mut app, &mut rt).await;
        load_special(&mut app, &mut rt).await;
    }
}

#[test]
fn cov_app_state_ops() {
    let mut app = app_for("pods");
    app.demo = true;
    app.set_rows(crate::demo::demo_objects(&app.def.gvr));
    for filter in [
        "web",
        "name:web",
        "app=web",
        "re:^web",
        "fz:wb",
        "!api",
        "-l app=web",
        "",
    ] {
        app.filter = filter.into();
        app.set_rows(crate::demo::demo_objects(&app.def.gvr));
    }
    app.filter.clear();
    app.set_rows(crate::demo::demo_objects(&app.def.gvr));
    for cmd in [
        "pods",
        "deployments",
        "services",
        "nodes",
        "secrets",
        "configmaps",
        "jobs",
        "events",
        "pulse",
        "helm",
        "xray",
        "ctx",
        "aliases",
        "benchmarks",
        "pf",
        "rbac",
        "scans",
        "sanitizers",
        "cpu",
        "memory",
        "workloads",
        "containers",
        "users",
        "groups",
        "dirs",
        "help",
        "screendumps",
        "fastforwards",
        "helm-history",
        "references",
    ] {
        let _ = app.goto_command(cmd);
    }
    let _ = app.goto_command("pods");
    app.set_rows(crate::demo::demo_objects(&app.def.gvr));
    app.show_yaml();
    app.show_describe();
    app.show_text("title".into(), "body");
    app.go_back();
    app.go_back();
    app.go_back();
}

#[tokio::test]
async fn cov_tui_ws_actions() {
    let m = mock();
    let client = KubeClient::from_url(&m.url, "default").unwrap();
    let mut rt = runtime(Some(client), false);
    let mut terminal = Terminal::with_options(
        CrosstermBackend::new(std::io::stdout()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 120, 40)),
        },
    )
    .unwrap();
    for resource in ["pods", "nodes", "deployments"] {
        let mut app = app_for(resource);
        load(&mut app, &mut rt).await;
        for action in [
            Action::PortForward {
                local: 0,
                remote: 80,
            },
            Action::StopForward,
            Action::ScanImage,
            Action::ScreenDump,
            Action::SaveLogs,
        ] {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                handle_action(&mut terminal, &mut app, &mut rt, action),
            )
            .await;
        }
    }
}

#[tokio::test]
async fn cov2_tui_action_variants() {
    let m = mock();
    let client = KubeClient::from_url(&m.url, "default").unwrap();
    let mut rt = runtime(Some(client), false);
    let mut terminal = Terminal::with_options(
        CrosstermBackend::new(std::io::stdout()),
        ratatui::TerminalOptions {
            viewport: ratatui::Viewport::Fixed(ratatui::layout::Rect::new(0, 0, 120, 40)),
        },
    )
    .unwrap();
    // Readonly blocks mutations; demo blocks writes too.
    for (readonly, demo) in [(true, false), (false, true)] {
        let mut app = app_for("pods");
        app.readonly = readonly;
        app.demo = demo;
        load(&mut app, &mut rt).await;
        for action in [
            Action::DeleteSelected {
                propagation: Propagation::Foreground,
                force: true,
            },
            Action::Mutate(Mutation::Restart),
            Action::BulkDelete {
                propagation: Propagation::Orphan,
                force: false,
            },
            Action::BulkKill,
            Action::ScaleSelected(2),
            Action::NodeShell,
            Action::HelmRollback,
        ] {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                handle_action(&mut terminal, &mut app, &mut rt, action),
            )
            .await;
        }
    }
    // Special-view actions and remaining variants on mock.
    for special in [
        SpecialView::Helm,
        SpecialView::HelmHistory,
        SpecialView::Rbac,
        SpecialView::PortForwards,
    ] {
        let mut app = app_for("pods");
        app.special = Some(special);
        load(&mut app, &mut rt).await;
        for action in [
            Action::HelmValues,
            Action::HelmRollback,
            Action::RbacPolicy,
            Action::StopForward,
            Action::DescribeEvents,
            Action::ScanImage,
        ] {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                handle_action(&mut terminal, &mut app, &mut rt, action),
            )
            .await;
        }
    }
    for resource in [
        "pods",
        "services",
        "deployments",
        "nodes",
        "cronjobs",
        "jobs",
    ] {
        let mut app = app_for(resource);
        load(&mut app, &mut rt).await;
        for action in [
            Action::ShowLogs {
                previous: true,
                container: Some("web".into()),
            },
            Action::ReloadLogs {
                all_containers: false,
                timestamps: false,
                since_seconds: None,
                previous: true,
            },
            Action::PortForward {
                local: 0,
                remote: 80,
            },
            Action::StopForward,
            Action::Benchmark(format!("{}/", m.url)),
            Action::Benchmark("http://127.0.0.1:1/".into()),
            Action::RunPlugin {
                idx: 0,
                inputs: vec![],
            },
            Action::WorkloadRestart {
                resource: "deployments".into(),
                namespace: "default".into(),
                name: "web".into(),
            },
        ] {
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                handle_action(&mut terminal, &mut app, &mut rt, action),
            )
            .await;
        }
        rt.stop_logs();
        rt.stop_watch();
    }
    // Demo logs + container rows + node shell pod shape.
    let mut demo_rt = runtime(None, true);
    let mut app = app_for("pods");
    app.demo = true;
    load(&mut app, &mut demo_rt).await;
    reload_logs(&mut app, &mut demo_rt, true, true, Some(60), false).await;
    if let Some(row) = app.rows.first().cloned() {
        assert!(!container_rows(&row).is_empty());
    }
    let _ = node_shell_pod(
        &crate::config::ShellPodConfig::default(),
        "node-1",
        "shell-pod",
    );
    let _ = config_mtime(&rt.cli).await;
}
