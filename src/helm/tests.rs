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

mod chart_and_strictness;
mod oci;
mod range_dict;
mod sprig;
mod template_regressions;
