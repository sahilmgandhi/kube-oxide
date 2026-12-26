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
    for raw in names {
        let (index_name, name) = match raw.split_once('/') {
            Some((idx, n)) => (Some(idx.to_string()), n.to_string()),
            None => (None, raw.clone()),
        };
        if !valid_name(&name)
            || index_name.as_deref().is_some_and(|i| !valid_name(i))
            || !root.join(format!("receipts/{name}.yaml")).exists()
        {
            bail!("error: plugin \"{name}\" is not installed");
        }
        let receipt = krew_receipt(root, &name);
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
        if let (Some(installed), Some(latest)) = (&installed_version, &latest_version)
            && installed == latest
        {
            eprintln!("Skipping plugin {name}, it is already at the latest version ({latest}).");
            continue;
        }
        let mut upgrade_opts = opts.clone();
        upgrade_opts.rest = vec!["install".into(), raw];
        Box::pin(cmd_krew(&upgrade_opts)).await?;
    }
    Ok(())
}
