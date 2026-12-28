use super::*;

fn config_with_exec(script: &str) -> Config {
    let mut config = Config::new("https://127.0.0.1:6443".parse().unwrap());
    config.auth_info = serde_json::from_value(serde_json::json!({
        "exec": {
            "apiVersion": "client.authentication.k8s.io/v1",
            "command": "sh",
            "args": ["-c", script],
            "interactiveMode": "Never",
            "provideClusterInfo": true
        }
    }))
    .unwrap();
    config
}

#[test]
fn exec_plugin_token_oidc_style() {
    // OIDC/GKE/AKS plugins all return ExecCredential status.token.
    let mut config = config_with_exec("printf '{\"status\":{\"token\":\"oidc-token-123\"}}'");
    resolve_exec_auth_once(&mut config).unwrap();
    assert!(
        config.auth_info.exec.is_none(),
        "exec cleared after one run"
    );
    // SecretString Debug is redacted; presence is the assertion.
    assert!(config.auth_info.token.is_some());
}

#[test]
fn exec_plugin_client_certificate_is_base64_encoded() {
    let mut config = config_with_exec(
        "printf '{\"status\":{\"clientCertificateData\":\"CERTPEM\",\"clientKeyData\":\"KEYPEM\"}}'",
    );
    resolve_exec_auth_once(&mut config).unwrap();
    assert_eq!(
        config.auth_info.client_certificate_data.as_deref(),
        Some(crate::util::base64_encode(b"CERTPEM").as_str())
    );
    assert!(config.auth_info.client_key_data.is_some());
}

#[test]
fn exec_plugin_provide_cluster_info_env() {
    let mut config = config_with_exec(
        "case \"$KUBERNETES_EXEC_INFO\" in *127.0.0.1:6443*) printf '{\"status\":{\"token\":\"t\"}}';; *) exit 3;; esac",
    );
    resolve_exec_auth_once(&mut config).unwrap();

    // Cluster config + tls-server-name ride along (#146).
    let mut config = config_with_exec(
        "case \"$KUBERNETES_EXEC_INFO\" in *'\"audience\":\"sts\"'*) ;; *) exit 3;; esac; case \"$KUBERNETES_EXEC_INFO\" in *'\"tls-server-name\":\"api.internal\"'*) printf '{\"status\":{\"token\":\"t\"}}';; *) exit 4;; esac",
    );
    config.tls_server_name = Some("api.internal".into());
    config
        .auth_info
        .exec
        .as_mut()
        .unwrap()
        .other
        .insert("config".into(), serde_json::json!({"audience": "sts"}));
    resolve_exec_auth_once(&mut config).unwrap();
}

#[test]
fn exec_plugin_env_name_value_pairs() {
    // #44: exec.env [{name: TEST_PROFILE, value: expected-val}]
    // must reach the plugin as TEST_PROFILE=expected-val, not as
    // literal `name`/`value` variables.
    let mut config = Config::new("https://127.0.0.1:6443".parse().unwrap());
    config.auth_info = serde_json::from_value(serde_json::json!({
        "exec": {
            "apiVersion": "client.authentication.k8s.io/v1beta1",
            "command": "sh",
            "args": ["-c", "test \"$TEST_PROFILE\" = expected-val && test -z \"$name\" && printf '{\"status\":{\"token\":\"t\"}}'"],
            "env": [{"name": "TEST_PROFILE", "value": "expected-val"}],
            "interactiveMode": "Never"
        }
    }))
    .unwrap();
    resolve_exec_auth_once(&mut config).unwrap();
    assert!(config.auth_info.token.is_some());
}

#[test]
fn exec_plugin_failure_and_garbage_are_errors() {
    let mut config = config_with_exec("exit 1");
    assert!(resolve_exec_auth_once(&mut config).is_err());
    let mut config = config_with_exec("echo not-json");
    assert!(resolve_exec_auth_once(&mut config).is_err());
    let mut config = config_with_exec("printf '{\"status\":{}}'");
    assert!(resolve_exec_auth_once(&mut config).is_err());
}

#[test]
fn explicit_token_skips_exec_plugin() {
    // Plugin would fail; explicit token must win without running it.
    let mut config = config_with_exec("exit 1");
    config.auth_info.token = Some("explicit".into());
    resolve_exec_auth_once(&mut config).unwrap();
}

