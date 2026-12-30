// SPDX-License-Identifier: Apache-2.0
//! Krew CLI commands (`krew-oxide` dispatch, #33): index/
//! search/install/upgrade/... implementations. Shared flag
//! parsing and helpers come from `crate::kubectl` (the
//! shared `GlobalOpts` surface); entry point and dispatch
//! live in `crate::krew::run`.

pub(crate) use crate::kubectl::*;

mod subcommands;
pub(crate) use subcommands::*;

use std::io::IsTerminal;

/// Subcommands, shared by man/completion generation
/// (`src/manpages.rs`).
pub(crate) const KREW_COMMANDS: &[&str] = &[
    "index",
    "update",
    "search",
    "info",
    "list",
    "install",
    "uninstall",
    "upgrade",
    "version",
];

pub(crate) fn collect_glob(
    dir: &std::path::Path,
    pattern: &str,
    out: &mut Vec<std::path::PathBuf>,
) {
    // normalize leading ./ and repeated slashes (#157)
    let normalized: String = pattern
        .split('/')
        .filter(|s| !s.is_empty() && *s != ".")
        .collect::<Vec<_>>()
        .join("/");
    let parts: Vec<&str> = normalized.split('/').collect();
    fn walk(
        dir: &std::path::Path,
        parts: &[&str],
        out: &mut Vec<std::path::PathBuf>,
        visited: &mut usize,
    ) {
        // Bound the walk: a hostile pattern (`*/*/*/...`) over a
        // branching archive must not explode matches, recursion,
        // or directory scanning.
        if parts.is_empty() || parts.len() > 32 || out.len() >= 100_000 || *visited >= 1_000_000 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            *visited += 1;
            if out.len() >= 100_000 || *visited >= 1_000_000 {
                return;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if glob_match(parts[0], &name) {
                if parts.len() == 1 {
                    out.push(entry.path());
                } else if entry
                    .file_type()
                    .map(|t| t.is_dir() && !t.is_symlink())
                    .unwrap_or(false)
                {
                    walk(&entry.path(), &parts[1..], out, visited);
                }
            }
        }
    }
    walk(dir, &parts, out, &mut 0);
}

