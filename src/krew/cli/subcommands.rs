// SPDX-License-Identifier: Apache-2.0
//! krew index/update/search/info/install/upgrade (split from krew_cmd.rs, #87).

use super::*;
mod git_guard;
pub(crate) use git_guard::*;
mod index_cmds;
pub(crate) use index_cmds::*;
mod install;
pub(crate) use install::*;
#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod tests;

pub(crate) async fn krew_cmd_upgrade(
    opts: &GlobalOpts,
    args: &[String],
    root: &std::path::Path,
    _index_dir: &std::path::Path,
) -> Result<()> {
    let names = if args.is_empty() {
        krew_installed(root)
    } else {
        args.to_vec()
    };
    let upgrade_all = args.is_empty();
    let mut failures: Vec<(String, anyhow::Error)> = Vec::new();
    for raw in names {
        let (index_name, name) = match raw.split_once('/') {
            Some((idx, n)) => (Some(idx.to_string()), n.to_string()),
            None => (None, raw.clone()),
        };
        if !valid_name(&name)
            || index_name.as_deref().is_some_and(|i| !valid_name(i))
            || !root.join(format!("receipts/{name}.yaml")).exists()
        {
            if upgrade_all {
                eprintln!("error: plugin \"{name}\" is not installed");
                failures.push((raw.clone(), anyhow::anyhow!("plugin not installed")));
                continue;
            }
            bail!("error: plugin \"{name}\" is not installed");
        }
        let receipt = krew_receipt(root, &name);
        // #158: skip detached receipts.
        if receipt
            .as_ref()
            .and_then(|r| r.source_index())
            .is_some_and(|idx| idx == "detached")
        {
            eprintln!("Skipping plugin {name}, it is detached (installed from a local manifest).");
            continue;
        }
        let installed_version = receipt.as_ref().and_then(|r| r.spec.version.clone());
        // #74: no explicit index -> use receipt source index
        let index_name = index_name.or_else(|| {
            receipt
                .as_ref()
                .and_then(|r| r.source_index().map(str::to_string))
        });
        let raw = match &index_name {
            Some(idx) => format!("{idx}/{name}"),
            None => raw,
        };
        let latest_version =
            krew_plugin_in_index(root, index_name.as_deref(), &name).and_then(|m| m.spec.version);
        // #158: skip unless installed < latest (SemVer), no downgrades.
        let newer = match (&installed_version, &latest_version) {
            (Some(installed), Some(latest)) => semver_less(installed, latest),
            _ => true,
        };
        if !newer {
            eprintln!(
                "Skipping plugin {name}, it is already at the latest version ({latest_version:?})."
            );
            continue;
        }
        let mut upgrade_opts = opts.clone();
        upgrade_opts.rest = vec!["install".into(), raw];
        if upgrade_all {
            match Box::pin(cmd_krew(&upgrade_opts)).await {
                Ok(()) => {}
                Err(e) => {
                    eprintln!("error upgrading plugin {name}: {e}");
                    failures.push((name.clone(), e));
                }
            }
        } else {
            Box::pin(cmd_krew(&upgrade_opts)).await?;
        }
    }
    if !failures.is_empty() {
        bail!("error: failed to upgrade {} plugin(s)", failures.len());
    }
    Ok(())
}

fn semver_less(a: &str, b: &str) -> bool {
    fn parse(v: &str) -> (u64, u64, u64) {
        let t = v.trim().trim_start_matches('v');
        let mut parts = t.split('.');
        let p1 = parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .unwrap_or(0);
        let p2 = parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .unwrap_or(0);
        let p3 = parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .unwrap_or(0);
        (p1, p2, p3)
    }
    let (ma, mia, pa) = parse(a);
    let (mb, mib, pb) = parse(b);
    ma < mb || (ma == mb && mia < mib) || (ma == mb && mia == mib && pa < pb)
}
