// SPDX-License-Identifier: Apache-2.0
//! Plugin variable substitution tests (split from mutate.rs, #87).

use super::shell::{
    plugin_is_shell, plugin_shell_script_index, substitute_plugin_vars,
    substitute_plugin_vars_shell,
};

#[test]
fn substitution_is_single_pass() {
    let vars = [
        ("$NAMESPACE", "prod"),
        ("$NAME", "web"),
        ("$IMAGE", "$NAME/evil"),
        ("$FILTER", "$IMAGE"),
    ];
    assert_eq!(
        substitute_plugin_vars("$NAMESPACE/$NAME $IMAGE $FILTER $UNKNOWN", &vars),
        "prod/web $NAME/evil $IMAGE $UNKNOWN"
    );
}

#[test]
fn issue_155_negated_var_passes_through() {
    let vars = [("$NAME", "web"), ("$HOME", "/root")];
    assert_eq!(
        substitute_plugin_vars("echo $NAME $!HOME $!NAME", &vars),
        "echo web $HOME $NAME"
    );
    assert_eq!(
        substitute_plugin_vars_shell("echo $NAME $!HOME", &vars, true),
        "echo web $HOME"
    );
}

#[test]
fn shell_substitution_quotes_cluster_values() {
    // #110: a crafted image must not break out of the
    // plugin's `sh -c` string; normal refs pass through.
    let vars = [
        ("$IMAGE", "repo/app:1.2.3"),
        ("$NAME", "x; rm -rf / #"),
        ("$FILTER", "$(id)"),
        ("$NAMESPACE", "a'b"),
    ];
    assert_eq!(
        substitute_plugin_vars_shell("run $IMAGE $NAME $FILTER $NAMESPACE", &vars, true),
        "run repo/app:1.2.3 'x; rm -rf / #' '$(id)' 'a'\\''b'"
    );
    // Direct-exec args stay verbatim.
    assert_eq!(
        substitute_plugin_vars_shell("run $NAME", &vars, false),
        "run x; rm -rf / #"
    );
    assert!(plugin_is_shell("sh", &["-c".into(), "echo $IMAGE".into()]));
    assert!(plugin_is_shell("/bin/bash", &["-ec".into(), "echo".into()]));
    assert!(!plugin_is_shell("dive", &["$IMAGE".into()]));
    assert!(!plugin_is_shell("sh", &["script.sh".into()]));
}
#[test]
fn shell_substitution_quoted_contexts() {
    // #110 exact repro: single-quoting inside double
    // quotes is literal there, so `$(echo PWNED)` ran.
    // Values are now quoted for their actual context by
    // closing/reopening the surrounding quote.
    let vars = [("$IMAGE", "$(echo PWNED)")];
    let sub = |template: &str| substitute_plugin_vars_shell(template, &vars, true);
    assert_eq!(sub("echo \"$IMAGE\""), "echo \"\"'$(echo PWNED)'\"\"");
    assert_eq!(sub("echo '$IMAGE'"), "echo '''$(echo PWNED)'''");
    assert_eq!(
        sub("echo \"pre-$IMAGE-post\""),
        "echo \"pre-\"'$(echo PWNED)'\"-post\""
    );
    assert_eq!(sub("echo ${IMAGE}"), "echo '$(echo PWNED)'");
    assert_eq!(sub("echo \"${IMAGE}\""), "echo \"\"'$(echo PWNED)'\"\"");
    // Safe values render exactly as before in any context.
    let vars = [("$IMAGE", "repo/app:1.2.3")];
    let sub = |template: &str| substitute_plugin_vars_shell(template, &vars, true);
    assert_eq!(
        sub("echo \"$IMAGE\" '$IMAGE' $IMAGE"),
        "echo \"repo/app:1.2.3\" 'repo/app:1.2.3' repo/app:1.2.3"
    );
    // Comment: a newline in the value must not end the
    // comment and run the rest.
    let vars = [("$IMAGE", "x\necho PWNED")];
    assert_eq!(
        substitute_plugin_vars_shell("# $IMAGE\necho ok", &vars, true),
        "# x echo PWNED\necho ok"
    );
    // Heredoc body expands $() even inside quotes: the
    // value is printf-encoded, never literal. A delimiter
    // line in the value cannot end the heredoc early.
    let out = substitute_plugin_vars_shell(
        "cat <<EOF\n$IMAGE\nEOF",
        &[("$IMAGE", "$(echo PWNED)\nEOF\necho PWNED2")],
        true,
    );
    assert!(!out.contains("$(echo PWNED)"), "{out}");
    assert!(out.contains("command printf"), "{out}");
    // Quoted heredoc: literal value, delimiter line defused.
    let out = substitute_plugin_vars_shell(
        "cat <<'EOF'\n$IMAGE\nEOF",
        &[("$IMAGE", "x\nEOF\necho PWNED")],
        true,
    );
    assert_eq!(out, "cat <<'EOF'\nx\n EOF\necho PWNED\nEOF");
}

