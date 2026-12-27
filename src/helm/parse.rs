// SPDX-License-Identifier: Apache-2.0
//! Go-template tokenizer/parser (split from helm.rs, #87).

use super::*;

// ---- Go template subset ----

#[derive(Debug, Clone)]
pub(crate) enum Node {
    Text(String),
    Action(String),
    If {
        cond: String,
        then: Vec<Node>,
        els: Vec<Node>,
    },
    Range {
        expr: String,
        body: Vec<Node>,
        els: Vec<Node>,
    },
    With {
        expr: String,
        body: Vec<Node>,
        els: Vec<Node>,
    },
    Define {
        name: String,
        body: Vec<Node>,
    },
    /// `{{block}}` default body: registers only when no
    /// `{{define}}` override exists (#151).
    BlockDefault {
        name: String,
        body: Vec<Node>,
    },
}

pub(crate) fn find_action_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = 0;
    let mut in_string = false;
    let mut in_raw = false;
    let mut in_char = false;
    while i + 1 < bytes.len() {
        match bytes[i] {
            b'`' if !in_string && !in_char => in_raw = !in_raw,
            b'\'' if !in_string && !in_raw => {
                let mut backslashes = 0;
                let mut j = i;
                while j > 0 && bytes[j - 1] == b'\\' {
                    backslashes += 1;
                    j -= 1;
                }
                if backslashes % 2 == 0 {
                    in_char.toggle();
                }
            }
            b'"' if !in_raw && !in_char => {
                let mut backslashes = 0;
                let mut j = i;
                while j > 0 && bytes[j - 1] == b'\\' {
                    backslashes += 1;
                    j -= 1;
                }
                if backslashes % 2 == 0 {
                    in_string.toggle();
                }
            }
            b'}' if !in_string && !in_raw && !in_char && bytes[i + 1] == b'}' => return Some(i),
            _ => {}
        }
        i += 1;
    }
    None
}

pub(crate) fn tokenize(template: &str) -> Vec<(bool, String, bool, bool)> {
    // (is_action, content, trim_left, trim_right)
    let mut out = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{") {
        if start > 0 {
            out.push((false, rest[..start].to_string(), false, false));
        }
        let after = &rest[start + 2..];
        // A trim marker is "- " (dash + whitespace): {{-3}} is
        // the number -3, not a trimmed 3.
        let trim_left = after.len() > 1
            && after.starts_with('-')
            && after[1..].starts_with([' ', '\t', '\r', '\n']);
        let after = if trim_left { &after[1..] } else { after };
        // Comment action: {{/* ... */}}, {{- /* ... {{- if }} ... */ -}}.
        // The body may contain whole actions (bitnami helpers document
        // usage inside comments), so it ends at the first `*/`
        // followed by an optional trim marker and `}}`, not at the
        // first `}}`.
        let probe = after.trim_start_matches([' ', '\t']);
        if let Some(comment) = probe.strip_prefix("/*")
            && let Some(close) = comment.find("*/")
        {
            let tail = comment[close + 2..].trim_start_matches([' ', '\t', '\r', '\n']);
            let (trim_right, tail) = match tail.strip_prefix('-') {
                Some(tail) => (true, tail),
                None => (false, tail),
            };
            if let Some(tail) = tail.strip_prefix("}}") {
                out.push((true, "/* */".to_string(), trim_left, trim_right));
                rest = if trim_right {
                    tail.trim_start_matches([' ', '\t', '\r', '\n'])
                } else {
                    tail
                };
                continue;
            }
        }
        let Some(end) = find_action_end(after) else {
            out.push((
                true,
                "fail \"unclosed action\"".to_string(),
                trim_left,
                false,
            ));
            return out;
        };
        let mut action = &after[..end];
        // Likewise " -}}" needs whitespace before the dash.
        let trim_right = action.len() > 1
            && action.ends_with('-')
            && action[..action.len() - 1].ends_with([' ', '\t', '\r', '\n']);
        if trim_right {
            action = &action[..action.len() - 1];
        }
        out.push((true, action.trim().to_string(), trim_left, trim_right));
        rest = &after[end + 2..];
        if trim_right {
            rest = rest.trim_start_matches([' ', '\t', '\r', '\n']);
        }
    }
    if !rest.is_empty() {
        out.push((false, rest.to_string(), false, false));
    }
    // apply trim_left to preceding text
    for i in 0..out.len() {
        if out[i].0 && out[i].2 && i > 0 && !out[i - 1].0 {
            let trimmed = out[i - 1].1.trim_end().to_string();
            out[i - 1].1 = trimmed;
        }
    }
    out
}

