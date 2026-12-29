// SPDX-License-Identifier: Apache-2.0
//! Kubernetes client: a thin generic layer over kube-rs raw requests.
//!
//! Everything is dynamic JSON (`serde_json::Value`) keyed by GVR, which is
//! what makes CRDs and new API groups work without codegen. Auth, TLS,
//! exec credential plugins and cloud auth come from kube-rs config loading.

use anyhow::{Context, Result, anyhow};
use http::{Method, Request};
use kube::config::{KubeConfigOptions, Kubeconfig};
use kube::{Client, Config};
use serde_json::Value;

use crate::cli::Cli;
use crate::resource::{Gvr, encode_segment};
use crate::types::{
    ApiGroupDiscoveryList, ApiGroupList, ApiResourceList, DiscoveryCacheEntry, DiscoveryCacheFile,
    ExecCredential, ListResponse, NodeMetrics, PodMetrics, TableDoc, VersionInfo,
};
mod auth;
pub(crate) use auth::*;
mod connect;
mod discovery;
mod discovery_methods;
mod list;
#[cfg(test)]
pub(crate) use list::{MAX_WATCH_ITEMS, apply_watch_event, watch_key};
mod logs_exec;
pub(crate) use discovery::*;
mod discovery_cache;
pub(crate) use discovery_cache::*;
#[cfg(test)]
mod table_discovery_tests;
mod util;
pub(crate) use util::*;
#[cfg(test)]
mod auth_tests;
mod resize;
#[cfg(test)]
mod tests;
pub(crate) use resize::*;

/// Consistent User-Agent for audit-log attribution across all tools.
pub(crate) fn user_agent() -> String {
    format!(
        "kube-oxide/{} ({}/{})",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    )
}

/// Put the User-Agent on the kube config so kube-rs adds it
/// to every request through its service stack — including
/// websocket upgrade requests for exec/attach/port-forward,
/// which are built inside kube-rs and cannot take a manual
/// per-request header (#37). Manual headers would duplicate
/// (the layer extends), so this is the only place it is set.
fn set_user_agent_header(config: &mut Config) {
    config
        .headers
        .retain(|(name, _)| name != http::header::USER_AGENT);
    if let Ok(value) = http::HeaderValue::from_str(&user_agent()) {
        config.headers.push((http::header::USER_AGENT, value));
    }
}

/// Accept header for server-side table printing (`meta.k8s.io/v1`
/// Table, #54): the apiserver renders READY/STATUS/AGE/... itself,
/// so plain `get` downloads a fraction of the full object list.
/// Trailing `application/json` lets servers without Table support
/// answer with the plain list instead of 406.
pub(crate) const TABLE_ACCEPT: &str = "application/json;as=Table;v=v1;g=meta.k8s.io,\
    application/json;as=Table;v=v1beta1;g=meta.k8s.io,application/json";

/// Accept header for aggregated discovery (KEP-3352): every group in
/// one `/apis` response instead of a round trip per group (#54).
/// Trailing `application/json` lets older servers answer with the
/// legacy APIGroupList, which we detect and fall back from.
pub(crate) const AGGREGATED_DISCOVERY_ACCEPT: &str = "application/json;g=apidiscovery.k8s.io;v=v2;as=APIGroupDiscoveryList,\
     application/json;g=apidiscovery.k8s.io;v=v2beta1;as=APIGroupDiscoveryList,\
     application/json";

/// How long a disk-cached discovery document stays fresh, matching
/// kubectl's cached-discovery TTL.
const DISCOVERY_CACHE_TTL_SECS: u64 = 600;

/// Largest single watch event accepted. A watch event is one
/// object; anything past this is a broken/hostile server, and
/// buffering it unbounded (the old `lines()` behavior) is an OOM
/// waiting for a newline that may never come. Exceeding it ends
/// the watch with an error, and callers relist.
pub(crate) const MAX_WATCH_EVENT_BYTES: usize = 16 * 1024 * 1024;
/// Largest non-streaming API response buffered whole. kube-rs
/// `Client::request`/`request_text` collect the body with no
/// bound, so a broken/hostile apiserver (or proxy) could OOM
/// the client with one list/OpenAPI response. 128 MiB covers
/// a 1000-item list page and /openapi/v2 on large clusters;
/// past it the request errors instead of buffering more.
/// Streaming paths (watch/logs) keep their per-line caps and
/// only cap the error body (see MAX_API_ERROR_BYTES).
pub(crate) const MAX_API_RESPONSE_BYTES: usize = 128 * 1024 * 1024;
/// Largest API error body read before giving up on parsing a
/// metav1.Status out of it (kube-rs collects it unbounded).
pub(crate) const MAX_API_ERROR_BYTES: usize = 1024 * 1024;
/// Largest single log line kept for the TUI/agent surfaces
/// (matches the caps those surfaces already applied after the
/// fact; now enforced before the line is buffered whole).
pub(crate) const MAX_LOG_LINE_BYTES: usize = 64 * 1024;
/// Largest single log line kept for CLI `logs`/`stern` output:
/// generous for structured JSON logs, still bounded.
pub const MAX_CLI_LOG_LINE_BYTES: usize = 1024 * 1024;

