//! Helm Go-template strictness and chart-loading tests (split from tests.rs, #87).

use super::super::*;
use super::{render, render_with_defines};

#[test]
fn go_template_strictness_regressions() {
    go_template_nil_and_kinds();
    go_template_printf_and_parse_errors();
}

fn go_template_nil_and_kinds() {
    // Deep missing key: final missing is nil (missingkey=zero),
    // traversing through it errors like Helm.
    assert_eq!(render(r#"{{ .Values.missing }}"#).unwrap(), "");
    assert_eq!(
        render(r#"{{ .Values.missing | default "fallback" }}"#).unwrap(),
        "fallback"
    );
    assert_eq!(
        render(r#"{{- if .Values.missing }}a{{- else }}b{{- end }}"#).unwrap(),
        "b"
    );
    let err = render(r#"{{ .Values.missing.deep }}"#)
        .unwrap_err()
        .to_string();
    assert!(err.contains("nil pointer evaluating"), "{err}");
    assert!(render(r#"{{ .Values.d.missing.deep }}"#).is_err());
    assert!(render(r#"{{ $.Values.missing.deep }}"#).is_err());
    assert!(render(r#"{{- $d := dict }}{{- $d.missing.deep }}"#).is_err());
    assert!(render(r#"{{ (dict).missing.deep }}"#).is_err());
    // Parenthesized nil ChainNode short-circuits (#94,
    // cert-manager): (.Values.d.missing).deep is nil.
    assert_eq!(
        render(r#"{{ if (.Values.d.missing).deep }}yes{{ else }}no{{ end }}"#).unwrap(),
        "no"
    );
    assert_eq!(
        render(r#"{{ if (.Values.d.missing).deep.deeper }}yes{{ else }}no{{ end }}"#).unwrap(),
        "no"
    );
    assert_eq!(render(r#"{{ (dict).missing }}"#).unwrap(), "");
    // and/or short-circuit (Go text/template): cert-manager
    // v1.22 guards a nil $tlsConfig behind `or (not ...)`.
    assert_eq!(
        render(
            r#"{{- $c := dict }}{{- $t := default $c.tlsConfig "" }}{{ if or (not $c.tlsConfig) (and (not $t.dynamic) (not $t.filesystem)) }}dyn{{ else }}fs{{ end }}"#
        )
        .unwrap(),
        "dyn"
    );
    assert_eq!(
        render(r#"{{ and false .Values.missing.deep }} {{ or true .Values.missing.deep }}"#)
            .unwrap(),
        "false true"
    );
    // Non-short-circuited arms still error on nil chains.
    assert!(render(r#"{{ and true .Values.missing.deep }}"#).is_err());
    assert!(render(r#"{{ or false .Values.missing.deep }}"#).is_err());
    // Field on a scalar errors; existing deep paths still work.
    assert!(render(r#"{{ .Values.d.a.deep }}"#).is_err());
    assert_eq!(render(r#"{{ .Values.d.a }}"#).unwrap(), "1");
    // eq/ne: incompatible kinds error, nil comparison stays usable.
    assert!(render(r#"{{ eq 1 "1" }}"#).is_err());
    assert!(render(r#"{{ ne 1 "1" }}"#).is_err());
    assert!(render(r#"{{ eq true "true" }}"#).is_err());
    assert!(render(r#"{{ eq (dict) (dict) }}"#).is_err());
    assert_eq!(
        render(r#"{{ eq 1 1.0 }} {{ eq "a" "a" }}"#).unwrap(),
        "true true"
    );
    assert_eq!(
        render(r#"{{ eq .Values.missing nil }} {{ eq .Values.d nil }}"#).unwrap(),
        "true false"
    );
    // len: only string/slice/map.
    assert!(render(r#"{{ len 5 }}"#).is_err());
    assert!(render(r#"{{ len .Values.missing }}"#).is_err());
    assert!(render(r#"{{ len true }}"#).is_err());
    assert_eq!(
        render(r#"{{ len "abc" }} {{ len .Values.items }} {{ len .Values.d }}"#).unwrap(),
        "3 2 1"
    );
    // slice: bounds are errors, not clamped; strings slice too.
    assert!(
        render(r#"{{ list 1 2 3 | slice 1 99 | toJson }}"#)
            .unwrap_err()
            .to_string()
            .contains("slice bounds out of range")
    );
    assert!(render(r#"{{ slice (list 1 2 3) -1 }}"#).is_err());
    assert!(render(r#"{{ slice (list 1 2 3) 2 1 }}"#).is_err());
    assert!(render(r#"{{ slice (list 1 2 3) "1" }}"#).is_err());
    assert!(render(r#"{{ slice 5 1 }}"#).is_err());
    assert_eq!(
        render(r#"{{ slice (list 1 2 3) 1 }} {{ slice "hello" 1 3 }}"#).unwrap(),
        "[2 3] el"
    );
}

fn go_template_printf_and_parse_errors() {
    // printf verbs do not coerce mismatched types.
    assert_eq!(render(r#"{{ printf "%d" "5" }}"#).unwrap(), "%!d(string=5)");
    assert_eq!(render(r#"{{ printf "%s" 5 }}"#).unwrap(), "%!s(int=5)");
    assert_eq!(
        render(r#"{{ printf "%f" "1.5" }}"#).unwrap(),
        "%!f(string=1.5)"
    );
    assert_eq!(
        render(r#"{{ printf "%t" "true" }}"#).unwrap(),
        "%!t(string=true)"
    );
    assert_eq!(
        render(r#"{{ printf "%d" 1.5 }}"#).unwrap(),
        "%!d(float64=1.5)"
    );
    assert!(render(r#"{{ printf 5 }}"#).is_err());
    // Correctly typed printf is unchanged.
    assert_eq!(
        render(r#"{{ printf "%s-%d-%.1f-%t" "web" 3 1.5 true }}"#).unwrap(),
        "web-3-1.5-true"
    );
    // typeOf: integers are Go int, as in Helm.
    assert_eq!(render(r#"{{ typeOf .Values.d.a }}"#).unwrap(), "int");
    assert_eq!(render(r#"{{ typeOf 1.5 }}"#).unwrap(), "float64");
    assert_eq!(render(r#"{{ typeIs "int" 1 }}"#).unwrap(), "true");
    // #19: derivePassword through the template surface (Sprig vector).
    // scrypt is not FIPS-approved, so FIPS builds refuse it (#100).
    #[cfg(not(feature = "fips"))]
    assert_eq!(
        render(r#"{{ derivePassword 1 "long" "password" "user" "example.com" }}"#).unwrap(),
        "ZedaFaxcZaso9*"
    );
    // derivePassword is charged like bcrypt: a range over
    // scrypt must exhaust the budget, not run unbounded.
    assert!(
        render(
            r#"{{ range until 100 }}{{ derivePassword 1 "long" "p" "u" "example.com" }}{{ end }}"#
        )
        .is_err()
    );
    #[cfg(feature = "fips")]
    assert!(
        render(r#"{{ derivePassword 1 "long" "password" "user" "example.com" }}"#)
            .unwrap_err()
            .to_string()
            .contains("not available in this FIPS build")
    );
    // break/continue outside a range and assignment to an
    // undeclared variable are Go parse errors, not no-ops.
    assert!(render(r#"{{ break }}"#).is_err());
    assert!(render(r#"{{ continue }}"#).is_err());
    assert!(render(r#"{{ if true }}{{ break }}{{ end }}"#).is_err());
    assert_eq!(
        render(r#"{{ range .Values.items }}{{ break }}{{ .name }}{{ end }}done"#).unwrap(),
        "done"
    );
    assert!(render(r#"{{ $x = 2 }}"#).is_err());
    assert_eq!(render(r#"{{ $x := 1 }}{{ $x = 2 }}{{ $x }}"#).unwrap(), "2");
    // Builtin arity: extra/missing arguments error, not
    // silently ignored; no a[0] indexing syntax.
    for bad in [
        r#"{{ len "a" "b" }}"#,
        r#"{{ not 1 2 }}"#,
        r#"{{ and }}"#,
        r#"{{ or }}"#,
        r#"{{ gt 1 }}"#,
        r#"{{ gt 1 2 3 }}"#,
        r#"{{ index }}"#,
        r#"{{ .Values.items[0] }}"#,
    ] {
        assert!(render(bad).is_err(), "{bad}");
    }
    assert_eq!(render(r#"{{ and 1 2 }} {{ or 0 3 }}"#).unwrap(), "2 3");
}

#[test]
fn packaged_tgz_subchart_renders() {
    // `helm dependency update` leaves charts/<sub>-<ver>.tgz;
    // it must render (and contribute defines) like a directory.
    let root = std::env::temp_dir().join(format!("kube-oxide-tgzsub-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let write = |rel: &str, content: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    write(
        "Chart.yaml",
        "apiVersion: v2\nname: parent\nversion: 1.0.0\n",
    );
    write("values.yaml", "sub:\n  msg: packaged\n");
    write(
        "templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ include \"sub.who\" . }}\n",
    );
    let mut tar_bytes = Vec::new();
    {
        let gz = flate2::write::GzEncoder::new(&mut tar_bytes, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        for (path, content) in [
            (
                "sub/Chart.yaml",
                "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
            ),
            ("sub/values.yaml", "msg: default\n"),
            (
                "sub/templates/_helpers.tpl",
                "{{- define \"sub.who\" -}}sub-helper{{- end -}}",
            ),
            (
                "sub/templates/svc.yaml",
                "apiVersion: v1\nkind: Service\nmetadata:\n  name: sub-svc-{{ .Values.msg }}\n",
            ),
        ] {
            let mut header = tar::Header::new_gnu();
            header.set_size(content.len() as u64);
            header.set_mode(0o644);
            tar.append_data(&mut header, path, content.as_bytes())
                .unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap();
    }
    let tgz = root.join("charts/sub-1.0.0.tgz");
    std::fs::create_dir_all(tgz.parent().unwrap()).unwrap();
    std::fs::write(&tgz, &tar_bytes).unwrap();
    let chart = load_chart(&root).unwrap();
    let rendered = render_chart(&chart, "rel", "ns", &chart.values.clone(), 1, false).unwrap();
    let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
    assert!(all.contains("name: sub-helper"), "{all}");
    assert!(all.contains("name: sub-svc-packaged"), "{all}");
    let _ = std::fs::remove_dir_all(&root);
}
#[test]
fn render_bombs_are_bounded() {
    // Per-operation caps compose: pipelined repeat multiplies.
    assert!(render(r#"{{ "x" | repeat 100 | repeat 100 | repeat 100 | repeat 100 }}"#).is_err());
    // Nested ranges with an empty body visit no output nodes.
    assert!(render(r#"{{ range until 3000 }}{{ range until 3000 }}{{ end }}{{ end }}"#).is_err());
    // Branching includes double work per level (depth is fine).
    let mut defines: Vec<(String, String)> = vec![("a0".into(), "x".into())];
    for i in 1..=12 {
        defines.push((
            format!("a{i}"),
            format!(
                r#"{{{{ include "a{}" . }}}}{{{{ include "a{}" . }}}}"#,
                i - 1,
                i - 1
            ),
        ));
    }
    let refs: Vec<(&str, &str)> = defines
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_str()))
        .collect();
    assert!(render_with_defines(r#"{{ include "a12" . }}"#, &refs).is_err());
    // Self-referential dict growth is depth-capped.
    assert!(
        render(
            r#"{{- $d := dict }}{{- range until 300 }}{{- $_ := set $d "self" $d }}{{- end }}done"#
        )
        .is_err()
    );
    // Else-if chains are nesting-capped, not stack overflow.
    let chain = format!(
        "{{{{ if false }}}}a{}b{{{{ end }}}}",
        "{{ else if false }}".repeat(2000)
    );
    assert!(render(&chain).is_err());
    // Ordinary templates still render.
    assert_eq!(render(r#"{{ "ab" | repeat 3 }}"#).unwrap(), "ababab");
    assert_eq!(
        render(r#"{{ range until 3 }}{{ . }}{{ end }}"#).unwrap(),
        "012"
    );
}

#[test]
fn set_value_parsed_caps_index_and_depth() {
    let mut values = json!({});
    set_value_parsed(&mut values, "a[100001]", json!("x"));
    assert_eq!(values, json!({}));
    set_value_parsed(&mut values, "a[2]", json!("x"));
    assert_eq!(values["a"][2], "x");
    let deep = format!("{}x", "a.".repeat(300));
    let mut values = json!({});
    set_value_parsed(&mut values, &deep, json!(1));
    assert_eq!(values, json!({}));
}

#[cfg(unix)]
#[test]
fn load_chart_refuses_symlink_escapes_and_bad_names() {
    let root = std::env::temp_dir().join(format!(
        "kube-oxide-sec-{}-{}",
        std::process::id(),
        crate::fsutil::random_suffix()
    ));
    let chart = root.join("chart");
    let outside = root.join("outside");
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "SECRET-OUTSIDE\n").unwrap();
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: probe\nversion: 1.0.0\n",
    )
    .unwrap();
    std::fs::write(
        chart.join("templates/cm.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\n",
    )
    .unwrap();
    // Symlinked README / values.yaml must not pull outside files in.
    std::os::unix::fs::symlink(outside.join("secret.txt"), chart.join("README.md")).unwrap();
    let loaded = load_chart(&chart).unwrap();
    assert!(!loaded.readme.contains("SECRET"), "{:?}", loaded.readme);
    std::os::unix::fs::symlink(outside.join("secret.txt"), chart.join("values.yaml")).unwrap();
    assert!(load_chart(&chart).is_err());
    std::fs::remove_file(chart.join("values.yaml")).unwrap();
    // Symlinked templates/ dir must not render outside files.
    std::fs::remove_dir_all(chart.join("templates")).unwrap();
    std::fs::write(
        outside.join("evil.yaml"),
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: evil\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&outside, chart.join("templates")).unwrap();
    let loaded = load_chart(&chart).unwrap();
    assert!(loaded.templates.is_empty(), "{:?}", loaded.templates);
    // Oversized template file fails the load, not read whole
    // and not silently dropped.
    std::fs::remove_file(chart.join("templates")).unwrap();
    std::fs::create_dir_all(chart.join("templates")).unwrap();
    let big = std::fs::File::create(chart.join("templates/big.yaml")).unwrap();
    big.set_len(33 * 1024 * 1024).unwrap();
    drop(big);
    assert!(load_chart(&chart).is_err());
    std::fs::remove_file(chart.join("templates/big.yaml")).unwrap();
    // Chart name with a newline (manifest injection) is refused.
    std::fs::write(
        chart.join("Chart.yaml"),
        "apiVersion: v2\nname: \"a\\n---\\nkind: Secret\"\nversion: 1.0.0\n",
    )
    .unwrap();
    assert!(load_chart(&chart).is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn load_chart_honors_helmignore() {
    let root = crate::fsutil::private_temp_dir("kube-oxide-ignore").unwrap();
    let chart = root.path().join("chart");
    let write = |rel: &str, content: &str| {
        let path = chart.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    write(
        "Chart.yaml",
        "apiVersion: v2\nname: probe\nversion: 1.0.0\n",
    );
    write("values.yaml", "msg: from-values\n");
    write(
        ".helmignore",
        "# secrets stay local\n*.key\nsecrets/\n!secrets/keep.txt\ntemplates/ignored.yaml\nvalues.yaml\ncharts/hidden\n",
    );
    write(
        "templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\ndata:\n  key: {{ .Files.Get \"tls.key\" | quote }}\n  keep: {{ .Files.Get \"secrets/keep.txt\" | quote }}\n",
    );
    write(
        "templates/ignored.yaml",
        "apiVersion: v1\nkind: Secret\nmetadata:\n  name: ignored\n",
    );
    write("templates/.hidden.yaml", "kind: Secret\n");
    write("tls.key", "SECRETKEY\n");
    write("secrets/token.txt", "SECRETTOKEN\n");
    write("secrets/keep.txt", "keep\n");
    write(
        "charts/hidden/Chart.yaml",
        "apiVersion: v2\nname: hidden\nversion: 1.0.0\n",
    );
    write(
        "charts/hidden/templates/svc.yaml",
        "apiVersion: v1\nkind: Service\nmetadata:\n  name: hidden\n",
    );
    let loaded = load_chart(&chart).unwrap();
    // Ignored template and templates/ dotfile are not loaded;
    // ignored values.yaml contributes nothing.
    assert_eq!(loaded.templates.len(), 1, "{:?}", loaded.templates);
    assert_eq!(loaded.values, json!({}));
    // .Files excludes ignored files but keeps the negation.
    let rendered = render_chart(&loaded, "rel", "ns", &loaded.values.clone(), 1, false).unwrap();
    assert_eq!(rendered.len(), 1, "{rendered:?}");
    assert!(!rendered[0].1.contains("SECRET"), "{rendered:?}");
    assert!(rendered[0].1.contains("keep"), "{rendered:?}");
    // Ignored subchart does not render.
    assert!(
        !rendered.iter().any(|(_, c)| c.contains("hidden")),
        "{rendered:?}"
    );
}

#[test]
fn issue_149_kube_version_and_subchart_crds() {
    let root = crate::fsutil::private_temp_dir("kube-oxide-149").unwrap();
    let chart = root.path().join("chart");
    let write = |rel: &str, content: &str| {
        let path = chart.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    write(
        "Chart.yaml",
        "apiVersion: v2\nname: probe\nversion: 1.0.0\nkubeVersion: \">=1.99.0\"\ndependencies:\n- name: sub\n  version: 1.0.0\n  condition: sub.enabled\n",
    );
    write("values.yaml", "sub:\n  enabled: true\n");
    write(
        "templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: x\n",
    );
    write(
        "crds/root.yaml",
        "kind: CustomResourceDefinition\nmetadata:\n  name: roots.example.com\n",
    );
    write(
        "charts/sub/Chart.yaml",
        "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
    );
    write("charts/sub/values.yaml", "enabled: true\n");
    write(
        "charts/sub/templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: sub\n",
    );
    write(
        "charts/sub/crds/sub.yaml",
        "kind: CustomResourceDefinition\nmetadata:\n  name: subs.example.com\n",
    );
    let loaded = load_chart(&chart).unwrap();
    // kubeVersion >=1.99 vs default v1.32 capabilities: refused.
    let err = render_chart(&loaded, "rel", "ns", &loaded.values.clone(), 1, false)
        .unwrap_err()
        .to_string();
    assert!(err.contains("kubeVersion"), "{err}");
    // Root + enabled subchart CRDs; disabled subchart contributes none.
    let crds = chart_crds(&loaded, &loaded.values).unwrap();
    assert_eq!(crds.len(), 2, "{crds:?}");
    assert!(crds.iter().any(|c| c.contains("subs.example.com")));
    let disabled = chart_crds(&loaded, &json!({"sub": {"enabled": false}})).unwrap();
    assert_eq!(disabled.len(), 1, "{disabled:?}");
    // ** in .helmignore is rejected like upstream.
    write(".helmignore", "**/*.pem\n");
    assert!(load_chart(&chart).is_err());
}