#[tokio::test]
async fn ipv6_cluster_url_constructs() {
    let client = KubeClient::from_url("https://[::1]:6443", "default").unwrap();
    assert_eq!(client.cluster_url, "https://[::1]:6443");
    assert!(KubeClient::from_url("https://[::1", "default").is_err());
    // Schemeless / hostless URLs and empty namespaces error
    // instead of building a client that fails obscurely later.
    assert!(KubeClient::from_url("example.com:6443", "default").is_err());
    assert!(KubeClient::from_url("https://", "default").is_err());
    assert!(KubeClient::from_url("", "default").is_err());
    assert!(KubeClient::from_url("https://example.com", "").is_err());
}

#[test]
fn raw_method_and_continue_token_guards() {
    assert_eq!(parse_raw_method("DELETE").unwrap(), Method::DELETE);
    assert!(parse_raw_method("DELET").is_err());
    assert!(parse_raw_method("").is_err());
    let mut seen = std::collections::HashSet::new();
    assert_eq!(
        advance_continue(&mut seen, Some("a".into())).unwrap(),
        Some("a".into())
    );
    assert!(advance_continue(&mut seen, Some("a".into())).is_err());
    assert_eq!(advance_continue(&mut seen, None).unwrap(), None);
}

#[test]
fn exec_plugin_timeout_kills_sleeping_plugin() {
    // A non-interactive plugin that never exits / never
    // closes stdout is killed at the deadline, not waited on.
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "exec sleep 30"]);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    let started = std::time::Instant::now();
    let err = run_exec_plugin(
        &mut cmd,
        "sleeping-plugin",
        Some(std::time::Duration::from_millis(200)),
    )
    .unwrap_err();
    assert!(err.to_string().contains("timed out"), "{err}");
    assert!(
        started.elapsed() < std::time::Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
    // A plugin that prints a credential then hangs (stdout
    // open, no exit) is also bounded by the deadline.
    let mut cmd = std::process::Command::new("sh");
    cmd.args(["-c", "printf '{}'; exec sleep 30"]);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::piped());
    let err = run_exec_plugin(
        &mut cmd,
        "hanging-plugin",
        Some(std::time::Duration::from_millis(200)),
    )
    .unwrap_err();
    assert!(err.to_string().contains("timed out"), "{err}");
}

#[test]
fn exec_plugin_oversized_wrong_kind_and_empty_token_rejected() {
    // Runaway plugin output is capped, not buffered unbounded.
    let mut config = config_with_exec("head -c 2097152 /dev/zero | tr '\\0' x");
    assert!(resolve_exec_auth_once(&mut config).is_err());
    let mut config =
        config_with_exec("printf '{\"kind\":\"NotExecCredential\",\"status\":{\"token\":\"t\"}}'");
    assert!(resolve_exec_auth_once(&mut config).is_err());
    let mut config = config_with_exec(
        "printf '{\"apiVersion\":\"client.authentication.k8s.io/v1beta1\",\"status\":{\"token\":\"t\"}}'",
    );
    assert!(resolve_exec_auth_once(&mut config).is_err());
    let mut config = config_with_exec("printf '{\"status\":{\"token\":\"\"}}'");
    assert!(resolve_exec_auth_once(&mut config).is_err());
}

#[test]
fn cluster_url_credentials_and_api_path_guards() {
    // Userinfo/query in --server: rejected, and the error must
    // not echo the credential back.
    for url in [
        "https://user:pass@example.com:6443",
        "https://example.com:6443?token=secret",
        "https://example.com:6443#secret",
    ] {
        let err = match KubeClient::from_url(url, "default") {
            Ok(_) => panic!("{url} must be rejected"),
            Err(e) => e,
        };
        assert!(!err.to_string().contains("pass"), "{err}");
        assert!(!err.to_string().contains("secret"), "{err}");
    }
    assert!(validate_api_path("/api/v1/pods?limit=1").is_ok());
    for bad in [
        "https://evil.example/api",
        "//evil.example/api",
        "/api\\v1",
        "api/v1",
        "/api/v1 pods",
    ] {
        assert!(validate_api_path(bad).is_err(), "{bad}");
    }
    assert_eq!(
        path_for_error("/api/v1/pods?continue=secret-token"),
        "/api/v1/pods"
    );
}

#[test]
fn proxy_url_config_is_preserved() {
    // kube-rs loader fills proxy_url from kubeconfig proxy-url /
    // HTTPS_PROXY with NO_PROXY matching (http-proxy feature);
    // guard that the field exists and round-trips a proxy URI.
    let mut config = Config::new("https://example.com:6443".parse().unwrap());
    config.proxy_url = Some("http://proxy.corp:3128".parse().unwrap());
    assert_eq!(config.proxy_url.unwrap().host(), Some("proxy.corp"));
}

