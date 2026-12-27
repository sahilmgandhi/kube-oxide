//! Helm template regression tests (split from tests.rs, #87).

use super::super::*;
use super::{render, render_with_defines};

#[test]
fn issue48_comments_parens_and_keyword_dot() {
    // Comment containing a whole action must be stripped whole,
    // including its trim markers.
    assert_eq!(
        render("a  \n{{- /* note {{- if }} still comment */ -}}  \nb").unwrap(),
        "ab"
    );
    assert_eq!(render("a\n{{/* note {{- if }} */}}\nb").unwrap(), "a\n\nb");
    assert_eq!(render("a{{/* {{ .Values.d }} */}}b").unwrap(), "ab");
    assert_eq!(render("a {{- /* x */}}b").unwrap(), "ab");
    // Parenthesized pipeline head: stages after `)` must run.
    let out = render(r#"{{ (randAlphaNum 8)|b64enc|quote }}"#).unwrap();
    assert_eq!(out.len(), 14, "{out}"); // quoted 12-char b64 of 8 bytes
    assert!(out.starts_with('"') && out.ends_with('"'), "{out}");
    assert_eq!(
        render(r#"{{ (tpl .Values.missing .) | default "fallback" }}"#).unwrap(),
        "fallback"
    );
    assert_eq!(render(r#"{{ ("hi") | upper }}"#).unwrap(), "HI");
    // Parenthesized include piped to nindent (bitnami affinities:
    // matchLabels rendered null before this).
    assert_eq!(
        render_with_defines(
            r#"matchLabels: {{- (include "labels" (dict "context" .)) | nindent 2 }}"#,
            &[("labels", "app: web")],
        )
        .unwrap(),
        "matchLabels:\n  app: web"
    );
    // Keyword directly followed by a field: no space required.
    assert_eq!(
        render(r#"{{- with.Values.d }}{{ .a }}{{- end }}"#).unwrap(),
        "1"
    );
    assert_eq!(
        render(r#"{{- if.Values.d }}yes{{- else }}no{{- end }}"#).unwrap(),
        "yes"
    );
    assert_eq!(
        render(r#"{{- range.Values.items }}{{ .name }}{{- end }}"#).unwrap(),
        "ab"
    );
    assert_eq!(render(r#"{{ (dict "a" "x").a | upper }}"#).unwrap(), "X");
    assert_eq!(
        render(r#"{{- if.Values.missing }}a{{- else if.Values.d }}b{{- else }}c{{- end }}"#)
            .unwrap(),
        "b"
    );
    assert_eq!(
        render(r#"{{- block "greeting" . }}hello{{- end }}"#).unwrap(),
        "hello"
    );
}

#[test]
fn issue72_range_print_condition_and_doc_separator() {
    // Single-variable range binds the value, not index/key.
    assert_eq!(
        render(r#"{{- range $v := .Values.items }}{{ $v.name }}{{ end }}"#).unwrap(),
        "ab"
    );
    assert_eq!(
        render(r#"{{- range $v := list "x" "y" }}{{ $v }}{{ end }}"#).unwrap(),
        "xy"
    );
    assert_eq!(
        render(r#"{{- range $v := dict "k1" "v1" "k2" "v2" }}{{ $v }}{{ end }}"#).unwrap(),
        "v1v2"
    );
    // Two-variable range still binds key then value.
    assert_eq!(
        render(r#"{{- range $i, $v := list "x" "y" }}{{ $i }}={{ $v }};{{ end }}"#).unwrap(),
        "0=x;1=y;"
    );
    // Piped print/println/cat/printf take the pipe as last arg.
    assert_eq!(
        render(r#"{{ "hello" | print | quote }}"#).unwrap(),
        "\"hello\""
    );
    assert_eq!(render(r#"{{ print "a" "b" }}"#).unwrap(), "ab");
    assert_eq!(render(r#"{{ "b" | print "a" }}"#).unwrap(), "ab");
    assert_eq!(render(r#"{{ "b" | cat "a" }}"#).unwrap(), "a b");
    assert_eq!(render(r#"{{ "x" | printf "%s-%s" "y" }}"#).unwrap(), "y-x");
    // ---# glued separator is split.
    assert_eq!(
        fix_doc_separators("---# Source: x\nkind: ConfigMap\n"),
        "---\n# Source: x\nkind: ConfigMap\n"
    );
    assert_eq!(fix_doc_separators("kind: Pod\n"), "kind: Pod\n");

    // Disabled subchart: comma condition with a nonexistent first
    // path, _helpers.tpl collision, deployment.yaml collision.
    let root = std::env::temp_dir().join(format!("kube-oxide-issue72-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let write = |rel: &str, content: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    write(
        "Chart.yaml",
        "apiVersion: v2\nname: parent\nversion: 1.0.0\ndependencies:\n  - name: sub\n    version: 1.0.0\n    condition: nonexistent.flag,sub.enabled\n",
    );
    write("values.yaml", "sub:\n  enabled: false\n");
    write(
        "templates/_helpers.tpl",
        "{{- define \"who\" -}}parent{{- end -}}",
    );
    write(
        "templates/deployment.yaml",
        "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: {{ include \"who\" . }}\n---\n{{- /* note */ -}}\n# Source: x\napiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: cm\n",
    );
    write(
        "charts/sub/Chart.yaml",
        "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
    );
    write("charts/sub/values.yaml", "enabled: true\n");
    write(
        "charts/sub/templates/_helpers.tpl",
        "{{- define \"who\" -}}sub{{- end -}}",
    );
    write(
        "charts/sub/templates/deployment.yaml",
        "apiVersion: apps/v1\nkind: Deployment\nmetadata:\n  name: sub-deployment\n",
    );
    write(
        "charts/sub/templates/service.yaml",
        "apiVersion: v1\nkind: Service\nmetadata:\n  name: sub-service\n",
    );
    let chart = load_chart(&root).unwrap();
    assert!(dependency_disabled(
        &chart,
        "sub",
        &json!({"sub": {"enabled": false}})
    ));
    assert!(!dependency_disabled(
        &chart,
        "sub",
        &json!({"sub": {"enabled": true}})
    ));
    let rendered = render_chart(
        &chart,
        "rel",
        "ns",
        &json!({"sub": {"enabled": false}}),
        1,
        false,
    )
    .unwrap();
    let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
    assert!(all.contains("name: parent"), "{all}");
    assert!(!all.contains("sub-deployment"), "{all}");
    assert!(!all.contains("sub-service"), "{all}");
    assert!(all.contains("---\n# Source: x"), "{all}");
    assert!(!all.contains("---#"), "{all}");
    // Enabled: subchart renders, parent file still wins bare path.
    let rendered = render_chart(
        &chart,
        "rel",
        "ns",
        &json!({"sub": {"enabled": true}}),
        1,
        false,
    )
    .unwrap();
    let all: String = rendered.iter().map(|(_, c)| c.as_str()).collect();
    assert!(all.contains("name: parent"), "{all}");
    assert!(all.contains("sub-deployment"), "{all}");
    assert!(all.contains("sub-service"), "{all}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn issue48_cert_generation() {
    let out = render(
        r#"{{- $ca := genCA "my-ca" 365 -}}
{{- $leaf := genSignedCert "web" (list "127.0.0.1") (list "web.local") 365 $ca -}}
{{- $self := genSelfSignedCert "solo" (list) (list "solo.local") 30 -}}
ca-cert:{{ $ca.Cert | trunc 27 }}
ca-key:{{ $ca.Key | trunc 31 }}
leaf-cert:{{ $leaf.Cert | trunc 27 }}
leaf-key:{{ $leaf.Key | trunc 31 }}
self-cert:{{ $self.Cert | trunc 27 }}
ecdsa:{{ genPrivateKey "ecdsa" | trunc 31 }}
ed25519:{{ genPrivateKey "ed25519" | trunc 31 }}"#,
    )
    .unwrap();
    assert!(out.contains("ca-cert:-----BEGIN CERTIFICATE-----"), "{out}");
    assert!(out.contains("ca-key:-----BEGIN PRIVATE KEY-----"), "{out}");
    assert!(
        out.contains("leaf-cert:-----BEGIN CERTIFICATE-----"),
        "{out}"
    );
    assert!(
        out.contains("leaf-key:-----BEGIN PRIVATE KEY-----"),
        "{out}"
    );
    assert!(
        out.contains("self-cert:-----BEGIN CERTIFICATE-----"),
        "{out}"
    );
    assert!(out.contains("ecdsa:-----BEGIN PRIVATE KEY-----"), "{out}");
    assert!(out.contains("ed25519:-----BEGIN PRIVATE KEY-----"), "{out}");
    // genPrivateKey "rsa" works in default builds too (#151:
    // RustCrypto rsa; FIPS builds use aws-lc-rs via rcgen).
    let rsa = render(r#"{{ genPrivateKey "rsa" }}"#).unwrap();
    // Default build: PKCS#1 from the rsa crate. FIPS build:
    // PKCS#8 from rcgen/aws-lc-rs.
    #[cfg(not(feature = "fips"))]
    assert!(rsa.contains("-----BEGIN RSA PRIVATE KEY-----"), "{rsa}");
    #[cfg(feature = "fips")]
    assert!(rsa.contains("-----BEGIN PRIVATE KEY-----"), "{rsa}");
    assert!(render(r#"{{ genPrivateKey "dsa" }}"#).is_err());
    assert!(render(r#"{{ genCA "ca" 0 }}"#).is_err());
    // buildCustomCert round-trips base64 PEM like sprig.
    assert_eq!(
        render(r#"{{- $c := buildCustomCert "Y2VydA==" "a2V5" -}}{{ $c.Cert }}/{{ $c.Key }}"#)
            .unwrap(),
        "cert/key"
    );
}

#[test]
fn chart_metadata_annotations_for_bitnami_fips() {
    // common.fips.enabled: eq "true" .Chart.Annotations.fips.
    // Missing Annotations dropped OPENSSL_FIPS from bitnami
    // deployments.
    let chart = Chart {
        name: "scratchapp".into(),
        version: "1.2.3".into(),
        app_version: "4.5.6".into(),
        chart_yaml: "apiVersion: v2\nname: scratchapp\nversion: 1.2.3\n\
                     annotations:\n  fips: \"true\"\n  category: Database\n"
            .into(),
        templates: vec![(
            "templates/cm.yaml".into(),
            "{{ .Chart.Annotations.fips }} {{ .Chart.Annotations.category }} \
             {{ .Chart.ApiVersion }} {{ .Chart.Name }}"
                .into(),
        )],
        dir: PathBuf::from("/tmp/nonexistent-chart-issue48"),
        ..Default::default()
    };
    let rendered = render_chart(&chart, "rel", "ns", &json!({}), 1, false).unwrap();
    assert_eq!(rendered.len(), 1);
    assert_eq!(rendered[0].1, "true Database v2 scratchapp");
}

#[test]
fn variable_reassignment() {
    assert_eq!(
        render(r#"{{- $d := dict -}}{{- $d = set $d "b" 2 -}}{{$d.b}}"#).unwrap(),
        "2"
    );
}

#[test]
fn adversarial_template_semantics() {
    // Go comparisons: numeric types compare across int/float,
    // eq takes any number of candidates, strings order.
    assert_eq!(render(r#"{{ eq 1 1.0 }}"#).unwrap(), "true");
    assert_eq!(render(r#"{{ ne 1 1.0 }}"#).unwrap(), "false");
    assert_eq!(render(r#"{{ eq "a" "b" "a" }}"#).unwrap(), "true");
    assert_eq!(
        render(r#"{{ gt "b" "a" }} {{ lt "a" "b" }}"#).unwrap(),
        "true true"
    );
    assert_eq!(
        render(r#"{{ ge 2.0 2 }} {{ le 2 2.0 }}"#).unwrap(),
        "true true"
    );
    // Sprig arithmetic casts operands (floats truncate, numeric
    // strings parse) and must not panic on overflow / div-zero.
    assert_eq!(render(r#"{{ add 1.5 2 }} {{ add "1" 2 }}"#).unwrap(), "3 3");
    assert!(render(r#"{{ add 9223372036854775807 1 }}"#).is_err());
    assert!(render(r#"{{ mul 9223372036854775807 2 }}"#).is_err());
    assert!(render(r#"{{ div 5 0 }}"#).is_err());
    assert!(render(r#"{{ mod 5 0 }}"#).is_err());
    // printf format specifiers charts actually use.
    assert_eq!(
        render(r#"{{ printf "%05d|%-8s|%.2f|%q|%t|%x|%%" 42 "hi" 3.14159 "a\"b" true 255 }}"#)
            .unwrap(),
        "00042|hi      |3.14|\"a\\\"b\"|true|ff|%"
    );
    assert_eq!(render(r#"{{ printf "%s-%d" "web" 3 }}"#).unwrap(), "web-3");
    // Block-scoped declarations do not leak; reassignment of an
    // outer variable inside a block still persists.
    assert_eq!(
        render(r#"{{- $x := 1 }}{{- if true }}{{- $x := 2 }}{{ end }}{{ $x }}"#).unwrap(),
        "1"
    );
    assert_eq!(
        render(r#"{{- $x := 1 }}{{- if true }}{{- $x = 2 }}{{ end }}{{ $x }}"#).unwrap(),
        "2"
    );
    // Range variables go out of scope at {{ end }}.
    assert!(render(r#"{{- range $v := list "a" }}{{ end }}{{ $v }}"#).is_err());
    assert!(render(r#"{{ $undefined }}"#).is_err());
    // Malformed templates error instead of rendering partial.
    assert!(render(r#"{{ if true }}unclosed"#).is_err());
    assert!(render(r#"{{ end }}"#).is_err());
    assert!(render(r#"{{ else }}"#).is_err());
    assert_eq!(
        render(r#"{{- $x := "outer" }}{{- range list 1 }}{{- $x := "inner" }}{{ end }}{{ $x }}"#)
            .unwrap(),
        "outer"
    );
    // break/continue inside an included template or tpl is
    // not inside the caller's range: Go rejects it when that
    // template is parsed, rather than truncating the caller.
    assert!(
        render_with_defines(
            r#"{{- range list 1 2 }}{{ include "b" . }}{{ . }}{{ end }}"#,
            &[("b", "{{ break }}")],
        )
        .is_err()
    );
    assert!(render(r#"{{ tpl "{{ break }}" . }}after"#).is_err());
    // Recursive tpl and deeply nested blocks error, not abort
    // the process with a stack overflow.
    assert!(render(r#"{{ tpl .Values.self . }}"#).is_err());
    let nested = format!(
        "{}x{}",
        "{{ if true }}".repeat(2000),
        "{{ end }}".repeat(2000)
    );
    assert!(render(&nested).is_err());
    // Masterminds semver constraints used for kubeVersion.
    assert!(semver_satisfies("1.2.x", "1.2.9"));
    assert!(semver_satisfies(">=1.2,<1.5 || >=2.0", "2.1.0"));
    assert!(!semver_satisfies("^0.2.3", "0.3.0"));
    assert!(semver_satisfies("^0.2.3", "0.2.9"));
    assert!(semver_satisfies("!=1.2.3", "1.2.4"));
    assert!(semver_satisfies("1.2", "1.2.9"));
    assert!(!semver_satisfies("1.2", "1.3.0"));
}

#[test]
fn issue_138_caller_callee_shadowing_has_omit_and_subchart_coalesce() {
    // Caller/callee $labels shadowing (kyverno): callee's local
    // dict must not resolve to the caller's list argument.
    let out = render(
        r#"{{- define "inner" -}}{{- $labels := dict -}}{{- range . -}}{{- $labels = merge $labels (fromYaml .) -}}{{- end -}}{{- toYaml $labels -}}{{- end -}}{{- define "outer" -}}{{- $labels := list "a: 1" "b: 2" -}}{{- template "inner" $labels -}}{{- end -}}{{ include "outer" . }}"#,
    )
    .unwrap();
    assert_eq!(out.trim(), "a: 1\nb: 2");
    // Mutation propagation: callee declares a same-named local
    // and mutates dot; the caller's dict still sees it.
    let out = render(
        r#"{{- define "inner" -}}{{- $labels := dict "local" 1 -}}{{- $_ := set . "mutated" true -}}{{- $labels.local -}}{{- end -}}{{- $labels := dict -}}{{ include "inner" $labels }}:{{ $labels.mutated }}"#,
    )
    .unwrap();
    assert_eq!(out, "1:true");
    // Same through tpl.
    let out = render(
        r#"{{- $labels := dict -}}{{ tpl "{{- $labels := dict \"local\" 2 -}}{{- $_ := set . \"mutated\" true -}}{{- $labels.local -}}" $labels }}:{{ $labels.mutated }}"#,
    )
    .unwrap();
    assert_eq!(out, "2:true");
    // APIVersions.Has via a variable receiver.
    let out =
        render(r#"{{- $a := list "v1" "apps/v1" -}}{{ $a.Has "v1" }}:{{ $a.Has "batch/v1" }}"#)
            .unwrap();
    assert_eq!(out, "true:false");
    // omit nil -> {}.
    let out = render(r#"{{ merge (omit nil "x") (dict "y" 1) | toJson }}"#).unwrap();
    assert_eq!(out, r#"{"y":1}"#);

    // Subchart defaults coalesced into parent .Values.<sub>,
    // explicit parent override and null deletion preserved,
    // $.Capabilities.APIVersions.Has works in a real chart ctx.
    let root = crate::fsutil::private_temp_dir("kube-oxide-issue138").unwrap();
    let root = root.path().to_path_buf();
    let write = |rel: &str, content: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    write(
        "Chart.yaml",
        "apiVersion: v2\nname: parent\nversion: 1.0.0\ndependencies:\n  - name: sub\n    version: 1.0.0\n",
    );
    write(
        "values.yaml",
        "sub:\n  nested:\n    overridden: parent\n  deleted: null\nglobal:\n  g: 1\n",
    );
    write(
        "templates/cm.yaml",
        "kind: ConfigMap\ndata:\n  enabled: {{ (index .Values \"sub\").nested.enabled }}\n  overridden: {{ .Values.sub.nested.overridden }}\n  deleted: {{ .Values.sub.deleted }}\n  hasV1: {{ $.Capabilities.APIVersions.Has \"v1\" }}\n  hasDot: {{ .Capabilities.APIVersions.Has \"v1\" }}\n",
    );
    write(
        "charts/sub/Chart.yaml",
        "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
    );
    write(
        "charts/sub/values.yaml",
        "nested:\n  enabled: true\n  overridden: sub-default\ndeleted: present\n",
    );
    write(
        "charts/sub/templates/cm.yaml",
        "kind: ConfigMap\nmetadata:\n  name: sub\n",
    );
    let chart = load_chart(&root).unwrap();
    let rendered = render_chart(&chart, "rel", "ns", &chart.values.clone(), 1, false).unwrap();
    let all: String = rendered
        .iter()
        .map(|(path, content)| format!("{path}\n{content}\n"))
        .collect();
    assert!(all.contains("enabled: true"), "{all}");
    assert!(all.contains("overridden: parent"), "{all}");
    assert!(
        all.contains("deleted: <no value>") || all.contains("deleted: \n"),
        "{all}"
    );
    assert!(all.contains("hasV1: true"), "{all}");
    assert!(all.contains("hasDot: true"), "{all}");
    let _ = std::fs::remove_dir_all(&root);
}
