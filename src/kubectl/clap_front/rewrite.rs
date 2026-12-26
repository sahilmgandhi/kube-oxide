use super::*;

/// pflag spellings clap cannot model, rewritten before parsing.
/// Only tokens before the `--` terminator are touched.
pub(super) fn rewrite_args(command: &str, args: &[String]) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "--" {
            out.extend_from_slice(&args[i..]);
            break;
        }
        // exec: attached `-nVALUE` is the namespace global,
        // like every other kubectl command (#105).
        // conform/validate single-dash long flags, and `-output`.
        if let Some(rest) = arg.strip_prefix('-')
            && !rest.starts_with('-')
        {
            let (name, eq) = match rest.split_once('=') {
                Some((n, v)) => (n, Some(v)),
                None => (rest, None),
            };
            let single_dash_long = name == "output"
                || (matches!(command, "conform" | "validate")
                    && matches!(
                        name,
                        "live"
                            | "summary"
                            | "strict"
                            | "ignore-missing-schemas"
                            | "kubernetes-version"
                    ));
            if single_dash_long {
                out.push(match eq {
                    Some(v) => format!("--{name}={v}"),
                    None => format!("--{name}"),
                });
                i += 1;
                continue;
            }
        }
        // Optional-value flags, space form: only a recognized
        // value is consumed, anything else stays positional.
        let optional: Option<(&str, &[&str])> = match arg.as_str() {
            "--color" => Some(("--color", &["always", "never", "auto"])),
            "--dry-run" => Some(("--dry-run", &["client", "server", "none", "true", "false"])),
            "--cascade" if command == "delete" => {
                Some(("--cascade", &["background", "foreground", "orphan"]))
            }
            _ => None,
        };
        if let Some((flag, values)) = optional {
            match args.get(i + 1) {
                Some(v) if values.contains(&v.as_str()) => {
                    out.push(format!("{flag}={v}"));
                    i += 2;
                }
                _ if flag == "--cascade" => {
                    out.push("--cascade=background".into());
                    i += 1;
                }
                _ => {
                    out.push(arg.clone());
                    i += 1;
                }
            }
            continue;
        }
        out.push(arg.clone());
        i += 1;
    }
    // helm `-s FILE template ...`: -s before the template
    // subcommand is --show-only, not --server. Move leading -s
    // occurrences to just after `template`, spelled --show-only.
    if command == "helm"
        && let Some(kept) = rewrite_args_helm_show_only(&out)
    {
        return Ok(kept);
    }
    Ok(out)
}

pub(super) fn rewrite_args_helm_show_only(out: &[String]) -> Option<Vec<String>> {
    const VALUE_GLOBALS: &[&str] = &[
        "-n",
        "--namespace",
        "-o",
        "--output",
        "-l",
        "--selector",
        "--field-selector",
        "--sort-by",
        "--context",
        "--kube-context",
        "--kubeconfig",
        "--cluster",
        "--user",
        "--as",
        "--as-group",
        "--token",
        "--server",
        "--request-timeout",
        "--v",
        "-v",
        "--certificate-authority",
        "--client-certificate",
        "--client-key",
        "--as-uid",
        "--cache-dir",
        "--tls-server-name",
        "-f",
        "--filename",
        "--color",
        "--dry-run",
    ];
    let mut show_only: Vec<String> = Vec::new();
    let mut kept: Vec<String> = Vec::new();
    let mut idx = 0;
    let mut template_at = None;
    while idx < out.len() {
        let tok = &out[idx];
        if tok == "template" {
            template_at = Some(kept.len());
            kept.push(tok.clone());
            idx += 1;
            break;
        }
        if tok == "-s" {
            if let Some(v) = out.get(idx + 1) {
                show_only.push(format!("--show-only={v}"));
                idx += 2;
                continue;
            }
            break;
        }
        if let Some(v) = tok.strip_prefix("-s").filter(|v| !v.is_empty()) {
            show_only.push(format!("--show-only={}", v.trim_prefix('=')));
            idx += 1;
            continue;
        }
        if !tok.starts_with('-') || tok == "-" {
            break;
        }
        let flag = tok.split('=').next().unwrap_or("");
        kept.push(tok.clone());
        idx += 1;
        if VALUE_GLOBALS.contains(&flag) && !tok.contains('=') && idx < out.len() {
            kept.push(out[idx].clone());
            idx += 1;
        }
    }
    if let Some(pos) = template_at
        && !show_only.is_empty()
    {
        kept.splice(pos + 1..pos + 1, show_only);
        kept.extend_from_slice(&out[idx..]);
        return Some(kept);
    }
    None
}