/// Split a leading Go-template keyword from its argument. The
/// keyword need not be followed by whitespace: `{{with.Values.x}}`,
/// `{{if.Values.x}}` and `{{else if.Values.x}}` are valid, while a
/// function whose name merely starts with a keyword (`withValue`)
/// is not one.
pub(crate) fn keyword_split<'a>(content: &'a str, keyword: &str) -> Option<&'a str> {
    let rest = content.strip_prefix(keyword)?;
    match rest.chars().next() {
        None => Some(rest),
        Some(c) if c.is_ascii_alphanumeric() || c == '_' => None,
        Some(_) => Some(rest.trim_start()),
    }
}

fn parse_else_depth(
    tokens: &[(bool, String, bool, bool)],
    pos: &mut usize,
    terminator: Option<String>,
    depth: usize,
) -> Vec<Node> {
    // An else-if chain recurses here once per branch (and again
    // in the renderer); cap it like block nesting.
    if depth > 100 {
        return vec![Node::Action(
            "fail \"template nesting too deep\"".to_string(),
        )];
    }
    let Some(term) = terminator.as_deref() else {
        return Vec::new();
    };
    if let Some(rest) = keyword_split(term, "end") {
        if rest.trim().is_empty() {
            return Vec::new();
        }
        return vec![Node::Action(
            "fail \"unexpected argument after end\"".to_string(),
        )];
    }
    let Some(rest) = keyword_split(term, "else") else {
        return Vec::new();
    };
    if !rest.trim().is_empty()
        && keyword_split(rest, "if").is_none()
        && keyword_split(rest, "with").is_none()
    {
        return vec![Node::Action(
            "fail \"unexpected argument after else\"".to_string(),
        )];
    }
    if let Some(cond) = keyword_split(rest, "if") {
        let cond = cond.to_string();
        let (then, term2) = parse_nodes_depth(tokens, pos, depth);
        if term2.is_none() {
            return vec![Node::Action(
                "fail \"unexpected EOF: unclosed if\"".to_string(),
            )];
        }
        let els = parse_else_depth(tokens, pos, term2, depth + 1);
        vec![Node::If { cond, then, els }]
    } else if let Some(expr) = keyword_split(rest, "with") {
        // Go: {{with .A}}..{{else with .B}}..{{end}} (#151).
        let expr = expr.to_string();
        let (body, term2) = parse_nodes_depth(tokens, pos, depth);
        if term2.is_none() {
            return vec![Node::Action(
                "fail \"unexpected EOF: unclosed with\"".to_string(),
            )];
        }
        let els = parse_else_depth(tokens, pos, term2, depth + 1);
        vec![Node::With { expr, body, els }]
    } else {
        let (els, terminator) = parse_nodes_depth(tokens, pos, depth);
        if terminator.is_none() {
            return vec![Node::Action(
                "fail \"unexpected EOF: unclosed else\"".to_string(),
            )];
        }
        els
    }
}

pub(crate) fn parse_nodes(
    tokens: &[(bool, String, bool, bool)],
    pos: &mut usize,
) -> (Vec<Node>, Option<String>) {
    parse_nodes_depth(tokens, pos, 0)
}

