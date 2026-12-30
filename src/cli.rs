// SPDX-License-Identifier: Apache-2.0
//! CLI surface, mirroring k9s flags (cmd/root.go) so muscle memory and
//! scripts carry over. Flags kube-oxide parses but doesn't act on yet are
//! accepted rather than rejected.

use clap::{Parser, Subcommand};

fn parse_refresh(text: &str) -> Result<f64, String> {
    let value: f64 = text
        .parse()
        .map_err(|_| format!("invalid refresh rate: {text:?}"))?;
    if value.is_finite() && value >= 0.0 {
        Ok(value)
    } else {
        Err(format!("invalid refresh rate: {text:?}"))
    }
}

fn parse_non_empty(text: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        Err("value must not be empty".to_string())
    } else {
        Ok(text.to_string())
    }
}

#[derive(Parser, Debug, Clone, Default)]
#[command(
    name = "k9s-oxide",
    version,
    about = "A graphical CLI for your Kubernetes cluster management.",
    long_about = "k9s-oxide is a Rust port of k9s: a CLI to view and manage your Kubernetes clusters."
)]
pub struct Cli {
    /// Specify the default refresh rate as a float (sec)
    #[arg(short = 'r', long = "refresh", value_name = "SECONDS", value_parser = parse_refresh)]
    pub refresh: Option<f64>,

    /// Specify a log level (error, warn, info, debug)
    #[arg(short = 'l', long = "logLevel", value_name = "LEVEL", value_parser = ["error", "warn", "info", "debug"])]
    pub log_level: Option<String>,

    /// Specify the log file
    #[arg(long = "logFile", value_name = "PATH")]
    pub log_file: Option<String>,

    /// Turn header off
    #[arg(long)]
    pub headless: bool,

    /// Turn logo off
    #[arg(long)]
    pub logoless: bool,

    /// Turn crumbs off
    #[arg(long)]
    pub crumbsless: bool,

    /// Turn splash screen off
    #[arg(long)]
    pub splashless: bool,

    /// Invert skin (dark to light, light to dark), preserving colors
    #[arg(long)]
    pub invert: bool,

    /// Launch in all namespaces
    #[arg(short = 'A', long = "all-namespaces", global = true)]
    pub all_namespaces: bool,

    /// Overrides the default resource to load when the application launches
    #[arg(short = 'c', long = "command", value_name = "RESOURCE", value_parser = parse_non_empty)]
    pub command: Option<String>,

    /// Sets readOnly mode by overriding readOnly configuration setting
    #[arg(long, global = true, conflicts_with = "write")]
    pub readonly: bool,

    /// Sets write mode by overriding the readOnly configuration setting
    #[arg(long, global = true)]
    pub write: bool,

    /// Sets a path to a dir for screen dumps
    #[arg(long = "screen-dump-dir", value_name = "PATH")]
    pub screen_dump_dir: Option<String>,

    /// Path to the kubeconfig file to use for CLI requests
    #[arg(long, global = true)]
    pub kubeconfig: Option<String>,

    /// The length of time to wait before giving up on a single server request
    #[arg(long = "request-timeout", value_name = "DURATION", global = true)]
    pub request_timeout: Option<String>,

    /// The name of the kubeconfig context to use
    #[arg(long, global = true, value_parser = parse_non_empty)]
    pub context: Option<String>,

    /// The name of the kubeconfig cluster to use
    #[arg(long, global = true, value_parser = parse_non_empty)]
    pub cluster: Option<String>,

    /// The name of the kubeconfig user to use
    #[arg(long, global = true, value_parser = parse_non_empty)]
    pub user: Option<String>,

    /// If present, the namespace scope for this CLI request
    #[arg(short = 'n', long, global = true, value_parser = parse_non_empty)]
    pub namespace: Option<String>,

    /// Username to impersonate for the operation
    #[arg(long = "as", value_name = "USER", global = true)]
    pub impersonate: Option<String>,

    /// Group to impersonate for the operation
    #[arg(long = "as-group", value_name = "GROUP", global = true)]
    pub impersonate_group: Vec<String>,

    /// UID to impersonate for the operation
    #[arg(long = "as-uid", value_name = "UID", global = true)]
    pub impersonate_uid: Option<String>,

    /// If true, the server's caCertFile will not be checked for validity
    #[arg(long = "insecure-skip-tls-verify", global = true)]
    pub insecure_skip_tls_verify: bool,

    /// The flag was given explicitly (kubectl/helm path), so an
    /// explicit `=false` overrides kubeconfig `true`.
    #[arg(skip)]
    pub insecure_skip_tls_verify_set: bool,

    /// `--server` override from the kubectl/helm global flags:
    /// replaces only the cluster URL, keeping kubeconfig
    /// CA/auth (#136). Not a k9s-oxide flag.
    #[arg(skip)]
    pub server: Option<String>,

    /// Path to a cert file for the certificate authority
    #[arg(long = "certificate-authority", value_name = "PATH", global = true)]
    pub certificate_authority: Option<String>,

    /// Path to a client key file for TLS
    #[arg(long = "client-key", value_name = "PATH", global = true)]
    pub client_key: Option<String>,

    /// Path to a client certificate file for TLS
    #[arg(long = "client-certificate", value_name = "PATH", global = true)]
    pub client_certificate: Option<String>,

    /// Server name to use for server certificate validation
    #[arg(long = "tls-server-name", value_name = "NAME", global = true)]
    pub tls_server_name: Option<String>,

    /// Default cache directory
    #[arg(long = "cache-dir", value_name = "PATH", global = true)]
    pub cache_dir: Option<String>,

    /// Bearer token for authentication to the API server
    #[arg(long, global = true)]
    pub token: Option<String>,