#[test]
fn exec_plugin_relative_command_resolves_to_kubeconfig_dir() {
    // Relative exec path must not resolve against the cwd.
    let dir = crate::fsutil::private_temp_dir("exec-relative-test").unwrap();
    let path = dir.path().join("config");
    std::fs::write(
        &path,
        "apiVersion: v1\nkind: Config\nusers:\n- name: u\n  user:\n    exec:\n      apiVersion: client.authentication.k8s.io/v1\n      command: ./bin/auth-plugin\n      interactiveMode: Never\n",
    )
    .unwrap();
    let kc = load_kubeconfig_files(path.to_str().unwrap()).unwrap();
    let command = kc.auth_infos[0]
        .auth_info
        .as_ref()
        .unwrap()
        .exec
        .as_ref()
        .unwrap()
        .command
        .clone()
        .unwrap();
    assert_eq!(
        command,
        dir.path().join("./bin/auth-plugin").to_string_lossy()
    );
}

#[tokio::test]
async fn issue_146_exec_credential_refreshes_on_expiration_timestamp() {
    let dir = crate::fsutil::private_temp_dir("exec-refresh-test").unwrap();
    let counter = dir.path().join("count");
    let script = format!(
        "n=$(cat '{}' 2>/dev/null || echo 0); n=$((n+1)); printf %s \"$n\" > '{}'; \
         if [ \"$n\" = 1 ]; then exp=2000-01-01T00:00:00Z; else exp=2999-01-01T00:00:00Z; fi; \
         printf '{{\"status\":{{\"token\":\"token-%s\",\"expirationTimestamp\":\"%s\"}}}}' \"$n\" \"$exp\"",
        counter.display(),
        counter.display()
    );
    let mut config = config_with_exec(&script);
    let template = config.clone();
    let expires_at = resolve_exec_auth_once(&mut config).unwrap();
    assert_eq!(
        expires_at,
        crate::resource::parse_rfc3339_unix("2000-01-01T00:00:00Z")
    );
    let mut state = ClientState::new(
        Client::try_from(config).unwrap(),
        Some(ExecRefresh::new(template, expires_at.unwrap(), 0)),
    );
    state.current_client().await.unwrap();
    assert_eq!(std::fs::read_to_string(&counter).unwrap(), "2");
    // The refreshed credential is far from expiry: no third run.
    state.current_client().await.unwrap();
    assert_eq!(std::fs::read_to_string(&counter).unwrap(), "2");
}

#[tokio::test]
async fn issue_146_exec_refresh_failure_retries_and_malformed_expiry_errors() {
    let mut config = config_with_exec(
        "printf '{\"status\":{\"token\":\"t\",\"expirationTimestamp\":\"not-a-time\"}}'",
    );
    assert!(resolve_exec_auth_once(&mut config).is_err());

    let dir = crate::fsutil::private_temp_dir("exec-refresh-retry-test").unwrap();
    let counter = dir.path().join("count");
    let script = format!(
        "n=$(cat '{}' 2>/dev/null || echo 0); n=$((n+1)); printf %s \"$n\" > '{}'; \
         if [ \"$n\" = 2 ]; then exit 1; fi; \
         if [ \"$n\" = 1 ]; then exp=2000-01-01T00:00:00Z; else exp=2999-01-01T00:00:00Z; fi; \
         printf '{{\"status\":{{\"token\":\"token-%s\",\"expirationTimestamp\":\"%s\"}}}}' \"$n\" \"$exp\"",
        counter.display(),
        counter.display()
    );
    let mut config = config_with_exec(&script);
    let template = config.clone();
    let expires_at = resolve_exec_auth_once(&mut config).unwrap().unwrap();
    let mut state = ClientState::new(
        Client::try_from(config).unwrap(),
        Some(ExecRefresh::new(template, expires_at, 0)),
    );
    // Failed refresh errors this request but stays due, so the
    // next request retries instead of caching the dead token.
    assert!(state.current_client().await.is_err());
    state.current_client().await.unwrap();
    assert_eq!(std::fs::read_to_string(&counter).unwrap(), "3");
}

#[test]
fn exec_refresh_short_ttl_does_not_storm() {
    let config = config_with_exec("true");
    // 30s TTL: inside the 60s margin at mint time.
    let r = ExecRefresh::new(config.clone(), 1_030, 1_000);
    assert!(!r.due(1_000));
    assert!(!r.due(1_009));
    assert!(r.due(1_015));
    // Already expired / skewed: min interval, not every request.
    let r = ExecRefresh::new(config.clone(), 900, 1_000);
    assert!(!r.due(1_000));
    assert!(r.due(1_010));
    // Normal TTL: refresh at expiry - margin.
    let r = ExecRefresh::new(config, 2_000, 1_000);
    assert!(!r.due(1_939));
    assert!(r.due(1_940));
}
