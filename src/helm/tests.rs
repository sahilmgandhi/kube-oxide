use super::*;

fn render(template: &str) -> Result<String> {
    render_with_defines(template, &[])
}

fn render_with_defines(template: &str, defines: &[(&str, &str)]) -> Result<String> {
    let mut map = BTreeMap::new();
    for (name, body) in defines {
        let tokens = tokenize(body);
        let mut pos = 0;
        map.insert(name.to_string(), Rc::new(parse_nodes(&tokens, &mut pos).0));
    }
    let renderer = Renderer {
        defines: std::cell::RefCell::new(map),
        parsed_files: BTreeMap::new(),
        ast_cache: Default::default(),
        root_override: Default::default(),
        missing_no_value: false,
    };
    renderer.render(
        template,
        &json!({"Values": {
            "d": {"a": 1},
            "emptyMap": {},
            "items": [{"name": "a"}, {"name": "b"}],
            "self": "{{ tpl .Values.self . }}",
        }}),
    )
}

#[test]
fn adversarial_range_lookup_and_zero_arg_fns() {
    // Fuzz: zero-arg / piped forms of variadic dict fns
    // panicked on args[1..].
    for template in [
        "{{ pluck }}",
        "{{ \"x\" | pluck }}",
        "{{ without }}",
        "{{ \"x\" | without }}",
        "{{ omit }}",
        "{{ \"x\" | omit }}",
        "{{ pick }}",
        "{{ \"x\" | pick }}",
    ] {
        assert!(render(template).is_ok(), "{template}");
    }
    // Piped dict is pluck's last dict.
    assert_eq!(
        render(r#"{{ dict "a" 7 | pluck "a" | first }}"#).unwrap(),
        "7"
    );
    // Range over a string: byte index + rune code point.
    assert_eq!(
        render(r#"{{ range $i, $c := "aé" }}{{ $i }}:{{ $c }};{{ end }}"#).unwrap(),
        "0:97;1:233;"
    );
    // Range over non-iterables errors; nil takes else.
    assert!(render("{{ range 1.5 }}x{{ end }}").is_err());
    assert!(render("{{ range true }}x{{ end }}").is_err());
    assert_eq!(
        render("{{ range nil }}x{{ else }}empty{{ end }}").unwrap(),
        "empty"
    );
    // Nested ranges trip the budget instead of running
    // effectively forever (100^5 with an empty-ish body).
    let nested = format!(
        "{}x{}",
        "{{ range $i := until 100 }}".repeat(5),
        "{{ end }}".repeat(5)
    );
    assert!(render(&nested).is_err());
    // lookup: offline {} but arity/type errors are clear;
    // an installed callback is actually consulted.
    assert!(render(r#"{{ lookup "v1" "ConfigMap" }}"#).is_err());
    assert!(render(r#"{{ lookup "v1" "ConfigMap" "ns" 3 }}"#).is_err());
    {
        let _guard = install_lookup(Some(std::sync::Arc::new(|api, kind, ns, name| {
            Ok(json!({"apiVersion": api, "kind": kind,
                          "metadata": {"namespace": ns, "name": name}}))
        })));
        assert_eq!(
            render(r#"{{ (lookup "v1" "Secret" "prod" "tls").metadata.name }}"#).unwrap(),
            "tls"
        );
    }
    assert_eq!(
        render(r#"{{ lookup "v1" "Secret" "prod" "tls" | toJson }}"#).unwrap(),
        "{}"
    );
    // getHostByName: Helm disables DNS in templates (#114).
    assert_eq!(render(r#"{{ getHostByName "127.0.0.1" }}"#).unwrap(), "");
    assert_eq!(render(r#"{{ getHostByName "localhost" }}"#).unwrap(), "");
    assert_eq!(render(r#"{{ getHostByName "bad host:80" }}"#).unwrap(), "");
    // No NXDOMAIN assertion: some resolvers wildcard-resolve
    // even .invalid names, so "" is not guaranteed there.
}

#[test]
fn dict_aliasing_var_include_and_range() {
    // $e := $d shares storage
    assert_eq!(
        render(r#"{{- $d := dict }}{{- $e := $d }}{{- $_ := set $e "b" 2 }}{{$d.b}}"#).unwrap(),
        "2"
    );
    // nested alias both directions, transitive chain
    assert_eq!(
        render(
            r#"{{- $d := dict "sub" (dict) }}{{- $e := $d }}{{- $f := $e.sub }}{{- $_ := set $f "b" 1 }}{{$d.sub.b}}"#
        )
        .unwrap(),
        "1"
    );
    assert_eq!(
        render(
            r#"{{- $d := dict "sub" (dict) }}{{- $e := get $d "sub" }}{{- $_ := set $d.sub "b" 2 }}{{$e.b}}"#
        )
        .unwrap(),
        "2"
    );
    // containment: dict holding $d
    assert_eq!(
        render(
            r#"{{- $d := dict }}{{- $o := dict "inner" $d }}{{- $_ := set $o.inner "b" 3 }}{{$d.b}}"#
        )
        .unwrap(),
        "3"
    );
    // include argument mutated via dot (incl. nested include)
    assert_eq!(
        render_with_defines(
            r#"{{- $d := dict }}{{- include "mutate" $d }}{{$d.k}}"#,
            &[("mutate", r#"{{- $_ := set . "k" "v" }}"#)],
        )
        .unwrap(),
        "v"
    );
    assert_eq!(
        render_with_defines(
            r#"{{- $d := dict }}{{- include "outer" $d }}{{$d.k}}"#,
            &[
                ("outer", r#"{{- include "mutate" . }}"#),
                ("mutate", r#"{{- $_ := set . "k" "v" }}"#),
            ],
        )
        .unwrap(),
        "v"
    );
    // include of .Values subdict and dict literal containing $d
    assert_eq!(
        render_with_defines(
            r#"{{- include "mutate" .Values.d }}{{ .Values.d.k }}"#,
            &[("mutate", r#"{{- $_ := set . "k" "v" }}"#)],
        )
        .unwrap(),
        "v"
    );
    assert_eq!(
        render_with_defines(
            r#"{{- $d := dict }}{{- include "mutateInner" (dict "inner" $d) }}{{$d.k}}"#,
            &[("mutateInner", r#"{{- $_ := set .inner "k" "v" }}"#)],
        )
        .unwrap(),
        "v"
    );
    // define-local shadowing does not leak into the caller
    assert_eq!(
        render_with_defines(
            r#"{{- $d := dict "k" "outer" }}{{- include "shadow" $d }}{{$d.k}}"#,
            &[(
                "shadow",
                r#"{{- $d := dict }}{{- $_ := set $d "k" "inner" }}"#,
            )],
        )
        .unwrap(),
        "outer"
    );
    // range item and range dot share storage with the list
    assert_eq!(
        render(
            r#"{{- $list := list (dict) (dict) }}{{- range $i, $item := $list }}{{- $_ := set $item "seen" true }}{{- end }}{{(index $list 1).seen}}"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        render(
            r#"{{- $list := list (dict) }}{{- range $list }}{{- $_ := set . "seen" true }}{{- end }}{{(index $list 0).seen}}"#
        )
        .unwrap(),
        "true"
    );
    assert_eq!(
        render(
            r#"{{- range $i, $item := .Values.items }}{{- $_ := set $item "seen" true }}{{- end }}{{(index .Values.items 0).seen}}"#
        )
        .unwrap(),
        "true"
    );
    // with dot / with variable
    assert_eq!(
        render(r#"{{- $d := dict "a" 1 }}{{- with $d }}{{- $_ := set . "b" 2 }}{{ end }}{{$d.b}}"#)
            .unwrap(),
        "2"
    );
    // merge/unset through an alias
    assert_eq!(
        render(
            r#"{{- $d := dict "a" 1 }}{{- $e := $d }}{{- $_ := mergeOverwrite $e (dict "b" 2) }}{{$d.b}}"#
        )
        .unwrap(),
        "2"
    );
    // deepCopy and reassignment break aliasing; replacing a
    // parent key detaches the old child alias
    assert_eq!(
        render(
            r#"{{- $d := dict }}{{- $e := deepCopy $d }}{{- $_ := set $e "b" 2 }}{{$d.b | default "none"}}"#
        )
        .unwrap(),
        "none"
    );
    assert_eq!(
        render(
            r#"{{- $d := dict }}{{- $e := $d }}{{- $e = dict }}{{- $_ := set $e "b" 2 }}{{$d.b | default "none"}}"#
        )
        .unwrap(),
        "none"
    );
    assert_eq!(
        render(
            r#"{{- $d := dict "sub" (dict) }}{{- $e := $d.sub }}{{- $_ := set $d "sub" (dict "x" 1) }}{{- $_ := set $e "b" 2 }}{{$d.sub.b | default "none"}}"#
        )
        .unwrap(),
        "none"
    );
    // .Values mutation visible later in the same template
    assert_eq!(
        render(r#"{{- $_ := set .Values.d "z" 9 }}{{ .Values.d.z }}"#).unwrap(),
        "9"
    );
}

#[test]
fn set_mutates_nested_and_parenthesized_destinations() {
    assert_eq!(
        render(r#"{{- $d := dict "sub" (dict) -}}{{- $_ := set $d.sub "b" 2 -}}{{$d.sub.b}}"#)
            .unwrap(),
        "2"
    );
    assert_eq!(
        render(r#"{{- $d := dict -}}{{- $_ := set ($d) "b" 2 -}}{{$d.b}}"#).unwrap(),
        "2"
    );
}

#[test]
fn piped_value_and_source_forms_mutate() {
    assert_eq!(
        render(r#"{{- $d := dict -}}{{- $_ := 2 | set $d "b" -}}{{$d.b}}"#).unwrap(),
        "2"
    );
    assert_eq!(
        render(
            r#"{{- $d := dict "a" 1 -}}{{- $s := dict "b" 2 -}}{{- $_ := $s | mergeOverwrite $d -}}{{$d.a}}-{{$d.b}}"#
        )
        .unwrap(),
        "1-2"
    );
    assert_eq!(
        render(r#"{{- $d := dict "b" 2 -}}{{- $_ := "b" | unset $d -}}{{$d.b}}"#).unwrap(),
        ""
    );
}

#[test]
fn malformed_set_unset_merge_error_instead_of_silent_null() {
    assert!(render(r#"{{- $d := dict -}}{{- $_ := set $d -}}"#).is_err());
    assert!(render(r#"{{- $s := "x" -}}{{- $_ := set $s "b" 2 -}}"#).is_err());
    assert!(render(r#"{{- $d := dict -}}{{- $_ := unset $d -}}"#).is_err());
    assert!(render(r#"{{- $_ := mergeOverwrite "x" (dict) -}}"#).is_err());
}

#[test]
fn issue19_template_regressions() {
    assert_eq!(
        render(r#"{{- list "x" "y" "x" | mustUniq | join "," }}"#).unwrap(),
        "x,y"
    );
    assert!(render(r#"{{- list "x" | nosuchfn }}"#).is_err());
    assert_eq!(
        render(r#"{{ .Values.emptyMap | default dict | kindOf }}"#).unwrap(),
        "map"
    );
    assert_eq!(render(r#"{{ coalesce nil "" "ok" }}"#).unwrap(), "ok");
    assert_eq!(
        render(r#"{{ if nil }}yes{{ else }}no{{ end }}"#).unwrap(),
        "no"
    );
    assert_eq!(
        render(r#"{{ lookup "v1" "ConfigMap" "default" "x" | toJson }}"#).unwrap(),
        "{}"
    );
    assert_eq!(render(r#"{{ "a\nb" | quote }}"#).unwrap(), r#""a\nb""#);
    assert_eq!(
        render(r#"{{ fromJson "{\"k\":[1,2]}" | toJson }}"#).unwrap(),
        r#"{"k":[1,2]}"#
    );
    assert_eq!(
        render(r#"{{ regexReplaceAll "[0-9]+" "a1b22c" "X" }}"#).unwrap(),
        "aXbXc"
    );
    assert_eq!(
        render(r#"{{ regexSplit "[,;]" "a,b;c" -1 | join "|" }}"#).unwrap(),
        "a|b|c"
    );
    assert_eq!(render(r#"{{ snakecase "fooBar" }}"#).unwrap(), "foo_bar");
    assert_eq!(render(r#"{{ camelcase "foo_bar" }}"#).unwrap(), "FooBar");
    assert_eq!(render(r#"{{ duration "90" }}"#).unwrap(), "1m30s");
    assert_eq!(render(r#"{{ (splitn "-" 2 "a-b-c")._1 }}"#).unwrap(), "b-c");
    assert_eq!(
        render(r#"{{ range $i := 3 }}{{ $i }}{{ end }}"#).unwrap(),
        "012"
    );
    assert_eq!(
        render(r#"{{ range $i := 5 }}{{ if eq $i 2 }}{{ break }}{{ end }}{{ $i }}{{ end }}"#)
            .unwrap(),
        "01"
    );
}

#[test]
fn oci_url_validation() {
    assert!(oci_validate_url("https://registry.example.com/v2/", false).is_ok());
    assert!(oci_validate_url("http://registry.example.com/v2/", false).is_err());
    assert!(oci_validate_url("file:///etc/passwd", false).is_err());
    assert!(oci_validate_url("https://169.254.169.254/latest/", false).is_err());
    assert!(oci_validate_url("http://localhost:5000/v2/", true).is_ok());
    // #70 SSRF bypass shapes.
    for bad in [
        "https://[::1]/v2/",
        "https://[::1]:5000/v2/",
        "https://LOCALHOST/v2/",
        "https://Metadata.Google.Internal/v2/",
        "https://x@169.254.169.254/v2/",
        "https://127.0.0.1#x",
        "https://localhost./v2/",
        "https://0.0.0.0/v2/",
        "https://127.0.0.2/v2/",
        "https://169.254.170.2/v2/",
        "https://[fd00:ec2::254]/v2/",
        "https://[::ffff:127.0.0.1]/v2/",
        "https://[fe80::1]/v2/",
        "https://%31%32%37.0.0.1/v2/",
    ] {
        assert!(oci_validate_url(bad, false).is_err(), "{bad}");
    }
    assert!(oci_validate_url("https://auth.docker.io/token", false).is_ok());
    // #80 non-dotted-decimal IPv4 (inet_aton) bypasses.
    for bad in [
        "https://2130706433/v2/",
        "https://0x7f000001/v2/",
        "https://0177.0.0.1/v2/",
        "https://127.1/v2/",
        "https://0/v2/",
        "https://0xa9fea9fe/latest/",
        "https://2852039166/latest/",
        "https://169.254.43518/latest/",
    ] {
        assert!(oci_validate_url(bad, false).is_err(), "{bad}");
        assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
    }
    // #80 plain_http still blocks IMDS/link-local/metadata, but
    // allows a local registry.
    for bad in [
        "http://169.254.169.254/latest/",
        "http://169.254.170.2/",
        "http://[fd00:ec2::254]/",
        "http://[fe80::1]/",
        "http://metadata.google.internal/",
    ] {
        assert!(oci_validate_url(bad, true).is_err(), "plain {bad}");
    }
    assert!(oci_validate_url("http://127.0.0.1:5000/v2/", true).is_ok());
    assert!(oci_validate_url("https://8.8.8.8/v2/", false).is_ok());
    // Private/ULA/CGNAT literals are internal too: previously
    // only loopback/link-local were listed here, and the HTTP
    // layer then skipped DNS vetting for literal internal
    // hosts, so a realm/redirect could reach the LAN.
    for bad in [
        "https://192.168.1.1/v2/",
        "https://10.0.0.5/v2/",
        "https://172.16.0.9/v2/",
        "https://100.64.0.1/v2/",
        "https://[fd00::1]/v2/",
        "https://[::ffff:192.168.1.1]/v2/",
        "https://0X7f000001/v2/",
    ] {
        assert!(oci_validate_url(bad, false).is_err(), "{bad}");
    }
    // #70 realm trust.
    assert!(oci_realm_trusted(
        "registry-1.docker.io",
        "https://auth.docker.io/token"
    ));
    assert!(oci_realm_trusted("ghcr.io", "https://ghcr.io/token"));
    assert!(!oci_realm_trusted(
        "ghcr.io",
        "https://evil.example.com/token"
    ));
    assert!(!oci_realm_trusted(
        "registry.foo.co.uk",
        "https://auth.evil.co.uk/token"
    ));
    assert!(!oci_realm_trusted(
        "10.0.0.1:5000",
        "https://10.0.0.2/token"
    ));
    // #80 multi-tenant suffixes: sibling tenant is not trusted,
    // exact host is.
    for (registry, realm) in [
        ("myreg.azurecr.io", "https://evil.azurecr.io/token"),
        (
            "1234.dkr.ecr.us-east-1.amazonaws.com",
            "https://evil.amazonaws.com/token",
        ),
        ("us-docker.pkg.dev", "https://evil.pkg.dev/token"),
        ("gcr.io", "https://evil.gcr.io/token"),
        ("iad.ocir.io", "https://evil.ocir.io/token"),
    ] {
        assert!(!oci_realm_trusted(registry, realm), "{registry} {realm}");
    }
    assert!(oci_realm_trusted(
        "myreg.azurecr.io",
        "https://myreg.azurecr.io/token"
    ));
    // Same domain, different port: a different service must
    // not receive registry credentials.
    assert!(!oci_realm_trusted(
        "registry-1.docker.io",
        "https://auth.docker.io:8443/token"
    ));
    assert!(oci_realm_trusted(
        "registry-1.docker.io",
        "https://auth.docker.io:443/token"
    ));
    assert!(!oci_realm_trusted(
        "registry.example.com:5000",
        "https://auth.example.com/token"
    ));
    assert!(oci_realm_trusted(
        "registry.example.com:5000",
        "https://auth.example.com:5000/token"
    ));
    assert!(!oci_realm_trusted(
        "localhost:5000",
        "http://localhost:2375/token"
    ));
    // #80 challenge fields match only at parameter boundaries.
    assert_eq!(
        oci_challenge_field(
            "Bearer xrealm=\"https://evil.example.com\", realm=\"https://auth.example.com\"",
            "realm"
        )
        .as_deref(),
        Some("https://auth.example.com")
    );
    assert_eq!(
        oci_challenge_field("Bearer realm = \"https://a.example.com\"", "realm").as_deref(),
        Some("https://a.example.com")
    );
}

#[test]
fn oci_ref_parsing() {
    let r = parse_oci_ref("oci://registry-1.docker.io/bitnamicharts/redis:20.0.0").unwrap();
    assert_eq!(r.host, "registry-1.docker.io");
    assert_eq!(r.repository, "bitnamicharts/redis");
    assert_eq!(r.reference.as_deref(), Some("20.0.0"));
    let r = parse_oci_ref("oci://localhost:5000/charts/web").unwrap();
    assert_eq!(r.host, "localhost:5000");
    assert_eq!(r.repository, "charts/web");
    assert_eq!(r.reference, None);
    let digest = format!("sha256:{}", "a".repeat(64));
    let r = parse_oci_ref(&format!("oci://ghcr.io/foo/bar@{digest}")).unwrap();
    assert_eq!(r.reference.as_deref(), Some(digest.as_str()));
    assert!(parse_oci_ref("oci://ghcr.io/Foo/Bar").is_err());
    assert!(parse_oci_ref("oci://ghcr.io").is_err());
    // Repository/tag/digest are interpolated into request
    // paths with credentials attached: traversal and query
    // injection shapes must not parse.
    for bad in [
        "oci://ghcr.io/../../admin",
        "oci://ghcr.io/foo/../bar",
        "oci://ghcr.io/foo//bar",
        "oci://ghcr.io/foo/bar:../../tags",
        "oci://ghcr.io/foo/bar:v1?x=1",
        "oci://ghcr.io/foo/bar@sha256:../../blobs",
        "oci://ghcr.io/foo/bar@sha256:abc123",
        "oci://user@ghcr.io/foo/bar",
        "oci://ghcr.io:badport/foo/bar",
    ] {
        assert!(parse_oci_ref(bad).is_err(), "{bad}");
    }
    // Query escaping is over UTF-8 bytes, not codepoints.
    assert_eq!(url_query_escape("a é/"), "a%20%C3%A9%2F");
    // Challenge params: case-insensitive names, and a quoted
    // value containing `realm="..."` must not spoof the field.
    assert_eq!(
        oci_challenge_field("Bearer Realm=\"https://auth.example.com\"", "realm").as_deref(),
        Some("https://auth.example.com")
    );
    assert_eq!(
        oci_challenge_field(
            "Bearer error=\"x realm=\\\"https://evil.example.com\\\"\", realm=\"https://auth.example.com\"",
            "realm"
        )
        .as_deref(),
        Some("https://auth.example.com")
    );
}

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
    // Ring cannot generate RSA/DSA keys: clear error, not a
    // silently wrong key type. (FIPS/aws-lc builds do RSA.)
    #[cfg(not(feature = "fips"))]
    assert!(render(r#"{{ genPrivateKey "rsa" }}"#).is_err());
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
fn go_template_strictness_regressions() {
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
fn adversarial_go_sprig_semantics() {
    // printf: %#o/%#08x prefixes, %.0d, %x on strings, %q on
    // ints, %e/%g exponent forms, star width, %v composites,
    // and Go's MISSING/EXTRA/BADINDEX markers.
    assert_eq!(
        render(r#"{{ printf "%#08x|%#o|%.0d|%x|%q|%e|%.3g|%*d" 255 8 0 "ab" 65 1234567.0 12345.0 5 42 }}"#)
            .unwrap(),
        "0x0000ff|010||6162|'A'|1.234567e+06|1.23e+04|   42"
    );
    assert_eq!(
        render(r#"{{ printf "%v|%v|%v" (dict "b" 2 "a" 1) (list 1 "x") 1000000.0 }}"#).unwrap(),
        "map[a:1 b:2]|[1 x]|1e+06"
    );
    assert_eq!(render(r#"{{ printf "%s" }}"#).unwrap(), "%!s(MISSING)");
    assert_eq!(
        render(r#"{{ printf "hi" 1 }}"#).unwrap(),
        "hi%!(EXTRA int=1)"
    );
    assert_eq!(
        render(r#"{{ printf "%[0]s" "a" }}"#).unwrap(),
        "%!s(BADINDEX)"
    );
    assert_eq!(
        render(r#"{{ printf "%U|%b" 65 5 }}"#).unwrap(),
        "U+0041|101"
    );
    // Date layouts: single-digit fields, fractional seconds,
    // zone offsets; toDate parses a layout, dateModify and
    // dateInZone actually move/convert the instant.
    assert_eq!(
        render(r#"{{ date "2006-1-2 3:4:5 PM" "2026-03-04T15:06:07Z" }}"#).unwrap(),
        "2026-3-4 3:6:7 PM"
    );
    assert_eq!(
        render(r#"{{ date "2006-01-02T15:04:05.000Z07:00" "2026-03-04T15:06:07.123+05:30" }}"#)
            .unwrap(),
        "2026-03-04T15:06:07.123+05:30"
    );
    assert_eq!(
        render(r#"{{ toDate "02 Jan 2006" "04 Mar 2026" | date "2006-01-02" }}"#).unwrap(),
        "2026-03-04"
    );
    assert_eq!(
        render(r#"{{ dateModify "24h" (toDate "2006-01-02" "2026-01-02") | date "2006-01-02" }}"#)
            .unwrap(),
        "2026-01-03"
    );
    assert_eq!(
        render(r#"{{ dateInZone "2006-01-02 15:04" "2026-01-02T03:04:05+05:30" "UTC" }}"#).unwrap(),
        "2026-01-01 21:34"
    );
    assert_eq!(render(r#"{{ durationSec "2h45m" }}"#).unwrap(), "9900");
    assert_eq!(render(r#"{{ duration 90 }}"#).unwrap(), "1m30s");
    assert_eq!(
        render(r#"{{ unixEpoch (toDate "2006-01-02 -0700" "1970-01-02 +0000") }}"#).unwrap(),
        "86400"
    );
    // Regex: RE2 class escapes and \Q..\E in every function,
    // must* errors, regexSplit n=0.
    assert_eq!(
        render(r#"{{ regexReplaceAll "[\w-\.]+" "a-b.c!" "X" }}"#).unwrap(),
        "X!"
    );
    assert_eq!(
        render(r#"{{ regexMatch "\\Qa+b\\E" "a+b" }}"#).unwrap(),
        "true"
    );
    assert_eq!(
        render(r#"{{ regexSplit "," "a,b" 0 | len }}"#).unwrap(),
        "0"
    );
    assert!(render(r#"{{ mustRegexMatch "[" "x" }}"#).is_err());
    assert!(render(r#"{{ mustRegexReplaceAll "[" "x" "y" }}"#).is_err());
    // Semver: prerelease precedence, metadata, spaced
    // operators, partial hyphen ranges, semver fields.
    assert_eq!(
        render(r#"{{ semverCompare ">=1.2.3" "1.2.3-alpha" }}"#).unwrap(),
        "false"
    );
    assert_eq!(
        render(r#"{{ semverCompare ">= 1.2" "1.5.0" }}"#).unwrap(),
        "true"
    );
    assert_eq!(
        render(r#"{{ semverCompare "1.2 - 2.3" "2.3.9" }}"#).unwrap(),
        "true"
    );
    assert_eq!(
        render(r#"{{ (semver "1.2.3-alpha+build").Patch }}/{{ (semver "1.2.3-alpha+build").Prerelease }}/{{ (semver "1.2.3-alpha+build").Metadata }}"#)
            .unwrap(),
        "3/alpha/build"
    );
    // Piped dict/list forms and multi-dict keys.
    assert_eq!(
        render(r#"{{ dict "a" 1 "b" 2 | dig "a" "def" }}"#).unwrap(),
        "1"
    );
    assert_eq!(
        render(r#"{{ dict "a" 1 "b" 2 | omit "a" | toJson }}"#).unwrap(),
        r#"{"b":2}"#
    );
    assert_eq!(
        render(r#"{{ dict "a" 1 "b" 2 | pick "a" | toJson }}"#).unwrap(),
        r#"{"a":1}"#
    );
    assert_eq!(
        render(r#"{{ list 1 2 3 | without 1 | toJson }}"#).unwrap(),
        "[2,3]"
    );
    assert_eq!(
        render(r#"{{ keys (dict "a" 1) (dict "b" 2) | sortAlpha | join "," }}"#).unwrap(),
        "a,b"
    );
    assert_eq!(
        render(r#"{{ list 1 2 3 | slice 1 | toJson }}"#).unwrap(),
        "[2,3]"
    );
    // index/split/quote/cat/print/title Go semantics.
    assert!(render(r#"{{ index (list "a" "b") -1 }}"#).is_err());
    assert!(render(r#"{{ index (list "a") 5 }}"#).is_err());
    assert_eq!(
        render(r#"{{ splitList "" "abc" | join "|" }}"#).unwrap(),
        "a|b|c"
    );
    assert_eq!(render(r#"{{ quote "a" "b" }}"#).unwrap(), r#""a" "b""#);
    assert_eq!(render(r#"{{ cat "a" "" " b " }}"#).unwrap(), "a b");
    assert_eq!(render(r#"{{ print 1 2 }}"#).unwrap(), "1 2");
    assert_eq!(
        render(r#"{{ title "hello-world  foo" }}"#).unwrap(),
        "Hello-World  Foo"
    );
    assert!(render(r#"{{ dict "a" }}"#).is_err());
    // Trim markers need whitespace: {{-3}} is -3.
    assert_eq!(render("{{-3}}").unwrap(), "-3");
    assert_eq!(render("a  {{- 3}}").unwrap(), "a3");
    // Literals: hex/octal/binary/underscores, char literals,
    // \x and octal string escapes.
    assert_eq!(
        render(r#"{{ 0x10 }} {{ 0o17 }} {{ 0b101 }} {{ 1_000 }} {{ 'a' }}"#).unwrap(),
        "16 15 5 1000 97"
    );
    assert_eq!(render(r#"{{ "\x41\101" }}"#).unwrap(), "AA");
    // Numeric kind/type and float printing.
    assert_eq!(
        render(r#"{{ floor 1.9 }} {{ float64 3 }} {{ kindOf 1 }} {{ kindIs "float64" 1 }}"#)
            .unwrap(),
        "1 3 int false"
    );
    assert_eq!(
        render(r#"{{ addf 1.5 2 }} {{ max 1 5 3 }} {{ min 1 5 3 }}"#).unwrap(),
        "3.5 5 1"
    );
    assert_eq!(render(r#"{{ until -3 | toJson }}"#).unwrap(), "[0,-1,-2]");
    assert_eq!(render(r#"{{ seq -3 }}"#).unwrap(), "1 0 -1 -2 -3");
    assert_eq!(
        render(r#"{{ base "/" }} {{ dir "/" }} {{ base "" }}"#).unwrap(),
        "/ / ."
    );
    assert_eq!(render(r#"{{ urlquery "a b&c" }}"#).unwrap(), "a+b%26c");
    assert_eq!(
        render(r#"{{ abbrevboth 3 9 "123456789012" }}"#).unwrap(),
        "123456..."
    );
    // Defines register at parse time (branch not taken, or
    // after the include in a tpl), and block pipelines keep
    // all their arguments.
    assert_eq!(
        render(r#"{{ if false }}{{ define "late" }}L{{ end }}{{ end }}{{ include "late" . }}"#)
            .unwrap(),
        "L"
    );
    assert_eq!(
        render(r#"{{ tpl "{{ include \"x\" . }}{{ define \"x\" }}X{{ end }}" . }}"#).unwrap(),
        "X"
    );
    assert_eq!(
        render(r#"{{ block "blk" dict "a" 1 }}{{ .a }}{{ end }}"#).unwrap(),
        "1"
    );
    assert!(render(r#"{{- $d := dict }}{{ $d.x = 1 }}"#).is_err());
    assert_eq!(
        render(
            r#"{{ hasPrefix "ab" "abc" }} {{ hasSuffix "bc" "abc" }} {{ trimall "$" "$$a$$" }}"#
        )
        .unwrap(),
        "true true a"
    );
}

#[test]
fn include_nil_and_toyaml_block_scalar_checksum_inputs() {
    // #107: inside include, nil renders "<no value>" (so a
    // sha256sum over the include matches upstream); the final
    // top-level manifest strips it.
    let defines = [("x", "a={{ .Values.missing }}b")];
    assert_eq!(
        render_with_defines(r#"{{ include "x" . | len }}"#, &defines).unwrap(),
        "13"
    );
    assert_eq!(
        render_with_defines(r#"{{ include "x" . }}"#, &defines).unwrap(),
        "a=b"
    );
    assert_eq!(render("a={{ .Values.missing }}b").unwrap(), "a=b");
    // toYaml emits literal block scalars for multiline strings,
    // like gopkg.in/yaml.v2, not single-line "\n" escapes.
    assert_eq!(
        render("{{ dict \"key\" \"line1\\nline2\\n\" | toYaml }}").unwrap(),
        "key: |\n  line1\n  line2"
    );
    assert_eq!(
        render("{{ dict \"key\" \"line1\\nline2\" | toYaml }}").unwrap(),
        "key: |-\n  line1\n  line2"
    );
}

#[test]
fn issues_111_116_template_repros() {
    // #111: printf %T and unknown verbs must not panic.
    assert_eq!(render(r#"{{ printf "%T" 42 }}"#).unwrap(), "int");
    assert_eq!(render(r#"{{ printf "%z" 42 }}"#).unwrap(), "%!z(int=42)");
    assert_eq!(render(r#"{{ typeOf 42 }}"#).unwrap(), "int");
    assert_eq!(render(r#"{{ typeIs "int64" 42 }}"#).unwrap(), "true");
    // #111: non-ASCII in date layouts/values must not panic.
    assert!(render(r#"{{ now | date ".000İ" }}"#).is_ok());
    assert!(render(r#"{{ toDate ".000İ" ".000" }}"#).is_ok());
    assert!(render(r#"{{ toDate "Mon 2006" "é 2026" }}"#).is_ok()); // no panic
    // #113: $ rebinds to the include argument (Bitnami common).
    assert_eq!(
        render_with_defines(
            r#"{{ include "x" (dict "Values" (dict "d" (dict "a" 7))) }}"#,
            &[("x", "{{ $.Values.d.a }}")],
        )
        .unwrap(),
        "7"
    );
    // #113: toYaml single-quotes strings containing double
    // quotes so tpl (toYaml .) round-trips.
    let out = render(r#"{{ tpl (toYaml (dict "a" "{{ 1 }}")) . }}"#).unwrap();
    assert!(out.contains("a: '1'"), "{out}");
    let out = render(r#"{{ toYaml (dict "a" "say \"hi\"") }}"#).unwrap();
    assert!(out.contains(r#"a: say "hi""#), "{out}");
    // #113: toString nil is "<nil>".
    assert_eq!(render(r#"{{ toString nil }}"#).unwrap(), "<nil>");
    // #116: round argument order is value, places[, roundOn].
    assert_eq!(render(r#"{{ round 123.555555 3 }}"#).unwrap(), "123.556");
    assert_eq!(render(r#"{{ round 123.555555 2 0.8 }}"#).unwrap(), "123.55");
    // #116: merge fills zero values from sources.
    assert_eq!(
        render(r#"{{ merge (dict "a" "") (dict "a" "b") | toJson }}"#).unwrap(),
        r#"{"a":"b"}"#
    );
    assert_eq!(
        render(r#"{{ merge (dict "a" "x") (dict "a" "b") | toJson }}"#).unwrap(),
        r#"{"a":"x"}"#
    );
    // #116: b64dec preserves binary bytes.
    assert_eq!(
        render(r#"{{ randBytes 16 | b64dec | len }}"#).unwrap(),
        "16"
    );
    assert_eq!(render(r#"{{ b64dec "/w==" | b64enc }}"#).unwrap(), "/w==");
    assert_eq!(
        render(r#"{{ "hello" | b64enc | b64dec }}"#).unwrap(),
        "hello"
    );
    // #116: semver methods.
    assert_eq!(
        render(r#"{{ (semver "1.2.3").IncMinor }}"#).unwrap(),
        "1.3.0"
    );
    assert_eq!(
        render(r#"{{ (semver "1.2.3").IncMajor }}"#).unwrap(),
        "2.0.0"
    );
    assert_eq!(
        render(r#"{{ (semver "1.2.3").Compare (semver "1.2.4") }}"#).unwrap(),
        "-1"
    );
    assert_eq!(
        render(r#"{{ ((semver "1.2.3").SetPrerelease "alpha.1").String }}"#).unwrap(),
        "1.2.3-alpha.1"
    );
    assert_eq!(render(r#"{{ semver "1.2.3" }}"#).unwrap(), "1.2.3");
    // #116: abbrevboth offset/max-width.
    assert_eq!(
        render(r#"{{ abbrevboth 5 10 "1234 5678 9123" }}"#).unwrap(),
        "...5678..."
    );
    // #116: missing Sprig functions.
    assert_eq!(render(r#"{{ maxf 1.5 2.5 }}"#).unwrap(), "2.5");
    assert_eq!(render(r#"{{ minf 1.5 2.5 }}"#).unwrap(), "1.5");
    assert_eq!(render(r#"{{ add1f 1.5 }}"#).unwrap(), "2.5");
    assert_eq!(render(r#"{{ toDecimal "0777" }}"#).unwrap(), "511");
    assert_eq!(
        render(r#"{{ date_in_zone "2006-01-02" "2026-01-02T03:04:05Z" "UTC" }}"#).unwrap(),
        "2026-01-02"
    );
    assert_eq!(
        render("{{ (fromToml \"a = 1\\n[t]\\nb = \\\"x\\\"\\n\").t.b }}").unwrap(),
        "x"
    );
    assert_eq!(
        render(r#"{{ hasKey (fromToml "a = [") "Error" }}"#).unwrap(),
        "true"
    );
    // #116: urlParse has no extra port key; toToml ends with \n.
    assert_eq!(
        render(r#"{{ hasKey (urlParse "https://example.com:8443/x") "port" }}"#).unwrap(),
        "false"
    );
    assert_eq!(
        render(r#"{{ toToml (dict "a" 1) | quote }}"#).unwrap(),
        "\"a = 1\\n\""
    );
    // #116: naive toDate is local time; round-trips through date.
    assert_eq!(
        render(r#"{{ toDate "2006-01-02 15:04" "2026-01-02 03:04" | date "2006-01-02 15:04" }}"#)
            .unwrap(),
        "2026-01-02 03:04"
    );
    // #114: getHostByName never does DNS.
    assert_eq!(render(r#"{{ getHostByName "example.com" }}"#).unwrap(), "");
}

#[test]
fn issues_113_114_chart_repros() {
    let root = crate::fsutil::private_temp_dir("kube-oxide-issues113").unwrap();
    let root = root.path().to_path_buf();
    let write = |rel: &str, content: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    write(
        "Chart.yaml",
        "apiVersion: v2\nname: parent\nversion: 1.0.0\ndependencies:\n  - name: sub\n    version: 1.0.0\n    alias: first\n    import-values:\n      - data\n      - child: cfg.mode\n        parent: importedMode\n  - name: sub\n    version: 1.0.0\n    alias: second\n",
    );
    write(
        "values.yaml",
        "first:\n  msg: one\nsecond:\n  msg: two\nimportedMode: from-parent\n",
    );
    write(
        "templates/_helpers.tpl",
        "{{- define \"shared.labels\" -}}app: shared{{- end -}}",
    );
    write(
        "templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: parent\ndata:\n  importedKey: {{ .Values.importedKey }}\n  importedMode: {{ .Values.importedMode }}\n  firstMsg: {{ .Subcharts.first.Values.msg }}\n  secondMsg: {{ .Subcharts.second.Values.msg }}\n  tplName: {{ .Template.Name }}\n  basePath: {{ .Template.BasePath }}\n  helmVersion: {{ .Capabilities.HelmVersion.Version }}\n  fileGet: {{ .Files.Get \"files/conf.txt\" }}\n  asConfig: |\n{{ .Files.AsConfig | indent 4 }}\n  asSecrets: |\n{{ .Files.AsSecrets | indent 4 }}\n",
    );
    write("files/conf.txt", "hello");
    for alias in ["first", "second"] {
        write(
            &format!("charts/{alias}/Chart.yaml"),
            "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
        );
        write(
            &format!("charts/{alias}/values.yaml"),
            "msg: default\nexports:\n  data:\n    importedKey: imported-yes\ncfg:\n  mode: sub-mode\n",
        );
        write(
            &format!("charts/{alias}/templates/cm.yaml"),
            "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Chart.Name }}-{{ .Values.msg }}\n  labels:\n    {{ include \"shared.labels\" . }}\ndata:\n  tplName: {{ .Template.Name }}\n",
        );
    }
    let chart = load_chart(&root).unwrap();
    // Callers pass chart defaults merged with user values.
    let rendered = render_chart(&chart, "rel", "ns", &chart.values.clone(), 1, false).unwrap();
    let all: String = rendered
        .iter()
        .map(|(path, content)| format!("{path}\n{content}\n"))
        .collect();
    // Alias keys values and .Chart.Name per instance.
    assert!(all.contains("name: first-one"), "{all}");
    assert!(all.contains("name: second-two"), "{all}");
    // Subcharts can include parent defines (#113 kyverno).
    assert!(all.contains("app: shared"), "{all}");
    // import-values: string form and child/parent form; an
    // explicit parent value wins over the imported one.
    assert!(all.contains("importedKey: imported-yes"), "{all}");
    assert!(all.contains("importedMode: from-parent"), "{all}");
    // .Subcharts, .Template, HelmVersion, .Files methods.
    assert!(all.contains("firstMsg: one"), "{all}");
    assert!(all.contains("secondMsg: two"), "{all}");
    assert!(all.contains("tplName: parent/templates/cm.yaml"), "{all}");
    assert!(
        all.contains("tplName: parent/charts/first/templates/cm.yaml"),
        "{all}"
    );
    assert!(all.contains("basePath: parent/templates"), "{all}");
    assert!(all.contains("helmVersion: v3.17.0"), "{all}");
    assert!(all.contains("fileGet: hello"), "{all}");
    assert!(all.contains("conf.txt: hello"), "{all}");
    assert!(all.contains("conf.txt: aGVsbG8="), "{all}");
    let _ = std::fs::remove_dir_all(&root);

    // Library charts are not installable (#114).
    let root = crate::fsutil::private_temp_dir("kube-oxide-library").unwrap();
    let root = root.path().to_path_buf();
    std::fs::create_dir_all(root.join("templates")).unwrap();
    std::fs::write(
        root.join("Chart.yaml"),
        "apiVersion: v2\nname: lib\nversion: 1.0.0\ntype: library\n",
    )
    .unwrap();
    std::fs::write(root.join("values.yaml"), "{}\n").unwrap();
    std::fs::write(root.join("templates/cm.yaml"), "kind: ConfigMap\n").unwrap();
    let chart = load_chart(&root).unwrap();
    let err = render_chart(&chart, "rel", "ns", &json!({}), 1, false)
        .unwrap_err()
        .to_string();
    assert!(err.contains("library charts are not installable"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn issues_130_131_template_regressions() {
    // #131 piped method call on parenthesized receiver.
    assert_eq!(
        render(r#"{{ (semver "1.2.3").Compare (semver "1.2.4") | quote }}"#).unwrap(),
        "\"-1\""
    );
    assert_eq!(
        render(r#"{{ (semver "1.2.3").SetPrerelease "rc.1" | quote }}"#).unwrap(),
        "\"1.2.3-rc.1\""
    );
    // #130 toYaml quoting / block scalars.
    assert_eq!(render(r#"{{ "true" | toYaml }}"#).unwrap(), "\"true\"");
    assert_eq!(render(r#"{{ "false" | toYaml }}"#).unwrap(), "\"false\"");
    assert_eq!(
        render("{{ \"x\\ny\\n\" | toYaml }}").unwrap(),
        "|\n  x\n  y"
    );
    assert_eq!(
        render(r#"{{ "foo \"bar\"" | toYaml }}"#).unwrap(),
        "foo \"bar\""
    );
    // #130 kindIs invalid / sentinel string.
    assert_eq!(render(r#"{{ kindIs "invalid" nil }}"#).unwrap(), "true");
    assert_eq!(
        render(r#"{{ kindIs "invalid" .Values.missing }}"#).unwrap(),
        "true"
    );
    assert_eq!(render(r#"{{ kindIs "invalid" 0 }}"#).unwrap(), "false");
    assert_eq!(
        render(r#"{{ kindIs "string" (b64dec "/w==") }}"#).unwrap(),
        "true"
    );
    // #130 fromYaml trailing / multi-doc: first document wins.
    assert_eq!(
        render("{{ fromYaml \"a: 1\\n---\\n\" | toJson }}").unwrap(),
        "{\"a\":1}"
    );
    assert_eq!(
        render("{{ fromYaml \"a: 1\\n---\\nb: 2\\n\" | toJson }}").unwrap(),
        "{\"a\":1}"
    );
    // #130 tpl $.root nested include.
    let out = render_with_defines(
        r#"{{ include "wrap" (dict "auth" (dict "x" 1) "root" .) }}"#,
        &[
            ("tok", "{{ if .Values.d.a }}ok{{ end }}"),
            (
                "wrap",
                r#"{{ with .auth }}{{ tpl "{{ include \"tok\" . }}" $.root }}{{ end }}"#,
            ),
        ],
    )
    .unwrap();
    assert_eq!(out, "ok");
}