pub(crate) fn glob_match(pattern: &str, text: &str) -> bool {
    // DP is pattern x text; cap both so a hostile manifest
    // pattern cannot force a huge allocation or scan.
    if pattern.len() > 1024 || text.len() > 4096 {
        return false;
    }
    // `*` matches any run, `?` one char; multiple stars allowed
    // (e.g. `*_linux_*` in files: mappings). Two-row DP, so a
    // hostile pattern cannot backtrack exponentially and each
    // call allocates O(text), not O(pattern x text).
    let (pattern, text) = (pattern.as_bytes(), text.as_bytes());
    let mut prev = vec![false; text.len() + 1];
    let mut cur = vec![false; text.len() + 1];
    prev[0] = true;
    for i in 1..=pattern.len() {
        cur[0] = pattern[i - 1] == b'*' && prev[0];
        for j in 1..=text.len() {
            cur[j] = match pattern[i - 1] {
                b'*' => prev[j] || cur[j - 1],
                b'?' => prev[j - 1],
                c => c == text[j - 1] && prev[j - 1],
            };
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[text.len()]
}

pub(crate) fn krew_root() -> std::path::PathBuf {
    // Empty KREW_ROOT is ignored rather than making the root the
    // cwd itself (uninstall would delete ./store/<name>).
    if let Ok(root) = std::env::var("KREW_ROOT")
        && !root.is_empty()
    {
        return std::path::PathBuf::from(root);
    }
    // No absolute HOME: never fall back to a cwd-relative
    // `.krew` an untrusted checkout could plant an index in.
    // An impossible path makes reads miss and writes fail.
    match crate::util::home_dir() {
        Some(home) => home.join(".krew"),
        None => std::path::PathBuf::from("/nonexistent/.krew"),
    }
}

/// Positional arity per krew subcommand. Extra positionals used
/// to be silently ignored (`krew search a b` searched only `a`,
/// `krew list extra` listed anyway), hiding typos.
pub(crate) fn validate_krew_positionals(sub: &str, args: &[String]) -> Result<()> {
    let (min, max, usage): (usize, usize, &str) = match sub {
        "index" => match args.first().map(|s| s.as_str()) {
            // args[0] is the nested subcommand itself.
            Some("list") => (1, 1, "krew index list"),
            Some("add") => (3, 3, "krew index add NAME URL"),
            Some("remove") => (2, 2, "krew index remove NAME"),
            _ => return Ok(()), // handler reports the bad subcommand
        },
        "update" | "list" | "version" => (0, 0, ""),
        "search" => (0, usize::MAX, "krew search [KEYWORD...]"),
        "info" => (1, 1, "krew info PLUGIN"),
        "install" => (1, usize::MAX, "krew install PLUGIN..."),
        "uninstall" => (1, usize::MAX, "krew uninstall PLUGIN..."),
        "upgrade" => (0, usize::MAX, "krew upgrade [PLUGIN...]"),
        _ => return Ok(()),
    };
    // `krew install` reads plugin names from stdin when it is not a
    // terminal and no plugins were given (#159).
    let stdin_piped = !std::io::stdin().is_terminal();
    if sub == "install" && stdin_piped && args.is_empty() {
        return Ok(());
    }
    if args.len() < min {
        bail!("error: usage: {usage}");
    }
    if args.len() > max {
        bail!(
            "error: unexpected argument \"{}\" for krew {sub}",
            args[max]
        );
    }
    Ok(())
}

pub(crate) async fn cmd_krew(opts: &GlobalOpts) -> Result<()> {
    let sub = opts.rest.first().cloned().unwrap_or_default();
    let args: Vec<String> = positionals(&opts.rest[1.min(opts.rest.len())..]);
    // `install --manifest=FILE` has no plugin positional (#125).
    let manifest_install = sub == "install"
        && opts
            .rest
            .iter()
            .any(|a| a == "--manifest" || a.starts_with("--manifest="));
    if !manifest_install {
        validate_krew_positionals(&sub, &args)?;
    }
    let root = krew_root();
    let index_dir = root.join("index/default");
    match sub.as_str() {
        "index" => krew_cmd_index(opts, &args, &root, &index_dir).await,
        "update" => krew_cmd_update(opts, &args, &root, &index_dir).await,
        "search" => krew_cmd_search(opts, &args, &root, &index_dir).await,
        "info" => krew_cmd_info(opts, &args, &root, &index_dir).await,
        "list" => {
            let installed = krew_installed(&root);
            let stdout_tty = std::io::stdout().is_terminal();
            let mut rows = Vec::new();
            for name in installed {
                let receipt = krew_receipt(&root, &name);
                let plugin_name = name.clone();
                let display_name = receipt
                    .as_ref()
                    .and_then(|r| r.source_index().map(|idx| format!("{idx}/{plugin_name}")))
                    .unwrap_or(plugin_name);
                let version = receipt
                    .as_ref()
                    .map(|r| r.version().to_string())
                    .unwrap_or_default();
                rows.push(vec![display_name, version]);
            }
            if stdout_tty {
                // Sort rows by display name (already from installed which is sorted)
                rows.sort_by(|a, b| a[0].cmp(&b[0]));
                print_table(&["PLUGIN".into(), "VERSION".into()], &rows, false);
            } else {
                // Emit bare one-per-line plugin names (upstream krew list scripting contract)
                for row in &rows {
                    println!("{}", row[0]);
                }
            }
            Ok(())
        }
        "install" => krew_cmd_install(opts, &args, &root, &index_dir).await,
        "uninstall" => {
            if args.is_empty() {
                bail!("error: usage: krew uninstall <plugin>...");
            }
            // Validate all before removing any.
            for name in &args {
                if !valid_name(name) {
                    bail!("error: invalid plugin name");
                }
                if !root.join(format!("receipts/{name}.yaml")).exists() {
                    bail!("error: plugin \"{name}\" is not installed");
                }
            }
            for name in &args {
                // A symlinked store must not turn uninstall into
                // deleting the link target's contents.
                let store = root.join(format!("store/{name}"));
                if let Ok(meta) = std::fs::symlink_metadata(&store)
                    && meta.file_type().is_symlink()
                {
                    std::fs::remove_file(&store)?;
                } else if store.exists() {
                    std::fs::remove_dir_all(&store)?;
                }
                for os in ["linux", "windows"] {
                    let _ =
                        std::fs::remove_file(root.join("bin").join(plugin_name_to_bin(name, os)));
                }
                std::fs::remove_file(root.join(format!("receipts/{name}.yaml")))?;
                eprintln!("Uninstalled plugin: {name}");
            }
            Ok(())
        }
        "upgrade" => krew_cmd_upgrade(opts, &args, &root, &index_dir).await,
        "version" => {
            println!("OPTION            VALUE");
            println!("GitTag            v{}", env!("CARGO_PKG_VERSION"));
            println!("GitCommit         ");
            let default_index_uri = std::env::var("KREW_DEFAULT_INDEX_URI").unwrap_or_else(|_| {
                "https://github.com/kubernetes-sigs/krew-index.git".to_string()
            });
            println!("IndexURI          {}", default_index_uri);
            let (os, arch) = krew_os_arch();
            println!("DetectedPlatform  {os}/{arch}");
            println!("BasePath          {}", root.display());
            println!("IndexPath         {}", index_dir.display());
            println!("InstallPath       {}", root.join("store").display());
            println!("BinPath           {}", root.join("bin").display());
            Ok(())
        }
        _ => bail!(
            "error: krew subcommands: index, update, search, info, list, install, uninstall, upgrade, version"
        ),
    }
}

/// Read an installed plugin's receipt, typed (#85).
pub(crate) fn krew_receipt(
    root: &std::path::Path,
    name: &str,
) -> Option<crate::types::KrewReceipt> {
    let text =
        read_text_capped_local(&root.join(format!("receipts/{name}.yaml")), 4 * 1024 * 1024)?;
    crate::yaml::from_str(&text).ok()
}

pub(crate) fn krew_plugin_in_index(
    root: &std::path::Path,
    index: Option<&str>,
    name: &str,
) -> Option<crate::types::KrewPlugin> {
    if !valid_name(name) {
        return None;
    }
    if let Some(index) = index {
        if !valid_name(index) {
            return None;
        }
        let path = root.join(format!("index/{index}/plugins/{name}.yaml"));
        let text = read_text_capped_local(&path, 4 * 1024 * 1024)?;
        return crate::types::from_yaml_lenient(&text).ok();
    }
    krew_one_plugin(root, name)
}

pub(crate) fn krew_one_plugin(
    root: &std::path::Path,
    name: &str,
) -> Option<crate::types::KrewPlugin> {
    if !valid_name(name) {
        return None;
    }
    let mut dirs: Vec<std::path::PathBuf> = std::fs::read_dir(root.join("index"))
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs.sort_by_key(|p| p.file_name().map(|n| n != "default").unwrap_or(true));
    for dir in dirs {
        let path = dir.join(format!("plugins/{name}.yaml"));
        if let Some(text) = read_text_capped_local(&path, 4 * 1024 * 1024)
            && let Ok(plugin) = crate::types::from_yaml_lenient(&text)
        {
            return Some(plugin);
        }
    }
    None
}

pub(crate) fn krew_all_plugins(
    root: &std::path::Path,
) -> std::collections::BTreeMap<(String, String), crate::types::KrewPlugin> {
    let mut out = std::collections::BTreeMap::new();
    if let Ok(entries) = std::fs::read_dir(root.join("index")) {
        let mut dirs: Vec<std::path::PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        // default index first so it wins name collisions
        dirs.sort_by_key(|p| p.file_name().map(|n| n != "default").unwrap_or(true));
        for dir in dirs {
            let index_name = dir
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            if let Ok(plugins) = krew_plugins(&dir) {
                for (name, manifest) in plugins {
                    out.insert((index_name.clone(), name), manifest);
                }
            }
        }
    }
    out
}

pub(crate) fn krew_plugins(
    index_dir: &std::path::Path,
) -> Result<std::collections::BTreeMap<String, crate::types::KrewPlugin>> {
    let plugins_dir = index_dir.join("plugins");
    let entries = std::fs::read_dir(&plugins_dir)
        .map_err(|_| anyhow::anyhow!("error: plugin index not found; run `krew update` first"))?;
    let mut paths: Vec<std::path::PathBuf> = entries
        .flatten()
        .take(100_000)
        .map(|e| e.path())
        .filter(|p| p.extension().map(|e| e == "yaml").unwrap_or(false))
        .collect();
    paths.sort();
    // Parse manifests in parallel (444 files in the default
    // index; sequential YAML parse dominated `krew search`).
    // Sorted paths + in-order merge keep duplicate-name
    // resolution deterministic.
    let parse = |path: &std::path::Path| {
        let text = read_text_capped_local(path, 4 * 1024 * 1024)?;
        let plugin = crate::types::from_yaml_lenient::<crate::types::KrewPlugin>(&text).ok()?;
        let name = plugin.name().to_string();
        (!name.is_empty()).then_some((name, plugin))
    };
    let threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1)
        .min(8);
    let parsed: Vec<Option<(String, crate::types::KrewPlugin)>> =
        if threads <= 1 || paths.len() < 32 {
            paths.iter().map(|p| parse(p)).collect()
        } else {
            let chunk = paths.len().div_ceil(threads);
            std::thread::scope(|scope| {
                let handles: Vec<_> = paths
                    .chunks(chunk)
                    .map(|chunk| {
                        scope.spawn(move || chunk.iter().map(|p| parse(p)).collect::<Vec<_>>())
                    })
                    .collect();
                handles
                    .into_iter()
                    .flat_map(|h| h.join().unwrap_or_default())
                    .collect()
            })
        };
    let mut out = std::collections::BTreeMap::new();
    for (name, plugin) in parsed.into_iter().flatten() {
        out.insert(name, plugin);
    }
    Ok(out)
}

pub(crate) fn krew_installed(root: &std::path::Path) -> Vec<String> {
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(root.join("receipts")) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            // Only well-formed plugin names: a stray receipt file
            // must not become a name later joined into store/bin
            // paths by upgrade/uninstall.
            if let Some(stripped) = name.strip_suffix(".yaml")
                && valid_name(stripped)
            {
                names.push(stripped.to_string());
            }
        }
    }
    names.sort();
    names
}