#[test]
fn shell_detection_sees_through_wrappers() {
    // #110: wrappers and remote-exec shapes hid the shell
    // from detection, leaving the script arg unquoted.
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    for (command, argv, script) in [
        ("sh", vec!["-c", "echo $IMAGE"], 1),
        ("csh", vec!["-c", "echo $IMAGE"], 1),
        ("tcsh", vec!["-c", "echo $IMAGE"], 1),
        ("python3", vec!["-c", "print('$IMAGE')"], 1),
        ("perl", vec!["-e", "print $IMAGE"], 1),
        ("node", vec!["-e", "console.log('$IMAGE')"], 1),
        ("/bin/bash", vec!["-ec", "echo $IMAGE"], 1),
        ("env", vec!["FOO=1", "bash", "-c", "echo $IMAGE"], 3),
        ("/usr/bin/env", vec!["-i", "sh", "-c", "echo $IMAGE"], 3),
        ("sudo", vec!["-u", "root", "sh", "-c", "echo $IMAGE"], 4),
        ("timeout", vec!["5", "sh", "-c", "echo $IMAGE"], 3),
        ("busybox", vec!["sh", "-c", "echo $IMAGE"], 2),
        (
            "kubectl",
            vec!["exec", "pod", "--", "sh", "-c", "echo $IMAGE"],
            5,
        ),
        ("docker", vec!["run", "img", "bash", "-c", "echo $IMAGE"], 4),
        ("su", vec!["-c", "echo $IMAGE", "root"], 1),
        ("flock", vec!["/tmp/lock", "-c", "echo $IMAGE"], 2),
        ("ssh", vec!["-p", "2222", "host", "echo", "$IMAGE"], 3),
        ("ssh", vec!["host", "echo $IMAGE"], 1),
        ("watch", vec!["-n", "2", "echo", "$IMAGE"], 2),
        // Variable resolving to the shell / to -c (detection
        // runs on substituted command/args in run_plugin).
        ("sh", vec!["-c", "echo $IMAGE", "$NAME"], 1),
    ] {
        assert_eq!(
            plugin_shell_script_index(command, &args(&argv)),
            Some(script),
            "{command} {argv:?}"
        );
        assert!(plugin_is_shell(command, &args(&argv)), "{command} {argv:?}");
    }
    assert_eq!(plugin_shell_script_index("dive", &args(&["$IMAGE"])), None);
    assert_eq!(plugin_shell_script_index("sh", &args(&["script.sh"])), None);
    assert_eq!(
        plugin_shell_script_index("sh", &args(&["script.sh", "-c", "echo"])),
        None
    );
    assert!(!plugin_is_shell("dive", &args(&["$IMAGE"])));
}

