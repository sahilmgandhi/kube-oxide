// SPDX-License-Identifier: Apache-2.0
//! Man page and shell completion generation for all four tools.
//!
//! k9s-oxide has a real clap definition ([`crate::cli::Cli`]), so
//! its page/completions are exact. kubectl/helm/krew parse with
//! hand-rolled front ends, so their definitions here are built
//! from the same subcommand lists the runtime completion commands
//! use, plus a pointer to `--help` for flags. Checked-in output
//! lives in `man/` and `completions/`; regenerate with
//! `kube-oxide generate-man man` and
//! `kube-oxide generate-completions completions`.

use anyhow::{Context, Result};
use clap::{Command, CommandFactory};
use std::path::Path;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn tool_command(name: &'static str, about: &'static str, subs: &[&'static str]) -> Command {
    let mut cmd = Command::new(name)
        .version(VERSION)
        .about(about)
        .long_about(format!(
            "{about}\n\nRun `{name} --help` (or `{name} <command> --help`) for flags. \
             Full documentation: https://www.sahilmgandhi.com/kube-oxide/"
        ));
    for sub in subs {
        // clap adds its own `help` subcommand.
        if *sub != "help" {
            cmd = cmd.subcommand(Command::new(*sub));
        }
    }
    cmd
}

/// The four tool definitions, in install order.
pub(crate) fn commands() -> Vec<Command> {
    vec![
        crate::cli::Cli::command()
            .name("k9s-oxide")
            .bin_name("k9s-oxide"),
        tool_command(
            "kubectl-oxide",
            "kubectl port, plus stern/tree/capacity/ctx/ns/popeye/conform/kubecm",
            crate::kubectl::KUBECTL_COMMANDS,
        ),
        tool_command(
            "helm-oxide",
            "Helm port: template, install, upgrade, repos, OCI",
            crate::helm::cli::HELM_COMMANDS,
        ),
        tool_command(
            "krew-oxide",
            "Krew plugin manager port",
            crate::krew::cli::KREW_COMMANDS,
        ),
    ]
}

pub(crate) fn generate_man(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    for cmd in commands() {
        let name = cmd.get_name().to_string();
        let mut buf = Vec::new();
        clap_mangen::Man::new(cmd)
            .render(&mut buf)
            .with_context(|| format!("rendering {name}.1"))?;
        let path = dir.join(format!("{name}.1"));
        std::fs::write(&path, buf).with_context(|| format!("writing {}", path.display()))?;
        println!("{}", path.display());
    }
    Ok(())
}

pub(crate) fn generate_completions(dir: &Path) -> Result<()> {
    for (shell, subdir, prefix) in [
        (clap_complete::Shell::Bash, "bash", ""),
        (clap_complete::Shell::Zsh, "zsh", "_"),
        (clap_complete::Shell::Fish, "fish", ""),
    ] {
        let out = dir.join(subdir);
        std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
        for mut cmd in commands() {
            let name = cmd.get_name().to_string();
            let mut buf = Vec::new();
            clap_complete::generate(shell, &mut cmd, &name, &mut buf);
            let path = out.join(format!("{prefix}{name}"));
            std::fs::write(&path, buf).with_context(|| format!("writing {}", path.display()))?;
            println!("{}", path.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn four_tools_render_man_and_completions() {
        let cmds = commands();
        let names: Vec<_> = cmds.iter().map(|c| c.get_name().to_string()).collect();
        assert_eq!(
            names,
            ["k9s-oxide", "kubectl-oxide", "helm-oxide", "krew-oxide"]
        );
        for cmd in cmds {
            let name = cmd.get_name().to_string();
            let mut buf = Vec::new();
            clap_mangen::Man::new(cmd.clone()).render(&mut buf).unwrap();
            let man = String::from_utf8(buf).unwrap();
            assert!(man.contains(&name), "{name} man page missing name");
            assert!(man.contains(VERSION), "{name} man page missing version");
            let mut buf = Vec::new();
            clap_complete::generate(
                clap_complete::Shell::Bash,
                &mut cmd.clone(),
                &name,
                &mut buf,
            );
            assert!(!buf.is_empty(), "{name} bash completion empty");
        }
        // Subcommand lists stay wired to the runtime lists.
        let kubectl = &commands()[1];
        assert!(kubectl.find_subcommand("get").is_some());
        assert!(commands()[2].find_subcommand("template").is_some());
        assert!(commands()[3].find_subcommand("search").is_some());
    }
}