/// Label-selector match over the {os, arch} labels krew exposes,
/// honoring both matchLabels and matchExpressions (In/NotIn/Exists/
/// DoesNotExist). Unknown keys never match.
pub(crate) fn krew_platform_matches(
    platform: &crate::types::KrewPlatform,
    os: &str,
    arch: &str,
) -> bool {
    let label = |key: &str| match key {
        "os" => Some(os),
        "arch" => Some(arch),
        _ => None,
    };
    let Some(selector) = &platform.selector else {
        return true;
    };
    for (key, want) in &selector.match_labels {
        if label(key) != want.as_deref() {
            return false;
        }
    }
    for expr in &selector.match_expressions {
        let key = expr.key.as_deref().unwrap_or("");
        let op = expr.operator.as_deref().unwrap_or("");
        let values: Vec<&str> = expr.values.iter().map(String::as_str).collect();
        let ok = match op {
            "In" => label(key).map(|v| values.contains(&v)).unwrap_or(false),
            // Kubernetes selector semantics: NotIn matches when
            // the key is absent.
            "NotIn" => label(key).map(|v| !values.contains(&v)).unwrap_or(true),
            "Exists" => label(key).is_some(),
            "DoesNotExist" => label(key).is_none(),
            _ => false,
        };
        if !ok {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue68_match_expressions() {
        let platform = |v: Value| serde_json::from_value::<crate::types::KrewPlatform>(v).unwrap();
        let linux_only = platform(json!({"selector": {"matchExpressions": [
            {"key": "os", "operator": "In", "values": ["linux"]}]}}));
        assert!(krew_platform_matches(&linux_only, "linux", "amd64"));
        assert!(!krew_platform_matches(&linux_only, "darwin", "arm64"));
        let not_windows = platform(json!({"selector": {"matchExpressions": [
            {"key": "os", "operator": "NotIn", "values": ["windows"]},
            {"key": "arch", "operator": "In", "values": ["arm64", "amd64"]}]}}));
        assert!(krew_platform_matches(&not_windows, "darwin", "arm64"));
        let labels =
            platform(json!({"selector": {"matchLabels": {"os": "darwin", "arch": "arm64"}}}));
        assert!(krew_platform_matches(&labels, "darwin", "arm64"));
        assert!(!krew_platform_matches(&labels, "linux", "arm64"));
        assert!(krew_platform_matches(
            &platform(json!({})),
            "linux",
            "amd64"
        ));
        assert!(glob_match("*_linux_*", "tool_linux_amd64"));
        assert!(!glob_match(&"*".repeat(5000), "tool"));
        assert!(glob_match("", ""));
        assert!(glob_match("***", "anything"));
        assert!(glob_match("a?c", "abc"));
        assert!(!glob_match("a?c", "ac"));
        assert!(!glob_match("*a*b*", "ba"));
        assert!(glob_match("*a*b*", "xaybz"));
    }

    #[test]
    fn extra_positionals_rejected() {
        let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(validate_krew_positionals("search", &args(&["a", "b"])).is_ok());
        assert!(validate_krew_positionals("search", &args(&["a"])).is_ok());
        assert!(validate_krew_positionals("list", &args(&["x"])).is_err());
        assert!(validate_krew_positionals("version", &args(&["x"])).is_err());
        assert!(validate_krew_positionals("update", &args(&["x"])).is_err());
        assert!(validate_krew_positionals("info", &args(&[])).is_err());
        assert!(validate_krew_positionals("info", &args(&["a", "b"])).is_err());
        assert!(validate_krew_positionals("install", &args(&["a", "b"])).is_ok());
        assert!(validate_krew_positionals("index", &args(&["list", "x"])).is_err());
        assert!(validate_krew_positionals("index", &args(&["add", "n"])).is_err());
        assert!(validate_krew_positionals("index", &args(&["add", "n", "u"])).is_ok());
        assert!(validate_krew_positionals("index", &args(&["remove", "n", "x"])).is_err());
    }
}