/// What to do when a line exceeds its cap: watch events are
/// machine-read, so an oversized one is an error (relist);
/// log lines are human-read, so truncate and keep following.
#[derive(Clone, Copy, PartialEq)]
enum LineCap {
    Error,
    Truncate,
}

/// Split a byte stream into lines, never buffering more than
/// `max + one read chunk` for a single line. Replaces
/// `AsyncBufReadExt::lines()`, which accumulates until newline
/// with no bound. Invalid UTF-8 is lossy-decoded (log output);
/// for watch JSON that surfaces as a parse failure / relist,
/// same as the old UTF-8 error ending the stream.
struct CappedLinesState<R> {
    reader: R,
    /// Bytes of the current line not yet emitted (<= max + chunk).
    buf: Vec<u8>,
    /// `buf[..scanned]` is known to contain no newline, so a
    /// long line is not rescanned from the start per chunk.
    scanned: usize,
    /// Discarding the rest of an over-cap (truncated) line.
    discarding: bool,
    done: bool,
    max: usize,
    cap: LineCap,
}

fn capped_lines_emit(bytes: &[u8], truncated: bool, max: usize) -> String {
    const MARKER: &str = "…[truncated]";
    let mut line = String::from_utf8_lossy(bytes).into_owned();
    if line.ends_with('\r') {
        line.pop();
    }
    if truncated {
        // Keep the whole emitted line within the cap so
        // downstream per-line caps don't cut the marker off.
        while line.len() + MARKER.len() > max {
            line.pop();
        }
        line.push_str(MARKER);
    }
    line
}

async fn capped_lines_next<R>(
    mut st: CappedLinesState<R>,
) -> Option<(std::io::Result<String>, CappedLinesState<R>)>
where
    R: futures::io::AsyncRead + Unpin,
{
    use futures::io::AsyncReadExt;
    loop {
        if st.done {
            return None;
        }
        if let Some(pos) = st.buf[st.scanned..].iter().position(|b| *b == b'\n') {
            let end = st.scanned + pos;
            let line: Vec<u8> = st.buf.drain(..=end).collect();
            st.scanned = 0;
            if st.discarding {
                st.discarding = false;
                continue;
            }
            let line = &line[..line.len() - 1];
            if line.len() > st.max {
                match st.cap {
                    LineCap::Error => {
                        st.done = true;
                        return Some((
                            Err(std::io::Error::new(
                                std::io::ErrorKind::InvalidData,
                                format!("line exceeds {} byte cap; aborting stream", st.max),
                            )),
                            st,
                        ));
                    }
                    LineCap::Truncate => {
                        return Some((Ok(capped_lines_emit(&line[..st.max], true, st.max)), st));
                    }
                }
            }
            return Some((Ok(capped_lines_emit(line, false, st.max)), st));
        }
        st.scanned = st.buf.len();
        if st.discarding {
            // No newline in this chunk either; drop it whole.
            st.buf.clear();
            st.scanned = 0;
        } else if st.buf.len() > st.max {
            match st.cap {
                LineCap::Error => {
                    st.done = true;
                    return Some((
                        Err(std::io::Error::new(
                            std::io::ErrorKind::InvalidData,
                            format!("line exceeds {} byte cap; aborting stream", st.max),
                        )),
                        st,
                    ));
                }
                LineCap::Truncate => {
                    let head: Vec<u8> = st.buf.drain(..st.max).collect();
                    st.buf.clear();
                    st.scanned = 0;
                    st.discarding = true;
                    return Some((Ok(capped_lines_emit(&head, true, st.max)), st));
                }
            }
        }
        let mut chunk = [0u8; 8192];
        match st.reader.read(&mut chunk).await {
            Ok(0) => {
                st.done = true;
                if st.discarding || st.buf.is_empty() {
                    return None;
                }
                let line = std::mem::take(&mut st.buf);
                return Some((Ok(capped_lines_emit(&line, false, st.max)), st));
            }
            Ok(n) => st.buf.extend_from_slice(&chunk[..n]),
            Err(e) => {
                st.done = true;
                return Some((Err(e), st));
            }
        }
    }
}

fn capped_lines<R>(
    reader: R,
    max: usize,
    cap: LineCap,
) -> impl futures::Stream<Item = std::io::Result<String>> + Send + Unpin + 'static
where
    R: futures::io::AsyncRead + Send + Unpin + 'static,
{
    let state = CappedLinesState {
        reader,
        buf: Vec::new(),
        scanned: 0,
        discarding: false,
        done: false,
        max,
        cap,
    };
    // Boxed so the stream is Unpin for `StreamExt::next` callers.
    Box::pin(futures::stream::unfold(state, capped_lines_next))
}