pub(super) fn context_string(err: &clap::Error, kind: ContextKind) -> Option<String> {
    err.context().find_map(|(k, v)| {
        if k == kind {
            match v {
                ContextValue::String(s) => Some(s.clone()),
                ContextValue::Strings(ss) => ss.first().cloned(),
                _ => None,
            }
        } else {
            None
        }
    })
}

/// Map a clap parse error to the established usage-error shape
/// (`error: unknown flag: --x for get`, exit 2 via the caller).
pub(super) fn map_error(
    err: clap::Error,
    command: &str,
    args: &[String],
    tree: &Command,
) -> anyhow::Error {
    let invalid_arg = context_string(&err, ContextKind::InvalidArg);
    // A value flag followed by another flag: pflag reports the
    // value flag as needing a value.
    if let Some(bad) = &invalid_arg
        && let Some(pos) = args.iter().position(|a| a == bad)
        && pos > 0
        && is_value_flag(tree, &args[pos - 1])
    {
        return anyhow::anyhow!("error: flag {} needs a value", args[pos - 1]);
    }
    match err.kind() {
        ErrorKind::UnknownArgument => {
            let bad = invalid_arg.unwrap_or_default();
            if bad.starts_with("--") {
                let name = bad.split('=').next().unwrap_or(&bad);
                anyhow::anyhow!("error: unknown flag: {name} for {command}")
            } else if bad.starts_with('-') && bad.len() > 1 {
                anyhow::anyhow!("error: unknown shorthand flag: {bad} for {command}")
            } else {
                anyhow::anyhow!("error: unknown flag: {bad} for {command}")
            }
        }
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => {
            // Missing value: value is empty, arg is
            // `--namespace <namespace>`. Invalid bool: value is
            // the bad spelling, arg is `--watch[=<watch>]`.
            let value = context_string(&err, ContextKind::InvalidValue).unwrap_or_default();
            let arg = invalid_arg.unwrap_or_default();
            let flag = arg.split(['[', ' ']).next().unwrap_or("").to_string();
            let flag = if flag.starts_with('-') {
                flag
            } else {
                format!("--{}", flag.replace('_', "-"))
            };
            if value.is_empty() {
                // Prefer the spelling the user typed (`-n`, `-c`).
                let typed = args
                    .last()
                    .filter(|t| t.starts_with('-') && is_value_flag(tree, t))
                    .cloned()
                    .unwrap_or(flag);
                anyhow::anyhow!("error: flag {typed} needs a value")
            } else {
                anyhow::anyhow!("error: invalid boolean value \"{value}\" for {flag}")
            }
        }
        ErrorKind::NoEquals | ErrorKind::WrongNumberOfValues | ErrorKind::TooFewValues => {
            let arg = invalid_arg.unwrap_or_default();
            let flag = arg.split_whitespace().next().unwrap_or("").to_string();
            if flag.starts_with('-') {
                anyhow::anyhow!("error: flag {flag} needs a value")
            } else {
                let first = err.to_string();
                anyhow::anyhow!(
                    "{}",
                    first.lines().next().unwrap_or("error: invalid argument")
                )
            }
        }
        _ => {
            let first = err.to_string();
            anyhow::anyhow!(
                "{}",
                first.lines().next().unwrap_or("error: invalid argument")
            )
        }
    }
}

/// Is `token` a known value-taking flag spelling in the tree?
pub(super) fn is_value_flag(tree: &Command, token: &str) -> bool {
    fn walk(cmd: &Command, token: &str) -> bool {
        for arg in cmd.get_arguments() {
            if matches!(arg.get_action(), ArgAction::SetTrue) {
                continue;
            }
            let is_bool = arg
                .get_num_args()
                .is_some_and(|r| r.min_values() == 0 && r.max_values() == 1)
                && arg.is_require_equals_set();
            if is_bool {
                continue;
            }
            if let Some(long) = arg.get_long()
                && token == format!("--{long}")
            {
                return true;
            }
            if let Some(short) = arg.get_short()
                && token == format!("-{short}")
            {
                return true;
            }
            for alias in arg.get_aliases().unwrap_or_default() {
                if token == format!("--{alias}") {
                    return true;
                }
            }
        }
        cmd.get_subcommands().any(|sub| walk(sub, token))
    }
    walk(tree, token)
}
