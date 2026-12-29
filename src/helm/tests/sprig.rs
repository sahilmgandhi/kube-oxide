//! Helm Sprig semantics and issue-repro tests (split from tests.rs, #87).

use super::super::*;
use super::{render, render_with_defines};

#[test]
fn adversarial_go_sprig_semantics() {
    sprig_printf_date_regex_semver();
    sprig_dict_index_literals();
}

fn sprig_printf_date_regex_semver() {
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
}

fn sprig_dict_index_literals() {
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

#[test]
fn multi_alias_and_import_values_150() {
    // #150: one charts/redis entry backs two aliases; import
    // parent "." merges at root; grandchild imports propagate up.
    let root = crate::fsutil::private_temp_dir("kube-oxide-150").unwrap();
    let root = root.path().to_path_buf();
    let write = |rel: &str, content: &str| {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    };
    write(
        "Chart.yaml",
        "apiVersion: v2\nname: parent\nversion: 1.0.0\ndependencies:\n  - name: redis\n    version: 1.0.0\n    alias: primary\n    import-values:\n      - child: data\n        parent: \".\"\n  - name: redis\n    version: 1.0.0\n    alias: secondary\n  - name: mid\n    version: 1.0.0\n    import-values:\n      - child: exported\n        parent: fromMid\n",
    );
    write(
        "values.yaml",
        "primary:\n  msg: one\nsecondary:\n  msg: two\n",
    );
    write(
        "templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: parent\ndata:\n  importedRoot: {{ .Values.importedRoot }}\n  fromMid: {{ .Values.fromMid.val }}\n",
    );
    write(
        "charts/redis/Chart.yaml",
        "apiVersion: v2\nname: redis\nversion: 1.0.0\n",
    );
    write(
        "charts/redis/values.yaml",
        "msg: default\ndata:\n  importedRoot: yes-imported\n",
    );
    write(
        "charts/redis/templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: {{ .Chart.Name }}-{{ .Values.msg }}\n",
    );
    write(
        "charts/mid/Chart.yaml",
        "apiVersion: v2\nname: mid\nversion: 1.0.0\ndependencies:\n  - name: leaf\n    version: 1.0.0\n    import-values:\n      - child: deep\n        parent: exported\n",
    );
    write("charts/mid/values.yaml", "{}\n");
    write(
        "charts/mid/templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: mid\ndata:\n  exported: {{ .Values.exported.val }}\n",
    );
    write(
        "charts/mid/charts/leaf/Chart.yaml",
        "apiVersion: v2\nname: leaf\nversion: 1.0.0\n",
    );
    write(
        "charts/mid/charts/leaf/values.yaml",
        "deep:\n  val: deep-yes\n",
    );
    write(
        "charts/mid/charts/leaf/templates/cm.yaml",
        "apiVersion: v1\nkind: ConfigMap\nmetadata:\n  name: leaf\n",
    );
    let chart = load_chart(&root).unwrap();
    let rendered = render_chart(&chart, "rel", "ns", &chart.values.clone(), 1, false).unwrap();
    let all: String = rendered
        .iter()
        .map(|(path, content)| format!("{path}\n{content}\n"))
        .collect();
    assert!(all.contains("name: primary-one"), "{all}");
    assert!(all.contains("name: secondary-two"), "{all}");
    assert!(all.contains("importedRoot: yes-imported"), "{all}");
    assert!(all.contains("fromMid: deep-yes"), "{all}");
    assert!(all.contains("exported: deep-yes"), "{all}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn subchart_schema_and_malformed_schema_150() {
    let root = crate::fsutil::private_temp_dir("kube-oxide-150-schema").unwrap();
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
    write("values.yaml", "sub:\n  port: notanint\n");
    write("templates/cm.yaml", "kind: ConfigMap\n");
    write(
        "charts/sub/Chart.yaml",
        "apiVersion: v2\nname: sub\nversion: 1.0.0\n",
    );
    write("charts/sub/values.yaml", "port: 80\n");
    write(
        "charts/sub/values.schema.json",
        r##"{"$defs":{"port":{"type":"integer"}},"type":"object","properties":{"port":{"$ref":"#/$defs/port"}}}"##,
    );
    write("charts/sub/templates/cm.yaml", "kind: ConfigMap\n");
    let chart = load_chart(&root).unwrap();
    let failures = validate_chart_schemas(&chart, &chart.values).unwrap();
    assert_eq!(failures.len(), 1, "{failures:?}");
    assert_eq!(failures[0].0, "sub");
    // Malformed schema fails chart load, not silently skipped.
    write("values.schema.json", "{not json");
    let err = load_chart(&root).unwrap_err().to_string();
    assert!(err.contains("values.schema.json"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn issue_151_template_sprig_parity() {
    // 1. YAML/JSON-loaded numbers are Go float64.
    assert_eq!(
        render(r#"{{ $v := fromYaml "port: 8080" }}{{ printf "%.0f" $v.port }} {{ kindIs "float64" $v.port }} {{ typeOf $v.port }}"#).unwrap(),
        "8080 true float64"
    );
    assert_eq!(
        render(r#"{{ $v := fromJson "{\"port\": 8080}" }}{{ printf "%.0f" $v.port }} {{ kindIs "float64" $v.port }}"#).unwrap(),
        "8080 true"
    );
    // Template integer literals stay int.
    assert_eq!(
        render(r#"{{ printf "%d" 3 }} {{ kindIs "float64" 3 }}"#).unwrap(),
        "3 false"
    );
    // 2. semverCompare prerelease + invalid constraint.
    assert_eq!(
        render(r#"{{ semverCompare ">=1.0.0" "1.2.0-alpha.1" }}"#).unwrap(),
        "false"
    );
    assert_eq!(
        render(r#"{{ semverCompare "<1.25.0" "1.25.0-rc.1" }}"#).unwrap(),
        "false"
    );
    assert_eq!(
        render(r#"{{ semverCompare "*" "1.2.0-alpha.1" }}"#).unwrap(),
        "false"
    );
    assert_eq!(
        render(r#"{{ semverCompare ">=1.2.0-alpha.1" "1.2.0-alpha.2" }}"#).unwrap(),
        "true"
    );
    assert_eq!(
        render(r#"{{ semverCompare ">=1.2.0-0" "1.5.0-alpha.1" }}"#).unwrap(),
        "true"
    );
    assert!(render(r#"{{ semverCompare "bogus" "1.0.0" }}"#).is_err());
    assert!(render(r#"{{ semverCompare ">=1.0.0" "bogus" }}"#).is_err());
    // 3. else with + block override.
    assert_eq!(
        render(
            r#"{{ with .Values.missing }}A{{ else with .Values.d }}B{{ .a }}{{ else }}C{{ end }}"#
        )
        .unwrap(),
        "B1"
    );
    assert_eq!(
        render_with_defines(
            r#"{{ block "msg" . }}default{{ end }}"#,
            &[("msg", "custom")]
        )
        .unwrap(),
        "custom"
    );
    assert_eq!(
        render(r#"{{ block "msg2" . }}default{{ end }}"#).unwrap(),
        "default"
    );
    // 4. Missing functions.
    assert_eq!(
        render(r#"{{ html "<a>&'\"" }}"#).unwrap(),
        "&lt;a&gt;&amp;&#39;&#34;"
    );
    assert_eq!(
        render(r#"{{ js "a'b<c>" }}"#).unwrap(),
        r"a\'b\u003Cc\u003E"
    );
    assert_eq!(render(r#"{{ call "upper" "abc" }}"#).unwrap(), "ABC");
    assert_eq!(
        render(r#"{{ dict "a" (list 1 2) | toYamlPretty }}"#).unwrap(),
        "a:\n  - 1\n  - 2"
    );
    assert_eq!(
        render(r#"{{ dict "a" 1 | mustToToml }}"#).unwrap(),
        "a = 1\n"
    );
    assert_eq!(
        render(r#"{{ dict "a" "<b>" | toPrettyRawJson }}"#).unwrap(),
        "{\n  \"a\": \"<b>\"\n}"
    );
    assert_eq!(
        render(r#"{{ dict "a" "<b>" | mustToPrettyRawJson }}"#).unwrap(),
        "{\n  \"a\": \"<b>\"\n}"
    );
    assert_eq!(
        render(r#"{{ mustToDuration "2h30m" }}"#).unwrap(),
        "2h30m0s"
    );
    assert_eq!(render(r#"{{ mustToDuration "1.5" }}"#).unwrap(), "1.5s");
    assert!(render(r#"{{ mustToDuration "bogus" }}"#).is_err());
    assert_eq!(
        render(r#"{{ mustToDuration "36h" | durationDays }}"#).unwrap(),
        "1.5"
    );
    assert_eq!(
        render(r#"{{ mustToDuration "90m" | durationHours }}"#).unwrap(),
        "1.5"
    );
    assert_eq!(
        render(r#"{{ mustToDuration "1s" | durationMilliseconds }}"#).unwrap(),
        "1000"
    );
    assert_eq!(
        render(r#"{{ durationRoundTo "1h15m30s" "10m" }}"#).unwrap(),
        "1h20m0s"
    );
    assert_eq!(
        render(r#"{{ durationTruncateTo "1h15m30s" "10m" }}"#).unwrap(),
        "1h10m0s"
    );
    // AES round-trip + Sprig known ciphertext decrypts.
    assert_eq!(
        render(r#"{{ encryptAES "secretkey" "plaintext" | decryptAES "secretkey" }}"#).unwrap(),
        "plaintext"
    );
    assert_eq!(
        render(r#"{{ "30tEfhuJSVRhpG97XCuWgz2okj7L8vQ1s6V9zVUPeDQ=" | decryptAES "secretkey" }}"#)
            .unwrap(),
        "plaintext"
    );
    // 5. Sentinel leak + cross-numeric equality.
    for f in [
        "toJson",
        "toPrettyJson",
        "mustToPrettyJson",
        "toRawJson",
        "mustToRawJson",
        "toPrettyRawJson",
    ] {
        let out = render(&format!(r#"{{{{ b64dec "/w==" | {f} }}}}"#)).unwrap();
        assert!(!out.contains("__kube_oxide_bytes_b64__"), "{f}: {out}");
    }
    assert_eq!(render(r#"{{ has 1 (list 1.0) }}"#).unwrap(), "true");
    assert_eq!(render(r#"{{ list 1 1.0 2 | uniq | len }}"#).unwrap(), "2");
    assert_eq!(
        render(r#"{{ deepEqual (list 1) (list 1.0) }}"#).unwrap(),
        "true"
    );
}

#[test]
fn audit_batch34_helm() {
    // Quoted '=' in a pipeline is not an assignment.
    assert_eq!(render(r#"{{ "a=b" | replace "=" "-" }}"#).unwrap(), "a-b");
    assert_eq!(
        render(r#"{{ $.Values.x | replace "=" "-" }}"#).unwrap_or_default(),
        ""
    );
    // Piped method argument.
    assert_eq!(
        render(r#"{{ "v1" | .Capabilities.APIVersions.Has }}"#).unwrap(),
        render(r#"{{ .Capabilities.APIVersions.Has "v1" }}"#).unwrap()
    );
    // Float-valued numeric args (YAML numbers decode as float64).
    assert_eq!(render(r#"{{ trunc 3.0 "abcdef" }}"#).unwrap(), "abc");
    assert_eq!(render(r#"{{ indent 2.0 "x" }}"#).unwrap(), "  x");
    assert_eq!(render(r#"{{ abbrev 5.0 "abcdefgh" }}"#).unwrap(), "ab...");
    // Self-shadowing declaration reads the outer variable.
    assert_eq!(
        render(r#"{{ $x := 1 }}{{ if $x := $x }}{{ $x }}{{ end }}"#).unwrap(),
        "1"
    );
    assert_eq!(
        render(r#"{{ $x := 2 }}{{ with $x := $x }}{{ . }}{{ end }}"#).unwrap(),
        "2"
    );
    // toYaml quoting / escapes / nested sentinel.
    let out = render(r#"{{ dict "a" "y" "b" "0o755" "c" "---" | toYaml }}"#).unwrap();
    assert!(out.contains("a: \"y\""), "{out}");
    assert!(out.contains("b: \"0o755\""), "{out}");
    assert!(out.contains("c: \"---\""), "{out}");
    let out = render("{{ dict \"a\" (b64dec \"/w==\") | toYaml }}").unwrap();
    assert!(!out.contains("__kube_oxide"), "{out}");
    // Deep TOML errors instead of stack overflow.
    let deep = format!("a = {}", "[".repeat(500));
    assert!(render(&format!(r#"{{{{ hasKey (fromToml "{deep}") "Error" }}}}"#)).unwrap() == "true");
}

#[test]
fn dispatch_guards_accept_every_match_arm_170() {
    // Exact #170 repro (kube-prometheus-stack): the three
    // regexReplaceAll variants were implemented but dropped by
    // the eval_call_fns2_b dispatch guard. Literal forms must
    // not expand $1; the non-literal form must.
    assert_eq!(
        render(r#"{{ mustRegexReplaceAll "(a+)" "aa b" "[$1]" }}"#).unwrap(),
        "[aa] b"
    );
    assert_eq!(
        render(r#"{{ regexReplaceAllLiteral "(a+)" "aa b" "[$1]" }}"#).unwrap(),
        "[$1] b"
    );
    assert_eq!(
        render(r#"{{ mustRegexReplaceAllLiteral "(a+)" "aa b" "[$1]" }}"#).unwrap(),
        "[$1] b"
    );
    // Same audit found durationWeeks dropped by eval_call_fns4_c.
    assert_eq!(render(r#"{{ durationWeeks "336h" }}"#).unwrap(), "2");

    // Meta-test: every top-level `match head` arm in a guarded
    // dispatch group must be accepted by that group's guard, so
    // a future guard edit cannot silently drop a function again.
    for source in [
        include_str!("../eval.rs"),
        include_str!("../eval_fns2.rs"),
        include_str!("../eval_extra.rs"),
    ] {
        let mut rest = source;
        while let Some(at) = rest.find("// Dispatch guard") {
            rest = &rest[at..];
            let guard_end = rest
                .find("return Ok(None);")
                .expect("dispatch guard returns None");
            let guard = &rest[..guard_end];
            let quoted = |text: &str| -> Vec<String> {
                text.split('"')
                    .skip(1)
                    .step_by(2)
                    .map(str::to_string)
                    .collect()
            };
            let guard_names = quoted(guard);
            let after = &rest[guard_end..];
            let match_at = after.find("match head {").expect("guarded match head");
            let body = &after[match_at..];
            let body_end = body
                .find("\n            _ => return Ok(None),")
                .expect("match head fallback arm");
            for line in body[..body_end].lines() {
                // Top-level arms sit at 12-space indent; nested
                // matches are deeper and are not dispatch heads.
                let arm = line
                    .strip_prefix("            ")
                    .filter(|l| l.starts_with('"') || l.starts_with("| \""));
                if let Some(arm) = arm {
                    let pattern = arm.split("=>").next().unwrap_or(arm);
                    for name in quoted(pattern) {
                        assert!(
                            guard_names.contains(&name),
                            "dispatch guard drops implemented function {name:?}"
                        );
                    }
                }
            }
            rest = &after[match_at + body_end..];
        }
    }
}
