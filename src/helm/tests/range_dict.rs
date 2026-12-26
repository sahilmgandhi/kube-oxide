//! Helm dict/range/set template tests (split from tests.rs, #87).

use super::super::*;
use super::{render, render_with_defines};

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
    dict_aliasing_include();
    dict_aliasing_range_and_detach();
}

fn dict_aliasing_include() {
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
}

fn dict_aliasing_range_and_detach() {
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