/// Oldest stale entry served when a refetch fails. Beyond this a
/// (possibly planted or long-obsolete) mapping of names to GVRs
/// is not trusted over an honest connection error.
const DISCOVERY_CACHE_MAX_STALE_SECS: u64 = 24 * 60 * 60;

#[derive(Clone, Debug, PartialEq)]
pub struct TableColumn {
    pub name: String,
    /// 0 = always shown; >0 = wide-only (`-o wide`).
    pub priority: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableRow {
    pub cells: Vec<String>,
    /// From the row's PartialObjectMetadata, when the server sent it.
    pub name: String,
    pub namespace: String,
    pub labels: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct TableData {
    pub columns: Vec<TableColumn>,
    pub rows: Vec<TableRow>,
}

/// Result of a table request: the server-rendered Table, or the
/// plain JSON objects when the server ignored/rejected `as=Table`
/// (fallback rendering client-side, as before #54).
#[derive(Clone, Debug)]
pub enum TableResult {
    Table(TableData),
    Objects(Vec<Value>),
}

/// One discovered API resource, including non-listable create-only
/// resources (`bindings`, `tokenreviews`, ...) that
/// `kubectl api-resources` shows but list-based callers must skip.
#[derive(Clone, Debug, PartialEq)]
pub struct DiscoveredResource {
    pub gvr: Gvr,
    pub namespaced: bool,
    pub kind: String,
    pub shortnames: Vec<String>,
    pub verbs: Vec<String>,
    /// Discovery categories (`all`, ...) for
    /// `api-resources --categories` / wide CATEGORIES.
    pub categories: Vec<String>,
    /// Discovery singular name (`pod`), for
    /// `api-resources -o json|yaml`; may be empty.
    pub singular_name: String,
}

/// Current kube-rs client plus exec-credential refresh state
/// (#146). Shared by every `KubeClient` clone (TUI tasks, watch
/// reconnects, proxy connections) behind one async mutex, so
/// concurrent requests trigger exactly one plugin re-run and
/// then all proceed on the refreshed client.
pub(crate) struct ClientState {
    client: Client,
    refresh: Option<ExecRefresh>,
}

impl ClientState {
    pub(crate) fn new(client: Client, refresh: Option<ExecRefresh>) -> Self {
        Self { client, refresh }
    }

    /// The client for a new request/connection, refreshing the
    /// exec credential first when it is expired or within the
    /// refresh margin. The lock is held across the plugin run
    /// (on a blocking thread) so racing callers queue instead
    /// of each spawning the plugin. A failed refresh keeps the
    /// old client/expiry and errors this request; the next
    /// request retries. Already-open streams keep the client
    /// they started with — credentials cannot change mid-stream,
    /// matching client-go; their reconnects come back here.
    pub(crate) async fn current_client(&mut self) -> Result<Client> {
        if self
            .refresh
            .as_ref()
            .is_some_and(|r| r.due(crate::resource::now_unix()))
        {
            let refresh = self.refresh.clone().expect("checked above");
            let (client, refresh) = tokio::task::spawn_blocking(move || refresh.rebuild())
                .await
                .map_err(|e| anyhow!("exec credential refresh task failed: {e}"))??;
            self.client = client;
            self.refresh = refresh;
        }
        Ok(self.client.clone())
    }
}

type DiscoveryMemCache =
    std::sync::Arc<std::sync::Mutex<Option<(std::time::Instant, Vec<DiscoveredResource>)>>>;

#[derive(Clone)]
pub struct KubeClient {
    state: std::sync::Arc<tokio::sync::Mutex<ClientState>>,
    pub context_name: String,
    pub cluster_url: String,
    /// Kubeconfig identity for plugin vars (#155).
    pub cluster_name: String,
    pub user_name: String,
    pub groups: Vec<String>,
    pub kubeconfig_path: String,
    pub default_namespace: String,
    /// `--cache-dir` override for the discovery cache (#126).
    cache_dir: Option<String>,
    discovery_cache_context: String,
    /// In-memory discovery cache (audit 1.3): def_for_object
    /// ran full discovery per CRD manifest. 60s TTL; a kind
    /// miss forces one fresh fetch (newly installed CRD).
    discovery_mem: DiscoveryMemCache,
}

impl KubeClient {
    /// Client for a new request, with exec-credential refresh
    /// applied first when due (#146). Every API entry point
    /// goes through here; never cache the returned client
    /// across requests in long-lived code.
    pub(crate) async fn current_client(&self) -> Result<Client> {
        self.state.lock().await.current_client().await
    }
}

pub struct ContextInfo {
    pub name: String,
    pub cluster: String,
    pub user: String,
    pub groups: Vec<String>,
    pub namespace: String,
    pub current: bool,
}
