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

#[test]
fn inplace_set_append_lazy_binding_semantics() {
    // $_ discard binding reads through to the mutated dict;
    // alias sees in-place writes; scope restore drops $_.
    let out = render(
        r#"{{- $d := dict }}{{- range $i := until 3 }}{{- $_ := set $d (printf "k%d" $i) $i }}{{- end }}{{- $_ := set $d "z" 9 }}{{ $_.z }}|{{ $d.k2 }}|{{ len $d }}"#,
    )
    .unwrap();
    assert_eq!(out, "9|2|4");
    let out = render(
        r#"{{- $d := dict "a" 1 }}{{- $e := $d }}{{- $_ := set $d "b" 2 }}{{ $e.b }}:{{ $d.b }}"#,
    )
    .unwrap();
    assert_eq!(out, "2:2");
    // Result binding to another variable is by reference.
    let out = render(
        r#"{{- $d := dict }}{{- $e := set $d "a" 1 }}{{- $_ := set $d "b" 2 }}{{ $e.a }}:{{ $e.b }}"#,
    )
    .unwrap();
    assert_eq!(out, "1:2");
    // Append assigned back, piped item, unset.
    let out = render(
        r#"{{- $l := list }}{{- range $i := until 3 }}{{- $l = append $l $i }}{{- end }}{{- 9 | append $l | len }}:{{ index $l 2 }}"#,
    )
    .unwrap();
    // Note: `9 | append $l` is the generic path (result not
    // assigned); $l itself still has 3 elements.
    assert_eq!(out, "4:2");
    let out =
        render(r#"{{- $d := dict "a" 1 "b" 2 }}{{- $_ := unset $d "a" }}{{ len $d }}:{{ $d.b }}"#)
            .unwrap();
    assert_eq!(out, "1:2");
    // In-place mutation inside include replays to caller once.
    let out = render_with_defines(
        r#"{{- $d := dict }}{{ include "fill" $d }}:{{ len $d }}:{{ $d.k1 }}"#,
        &[(
            "fill",
            r#"{{- range $i := until 3 }}{{- $_ := set $ (printf "k%d" $i) $i }}{{- end }}done"#,
        )],
    )
    .unwrap();
    assert_eq!(out, "done:3:1");
    // Range item variable binds by reference: set through it
    // mutates the source list element.
    let out = render(
        r#"{{- range $item := .Values.items }}{{- $_ := set $item "seen" true }}{{- end }}{{ (index .Values.items 0).seen }}:{{ (index .Values.items 1).seen }}"#,
    )
    .unwrap();
    assert_eq!(out, "true:true");
}

#[test]
fn inplace_merge_subpath_and_generic_semantics() {
    // Statement merge into plain var, dest-wins + overwrite.
    assert_eq!(
        render(r#"{{ $d := dict "a" 1 "n" (dict "x" 1) }}{{ $_ := merge $d (dict "a" 2 "b" 3 "n" (dict "y" 2)) }}{{ $d.a }}/{{ $d.b }}/{{ $d.n.x }}/{{ $d.n.y }}"#).unwrap(),
        "1/3/1/2"
    );
    assert_eq!(
        render(r#"{{ $d := dict "a" 1 }}{{ $_ := mergeOverwrite $d (dict "a" 2) }}{{ $d.a }}"#)
            .unwrap(),
        "2"
    );
    // Piped merge source.
    assert_eq!(
        render(r#"{{ $d := dict "a" 1 }}{{ $_ := dict "b" 2 | merge $d }}{{ $d.b }}"#).unwrap(),
        "2"
    );
    // Subpath destinations: set/append/merge on $d.sub.
    assert_eq!(
        render(r#"{{ $d := dict "sub" (dict) "list" (list 1) }}{{ $_ := set $d.sub "k" "v" }}{{ $_ := append $d.list 2 }}{{ $_ := merge $d.sub (dict "m" 1) }}{{ $d.sub.k }}/{{ $d.sub.m }}/{{ len $d.list }}"#).unwrap(),
        "v/1/2"
    );
    // Generic (non-statement) forms mutate destination too.
    assert_eq!(
        render(r#"{{ $d := dict }}{{ $x := dict "r" (set $d "k" "v") }}{{ $d.k }}/{{ $x.r.k }}"#)
            .unwrap(),
        "v/v"
    );
    assert_eq!(
        render(r#"{{ $d := dict "a" 1 }}{{ $x := merge $d (dict "b" 2) }}{{ $d.b }}/{{ $x.b }}"#)
            .unwrap(),
        "2/2"
    );
    assert_eq!(
        render(r#"{{ $l := list 1 }}{{ $x := append $l 2 }}{{ len $l }}/{{ len $x }}"#).unwrap(),
        "2/2"
    );
    // Alias visibility through subpath merge.
    assert_eq!(
        render(r#"{{ $d := dict "sub" (dict "a" 1) }}{{ $e := $d.sub }}{{ $_ := merge $d.sub (dict "b" 2) }}{{ $e.b }}"#).unwrap(),
        "2"
    );
    // Errors preserved.
    assert!(render(r#"{{ $d := dict }}{{ $_ := merge $d 3 }}"#).is_err());
    assert!(render(r#"{{ $d := dict }}{{ merge $d "x" }}"#).is_err());
}

#[test]
fn lookup_cached_per_render() {
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = calls.clone();
    let _guard = install_lookup(Some(std::sync::Arc::new(move |_, _, _, name| {
        counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(json!({"metadata": {"name": name}}))
    })));
    let out = render(
        r#"{{ (lookup "v1" "ConfigMap" "ns" "a").metadata.name }}{{ (lookup "v1" "ConfigMap" "ns" "a").metadata.name }}{{ (lookup "v1" "ConfigMap" "ns" "b").metadata.name }}"#,
    )
    .unwrap();
    assert_eq!(out, "aab");
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
}

#[test]
fn sprig_size_caps_error_instead_of_silent_clamp() {
    // Silent clamps corrupt output: until 20000 rendered
    // 10000 items, trunc 20000 cut at 10000, repeat/rand*
    // truncated. Exact within budget, error beyond it.
    assert_eq!(render("{{ until 20000 | len }}").unwrap(), "20000");
    assert!(render("{{ until 2000000 | len }}").is_err());
    assert_eq!(render(r#"{{ repeat 2000 "ab" | len }}"#).unwrap(), "4000");
    assert_eq!(render("{{ randAlphaNum 2048 | len }}").unwrap(), "2048");
    assert!(render("{{ randAlphaNum -1 }}").is_err());
    let long = "x".repeat(20_000);
    let template = format!(r#"{{{{ trunc 20000 "{long}" | len }}}}"#);
    assert_eq!(render(&template).unwrap(), "20000");
    let template = format!(r#"{{{{ trunc -20000 "{long}" | len }}}}"#);
    assert_eq!(render(&template).unwrap(), "20000");
    // indent/nindent/wrap/printf had the same silent clamps
    // (200 / 100000 / 100000+10000).
    assert_eq!(render(r#"{{ indent 300 "x" | len }}"#).unwrap(), "301");
    assert_eq!(render(r#"{{ nindent 300 "x" | len }}"#).unwrap(), "302");
    assert!(render(r#"{{ indent 20000000 "x" }}"#).is_err());
    assert_eq!(
        render(r#"{{ wrap 200000 "hello world" }}"#).unwrap(),
        "hello world"
    );
    assert_eq!(
        render(r#"{{ printf "%200000s" "x" | len }}"#).unwrap(),
        "200000"
    );
    assert!(render(r#"{{ printf "%99999999s" "x" }}"#).is_err());
    assert!(render(r#"{{ printf "%.99999999f" 1.5 }}"#).is_err());
    assert_eq!(render(r#"{{ printf "%.20f" 1.5 }}"#).unwrap().len(), 22);
}