#[cfg(unix)]
#[test]
fn shell_substitution_executes_literally() {
    // End-to-end with a real shell: crafted values print
    // literally in every context, never execute.
    let evil = "$(echo PWNED); echo PWNED2 # `echo PWNED3` \" ' \\ $HOME";
    let vars = [("$IMAGE", evil)];
    for template in [
        "echo $IMAGE",
        "echo \"$IMAGE\"",
        "echo '$IMAGE'",
        "echo \"pre-$IMAGE-post\"",
        "echo `echo \"$IMAGE\"`",
        "echo \"$(echo \"$IMAGE\")\"",
        "cat <<EOF\n$IMAGE\nEOF",
        // #127: a backslash before the variable must not
        // escape the encoded value's opening quote / `\$`.
        "echo \\$IMAGE",
        "echo \"\\$IMAGE\"",
        "cat <<EOF\n\\$IMAGE\nEOF",
        // Backquote preprocessing halves `\\` to `\`, so
        // these need twice the backslashes again.
        "echo `echo \\$IMAGE`",
        "echo `echo \"\\$IMAGE\"`",
        "echo `cat <<EOF\n\\$IMAGE\nEOF\n`",
    ] {
        let script = substitute_plugin_vars_shell(template, &vars, true);
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        assert!(
            stdout.contains(evil),
            "{template} -> {script} -> {stdout:?} {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            !stdout
                .lines()
                .any(|line| line == "PWNED" || line == "PWNED2"),
            "{template} -> {script} -> {stdout:?}"
        );
    }
    // #127 exact repro value: `\$IMAGE` printed the quote
    // and ran the rest. The backslash and value must come
    // out literally, in quoted heredocs too (where `\` is
    // already literal and must not be doubled).
    let vars = [("$IMAGE", "; echo PWNED #")];
    for template in [
        "echo \\$IMAGE",
        "echo \"\\$IMAGE\"",
        "cat <<EOF\n\\$IMAGE\nEOF",
        "cat <<'EOF'\n\\$IMAGE\nEOF",
        "echo `echo \\$IMAGE`",
        "echo `echo \"\\$IMAGE\"`",
    ] {
        let script = substitute_plugin_vars_shell(template, &vars, true);
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        assert_eq!(
            stdout,
            "\\; echo PWNED #\n",
            "{template} -> {script} -> {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    // #127 residual: an even backslash run before the
    // variable in an unquoted heredoc (`\\$IMAGE`) left
    // the escaped value's `\$` paired off, so a value
    // starting with `$(...)` still executed. The run
    // must be handled as a whole: printed backslashes
    // are ceil(run / 2), value literal, no PWNED line.
    let vars = [("$IMAGE", "$(echo PWNED)")];
    for (template, expected) in [
        ("cat <<EOF\n\\$IMAGE\nEOF", "\\$(echo PWNED)\n"),
        ("cat <<EOF\n\\\\$IMAGE\nEOF", "\\$(echo PWNED)\n"),
        ("cat <<EOF\n\\\\\\$IMAGE\nEOF", "\\\\$(echo PWNED)\n"),
        ("cat <<EOF\n\\\\\\\\$IMAGE\nEOF", "\\\\$(echo PWNED)\n"),
        ("cat <<'EOF'\n\\\\$IMAGE\nEOF", "\\\\$(echo PWNED)\n"),
    ] {
        let script = substitute_plugin_vars_shell(template, &vars, true);
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        assert!(
            !stdout.lines().any(|line| line == "PWNED"),
            "{template} -> {script} -> {stdout:?}"
        );
        assert_eq!(
            stdout,
            expected,
            "{template} -> {script} -> {:?}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    // Same even run in a heredoc inside backquotes,
    // which is not tracked as a heredoc frame: the
    // value must still not execute.
    let template = "echo `cat <<EOF\n\\\\$IMAGE\nEOF\n`";
    let script = substitute_plugin_vars_shell(template, &vars, true);
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", &script])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    assert!(
        stdout.contains("$(echo PWNED)") && !stdout.lines().any(|line| line == "PWNED"),
        "{template} -> {script} -> {stdout:?} {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn audit_shell_invocation_variants() {
    let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    for (cmd, argv, idx) in [
        ("sh", vec!["-c", "--", "echo $IMAGE"], 2),
        ("sh", vec!["-c", "-e", "echo $IMAGE"], 2),
        ("sh", vec!["+e", "-c", "echo $IMAGE"], 2),
        ("env", vec!["python3", "-c", "print('$IMAGE')"], 2),
        ("sudo", vec!["ssh", "host", "echo $IMAGE"], 2),
        (
            "kubectl",
            vec!["exec", "pod", "--", "node", "-e", "x('$IMAGE')"],
            5,
        ),
        ("su", vec!["-cecho $IMAGE"], 0),
    ] {
        assert_eq!(
            plugin_shell_script_index(cmd, &args(&argv)),
            Some(idx),
            "{cmd} {argv:?}"
        );
    }
}
#[cfg(unix)]
#[test]
fn audit_param_expansion_does_not_execute() {
    let vars = [("$IMAGE", "$(echo PWNED)")];
    for template in [
        "unset FOO; echo \"${FOO:-$IMAGE}\"",
        "unset FOO; echo ${FOO:-$IMAGE}",
    ] {
        let script = substitute_plugin_vars_shell(template, &vars, true);
        let out = std::process::Command::new("/bin/sh")
            .args(["-c", &script])
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(stdout, "$(echo PWNED)\n", "{template} -> {script}");
    }
}
