// SPDX-License-Identifier: Apache-2.0
//! Helm plugin install/list/update/uninstall with a temp dir.

use super::plugin_cmd::{helm_plugin_a, helm_plugin_b, helm_plugin_c, helm_plugin_d};
use super::*;

#[tokio::test]
async fn cov_helm_plugin_lifecycle() {
    let root = crate::fsutil::private_temp_dir("helm-plugin-cov").unwrap();
    let plugins_dir = root.path().join("plugins");
    std::fs::create_dir_all(&plugins_dir).unwrap();
    let src = root.path().join("myplugin");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(
        src.join("plugin.yaml"),
        "name: myplugin\nversion: 1.0.0\ndescription: Does things\nusage: myplugin [args]\ncommand: \"$HELM_PLUGIN_DIR/myplugin.sh\"\n",
    )
    .unwrap();
    std::fs::write(
        src.join("myplugin.sh"),
        "#!/bin/sh\necho hello from myplugin\n",
    )
    .unwrap();
    let opts = GlobalOpts::default();
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    helm_plugin_a(&opts, "list", &args(&["list"]), &plugins_dir)
        .await
        .unwrap()
        .unwrap();
    helm_plugin_b(
        &opts,
        "install",
        &args(&["install", &src.display().to_string()]),
        &plugins_dir,
    )
    .await
    .unwrap()
    .unwrap();
    helm_plugin_a(&opts, "list", &args(&["list"]), &plugins_dir)
        .await
        .unwrap()
        .unwrap();
    let json_opts = GlobalOpts {
        output: Some("json".into()),
        ..Default::default()
    };
    helm_plugin_a(&json_opts, "list", &args(&["list"]), &plugins_dir)
        .await
        .unwrap()
        .unwrap();
    // Update of a non-VCS plugin errors; missing plugin errors.
    assert!(
        helm_plugin_d(
            &opts,
            "update",
            &args(&["update", "myplugin"]),
            &plugins_dir
        )
        .await
        .unwrap()
        .is_err()
    );
    assert!(
        helm_plugin_d(&opts, "update", &args(&["update", "nope"]), &plugins_dir)
            .await
            .unwrap()
            .is_err()
    );
    helm_plugin_c(
        &opts,
        "uninstall",
        &args(&["uninstall", "myplugin"]),
        &plugins_dir,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        helm_plugin_c(
            &opts,
            "uninstall",
            &args(&["uninstall", "myplugin"]),
            &plugins_dir
        )
        .await
        .unwrap()
        .is_err()
    );
    helm_plugin_d(&opts, "update", &args(&["update"]), &plugins_dir)
        .await
        .unwrap()
        .unwrap();
}
