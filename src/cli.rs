// SPDX-License-Identifier: Apache-2.0
//! CLI surface, mirroring k9s flags (cmd/root.go) so muscle memory and
//! scripts carry over. Flags kube-oxide parses but doesn't act on yet are
//! marked as such in PARITY.md rather than rejected.

use clap::{Parser, Subcommand};

#[derive(Parser, Debug, Clone)]
#[command(
    name = "kube-oxide",
    version,
    about = "A graphical CLI for your Kubernetes cluster management.",
    long_about = "kube-oxide is a Rust port of k9s: a CLI to view and manage your Kubernetes clusters."
)]
pub struct Cli {
    /// Specify the default refresh rate as a float (sec)
    #[arg(short = 'r', long = "refresh", value_name = "SECONDS")]
    pub refresh: Option<f64>,

    /// Specify a log level (error, warn, info, debug)
    #[arg(short = 'l', long = "logLevel", value_name = "LEVEL")]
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
    #[arg(short = 'A', long = "all-namespaces")]
    pub all_namespaces: bool,

    /// Overrides the default resource to load when the application launches
    #[arg(short = 'c', long = "command", value_name = "RESOURCE")]
    pub command: Option<String>,

    /// Sets readOnly mode by overriding readOnly configuration setting
    #[arg(long)]
    pub readonly: bool,

    /// Sets write mode by overriding the readOnly configuration setting
    #[arg(long)]
    pub write: bool,

    /// Sets a path to a dir for screen dumps
    #[arg(long = "screen-dump-dir", value_name = "PATH")]
    pub screen_dump_dir: Option<String>,

    /// Path to the kubeconfig file to use for CLI requests
    #[arg(long)]
    pub kubeconfig: Option<String>,

    /// The length of time to wait before giving up on a single server request
    #[arg(long = "request-timeout", value_name = "DURATION")]
    pub request_timeout: Option<String>,

    /// The name of the kubeconfig context to use
    #[arg(long)]
    pub context: Option<String>,

    /// The name of the kubeconfig cluster to use
    #[arg(long)]
    pub cluster: Option<String>,

    /// The name of the kubeconfig user to use
    #[arg(long)]
    pub user: Option<String>,

    /// If present, the namespace scope for this CLI request
    #[arg(short = 'n', long)]
    pub namespace: Option<String>,

    /// Username to impersonate for the operation
    #[arg(long = "as", value_name = "USER")]
    pub impersonate: Option<String>,

    /// Group to impersonate for the operation
    #[arg(long = "as-group", value_name = "GROUP")]
    pub impersonate_group: Vec<String>,

    /// If true, the server's caCertFile will not be checked for validity
    #[arg(long = "insecure-skip-tls-verify")]
    pub insecure_skip_tls_verify: bool,

    /// Path to a cert file for the certificate authority
    #[arg(long = "certificate-authority", value_name = "PATH")]
    pub certificate_authority: Option<String>,

    /// Path to a client key file for TLS
    #[arg(long = "client-key", value_name = "PATH")]
    pub client_key: Option<String>,

    /// Path to a client certificate file for TLS
    #[arg(long = "client-certificate", value_name = "PATH")]
    pub client_certificate: Option<String>,

    /// Bearer token for authentication to the API server
    #[arg(long)]
    pub token: Option<String>,

    /// Run against built-in demo data instead of a cluster
    /// (kube-oxide extra; k9s has no equivalent)
    #[arg(long)]
    pub demo: bool,

    #[command(subcommand)]
    pub subcommand: Option<Sub>,
}

#[derive(Subcommand, Debug, Clone)]
pub enum Sub {
    /// Print version information
    Version,
    /// Print runtime info (config, log and data locations)
    Info,
    /// Generate shell completions
    Completion {
        /// Shell: bash, zsh, fish, powershell, elvish
        shell: String,
    },
}