    /// File containing a bearer token (preferred over --token,
    /// which is visible in process listings; or KUBE_OXIDE_TOKEN)
    #[arg(long = "token-file", value_name = "PATH", global = true)]
    pub token_file: Option<String>,

    /// Reveal Secret values in agent commands (redacted by default)
    #[arg(long = "show-secrets", global = true)]
    pub show_secrets: bool,

    /// Run against built-in demo data instead of a cluster
    /// (kube-oxide extra; k9s has no equivalent)
    #[arg(long, global = true)]
    pub demo: bool,

    #[command(subcommand)]
    pub subcommand: Option<Sub>,
}

#[derive(Subcommand, Debug, Clone)]
pub enum Sub {
    /// kubectl port: pass kubectl commands through (get, describe, ...)
    Kubectl {
        /// kubectl arguments, passed through verbatim
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
    /// Print version information
    Version {
        /// Short version output
        #[arg(short = 's', long = "short")]
        short: bool,
    },
    /// Print runtime info (config, log and data locations)
    Info,
    /// Generate shell completions
    Completion {
        /// Shell: bash, zsh, fish, powershell, elvish
        shell: String,
    },
    /// List resources as structured data (agent-friendly, no TUI)
    List {
        /// Resource: alias (po), name, kind, or GVR (apps/v1/deployments)
        resource: String,
        /// Filter: substring, label=value, name:foo, re:regex, fz:fuzzy, !inverse
        #[arg(long, allow_hyphen_values = true)]
        filter: Option<String>,
        /// Include full objects
        #[arg(long)]
        raw: bool,
        /// Output format: json (default), yaml, table
        #[arg(short = 'o', long = "output", default_value = "json", value_parser = ["json", "yaml", "table"])]
        output: String,
    },
    /// Get one object as JSON/YAML
    Get {
        resource: String,
        name: String,
        #[arg(short = 'o', long = "output", default_value = "json", value_parser = ["json", "yaml", "table"])]
        output: String,
    },
    /// Describe one object (text + events + object)
    Describe {
        resource: String,
        name: String,
        #[arg(short = 'o', long = "output", default_value = "json", value_parser = ["json", "yaml", "table"])]
        output: String,
    },
    /// Pod logs as structured lines
    Logs {
        pod: String,
        #[arg(short = 'c', long)]
        container: Option<String>,
        #[arg(long, default_value_t = 200)]
        tail: u32,
        #[arg(long)]
        previous: bool,
        #[arg(long = "since-seconds")]
        since_seconds: Option<u64>,
        #[arg(short = 'o', long = "output", default_value = "json", value_parser = ["json", "yaml", "table"])]
        output: String,
    },
    /// Cluster events
    Events {
        #[arg(long)]
        warnings_only: bool,
        #[arg(short = 'o', long = "output", default_value = "json", value_parser = ["json", "yaml", "table"])]
        output: String,
    },
    /// Cluster health summary
    Pulse {
        #[arg(short = 'o', long = "output", default_value = "json", value_parser = ["json", "yaml", "table"])]
        output: String,
    },
    /// Popeye-style findings
    Sanitize {
        #[arg(short = 'o', long = "output", default_value = "json", value_parser = ["json", "yaml", "table"])]
        output: String,
    },
    /// Catalog of known resources and aliases
    Resources {
        #[arg(short = 'o', long = "output", default_value = "json", value_parser = ["json", "yaml", "table"])]
        output: String,
    },
    /// Scale a workload (needs --write)
    Scale {
        resource: String,
        name: String,
        replicas: u64,
    },
    /// Rollout-restart a workload (needs --write)
    Restart { resource: String, name: String },
    /// Delete one object (needs --write)
    Delete { resource: String, name: String },
    /// MCP server over stdio for AI agents (read-only unless --write)
    Mcp,
    /// Write man pages for all four tools into a directory
    #[command(hide = true)]
    GenerateMan {
        /// Output directory
        dir: std::path::PathBuf,
    },
    /// Write shell completions for all four tools into a directory
    #[command(hide = true)]
    GenerateCompletions {
        /// Output directory (bash/, zsh/, fish/ created inside)
        dir: std::path::PathBuf,
    },
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    #[test]
    fn cli_parse() {
        let c = Cli::try_parse_from(["k9s-oxide", "-A", "-n", "prod"]).unwrap();
        assert!(c.all_namespaces);
        assert_eq!(c.namespace.as_deref(), Some("prod"));
        assert!(Cli::try_parse_from(["k9s-oxide", "--bogus"]).is_err());
        // Invalid values are rejected at parse time, before any
        // cluster connection or mutation.
        assert!(Cli::try_parse_from(["k9s-oxide", "-r", "inf"]).is_err());
        assert!(Cli::try_parse_from(["k9s-oxide", "-r", "NaN"]).is_err());
        assert!(Cli::try_parse_from(["k9s-oxide", "-r", "-1"]).is_err());
        assert!(Cli::try_parse_from(["k9s-oxide", "--logLevel", "trace"]).is_err());
        assert!(Cli::try_parse_from(["k9s-oxide", "-n", ""]).is_err());
        assert!(Cli::try_parse_from(["k9s-oxide", "list", "pods", "-o", "xml"]).is_err());
        assert!(Cli::try_parse_from(["k9s-oxide", "list", "pods", "-o", "yaml"]).is_ok());
        assert!(Cli::try_parse_from(["k9s-oxide", "--readonly", "--write", "mcp"]).is_err());
        // #124: --filter '-l app=single' must not be a clap error.
        let c = Cli::try_parse_from(["k9s-oxide", "list", "pods", "--filter", "-l app=single"])
            .unwrap();
        assert!(matches!(
            c.subcommand,
            Some(Sub::List { filter: Some(ref f), .. }) if f == "-l app=single"
        ));
    }
}