fn parse_nodes_depth(
    tokens: &[(bool, String, bool, bool)],
    pos: &mut usize,
    depth: usize,
) -> (Vec<Node>, Option<String>) {
    // Deeply nested blocks recurse in both parser and renderer;
    // a hostile chart must error, not overflow the stack.
    if depth > 100 {
        return (
            vec![Node::Action(
                "fail \"template nesting too deep\"".to_string(),
            )],
            None,
        );
    }
    let mut nodes = Vec::new();
    while *pos < tokens.len() {
        let (is_action, content, _, _) = &tokens[*pos];
        if !is_action {
            nodes.push(Node::Text(content.clone()));
            *pos += 1;
            continue;
        }
        if keyword_split(content, "end").is_some() || keyword_split(content, "else").is_some() {
            *pos += 1;
            return (nodes, Some(content.clone()));
        }
        let block = ["if", "range", "with"]
            .into_iter()
            .find_map(|keyword| keyword_split(content, keyword).map(|rest| (keyword, rest)));
        if let Some((keyword, expr)) = block {
            let expr = expr.to_string();
            *pos += 1;
            let (body, terminator) = parse_nodes_depth(tokens, pos, depth + 1);
            if terminator.is_none() {
                // Unclosed block: Go templates fail to parse; do
                // not silently render the partial body.
                nodes.push(Node::Action(format!(
                    "fail \"unexpected EOF: unclosed {keyword}\""
                )));
                break;
            }
            let els = parse_else_depth(tokens, pos, terminator, depth + 1);
            nodes.push(match keyword {
                "if" => Node::If {
                    cond: expr,
                    then: body,
                    els,
                },
                "range" => Node::Range { expr, body, els },
                _ => Node::With { expr, body, els },
            });
        } else if let Some(rest) = keyword_split(content, "define") {
            let name = match literal_string(rest.trim()) {
                Some(name) => name,
                None => {
                    nodes.push(Node::Action(
                        "fail \"define requires a quoted template name\"".to_string(),
                    ));
                    *pos += 1;
                    continue;
                }
            };
            *pos += 1;
            let (body, terminator) = parse_nodes_depth(tokens, pos, depth + 1);
            if terminator.is_none() {
                nodes.push(Node::Action(
                    "fail \"unexpected EOF: unclosed define\"".to_string(),
                ));
                break;
            }
            nodes.push(Node::Define { name, body });
        } else if let Some(rest) = keyword_split(content, "block") {
            // {{block "name" pipeline}}body{{end}}: define + execute.
            let parts = split_args(rest);
            let name = parts
                .first()
                .map(|part| part.trim_matches('"').to_string())
                .unwrap_or_default();
            // The pipeline is everything after the name, not
            // just its first atom: {{block "x" dict "a" 1}}.
            let pipeline_owned = if parts.len() > 1 {
                parts[1..].join(" ")
            } else {
                ".".to_string()
            };
            let pipeline = pipeline_owned.as_str();
            *pos += 1;
            let (body, terminator) = parse_nodes_depth(tokens, pos, depth + 1);
            if terminator.is_none() {
                nodes.push(Node::Action(
                    "fail \"unexpected EOF: unclosed block\"".to_string(),
                ));
                break;
            }
            nodes.push(Node::BlockDefault {
                name: name.clone(),
                body,
            });
            nodes.push(Node::Action(format!("include \"{name}\" ({pipeline})")));
        } else if let Some(rest) = keyword_split(content, "template") {
            // Normalize {{template"name" .}} for split_args.
            nodes.push(Node::Action(format!("template {rest}")));
            *pos += 1;
        } else {
            nodes.push(Node::Action(content.clone()));
            *pos += 1;
        }
    }
    (nodes, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokenize_splits_text_and_actions() {
        let toks = tokenize("a {{ .Values.x }} b");
        assert_eq!(toks.len(), 3);
        assert!(!toks[0].0 && toks[0].1 == "a ");
        assert!(toks[1].0 && toks[1].1.contains(".Values.x"));
        assert!(!toks[2].0 && toks[2].1 == " b");
        assert_eq!(keyword_split("if .x", "if"), Some(".x"));
        assert_eq!(keyword_split("iffy", "if"), None);
    }
}
