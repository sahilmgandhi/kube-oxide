use super::*;

struct TomlParser {
    chars: Vec<char>,
    pos: usize,
    depth: usize,
}
impl TomlParser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }
    fn bump(&mut self) -> Option<char> {
        let c = self.peek();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }
    fn skip_ws_comments(&mut self, newlines: bool) {
        loop {
            match self.peek() {
                Some(c) if c == ' ' || c == '\t' || c == '\r' => {
                    self.pos += 1;
                }
                Some('\n') if newlines => {
                    self.pos += 1;
                }
                Some('#') => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }
    fn expect(&mut self, want: char) -> std::result::Result<(), String> {
        self.skip_ws_comments(false);
        if self.bump() == Some(want) {
            Ok(())
        } else {
            Err(format!("expected {want:?} in TOML"))
        }
    }
    fn key(&mut self) -> std::result::Result<Vec<String>, String> {
        let mut parts = Vec::new();
        loop {
            self.skip_ws_comments(false);
            let part = match self.peek() {
                Some('"') | Some('\'') => match self.string()? {
                    Value::String(s) => s,
                    _ => unreachable!(),
                },
                _ => {
                    let start = self.pos;
                    while self
                        .peek()
                        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                    {
                        self.pos += 1;
                    }
                    if self.pos == start {
                        return Err("expected a key in TOML".into());
                    }
                    self.chars[start..self.pos].iter().collect()
                }
            };
            parts.push(part);
            if parts.len() > 128 {
                return Err("TOML key too deep".into());
            }
            self.skip_ws_comments(false);
            if self.peek() == Some('.') {
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok(parts)
    }
    fn string(&mut self) -> std::result::Result<Value, String> {
        let quote = self.bump().ok_or("unterminated TOML string")?;
        let multiline = self.chars[self.pos..].starts_with(&[quote, quote]);
        if multiline {
            self.pos += 2;
            if self.peek() == Some('\n') {
                self.pos += 1;
            }
        }
        let mut out = String::new();
        loop {
            let Some(c) = self.bump() else {
                return Err("unterminated TOML string".into());
            };
            if c == quote {
                if multiline {
                    if self.chars[self.pos..].starts_with(&[quote, quote]) {
                        self.pos += 2;
                        break;
                    }
                    out.push(c);
                } else {
                    break;
                }
            } else if c == '\\' && quote == '"' {
                match self.bump() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('r') => out.push('\r'),
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('u') => {
                        let hex: String = (0..4).filter_map(|_| self.bump()).collect();
                        let code = u32::from_str_radix(&hex, 16)
                            .map_err(|_| "bad TOML unicode escape".to_string())?;
                        out.push(char::from_u32(code).unwrap_or('\u{fffd}'));
                    }
                    Some('\n') if multiline => {
                        // Line-ending backslash trims whitespace.
                        self.skip_ws_comments(true);
                    }
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => return Err("unterminated TOML string".into()),
                }
            } else if c == '\n' && !multiline {
                return Err("unterminated TOML string".into());
            } else {
                out.push(c);
            }
        }
        Ok(Value::String(out))
    }
    fn value(&mut self) -> std::result::Result<Value, String> {
        self.depth += 1;
        if self.depth > 128 {
            self.depth -= 1;
            return Err("TOML nesting too deep".into());
        }
        let result = self.value_inner();
        self.depth -= 1;
        result
    }
    fn value_inner(&mut self) -> std::result::Result<Value, String> {
        self.skip_ws_comments(false);
        match self.peek() {
            Some('"') | Some('\'') => self.string(),
            Some('[') => {
                self.pos += 1;
                let mut items = Vec::new();
                loop {
                    self.skip_ws_comments(true);
                    if self.peek() == Some(']') {
                        self.pos += 1;
                        break;
                    }
                    items.push(self.value()?);
                    self.skip_ws_comments(true);
                    if self.peek() == Some(',') {
                        self.pos += 1;
                    } else if self.peek() == Some(']') {
                        self.pos += 1;
                        break;
                    } else {
                        return Err("expected ',' or ']' in TOML array".into());
                    }
                }
                Ok(Value::Array(items))
            }
            Some('{') => {
                self.pos += 1;
                let mut map = serde_json::Map::new();
                loop {
                    self.skip_ws_comments(true);
                    if self.peek() == Some('}') {
                        self.pos += 1;
                        break;
                    }
                    let keys = self.key()?;
                    self.expect('=')?;
                    let val = self.value()?;
                    insert_path(&mut map, &keys, val);
                    self.skip_ws_comments(true);
                    if self.peek() == Some(',') {
                        self.pos += 1;
                    } else if self.peek() == Some('}') {
                        self.pos += 1;
                        break;
                    } else {
                        return Err("expected ',' or '}' in TOML inline table".into());
                    }
                }
                Ok(Value::Object(map))
            }
            Some(_) => {
                let start = self.pos;
                while self
                    .peek()
                    .is_some_and(|c| !matches!(c, ',' | ']' | '}' | '#' | '\n'))
                {
                    self.pos += 1;
                }
                let token: String = self.chars[start..self.pos]
                    .iter()
                    .collect::<String>()
                    .trim()
                    .to_string();
                parse_toml_scalar(&token)
            }
            None => Err("expected a value in TOML".into()),
        }
    }
}
fn insert_path(map: &mut serde_json::Map<String, Value>, keys: &[String], val: Value) {
    if keys.len() == 1 {
        map.insert(keys[0].clone(), val);
        return;
    }
    let entry = map
        .entry(keys[0].clone())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(serde_json::Map::new());
    }
    insert_path(entry.as_object_mut().unwrap(), &keys[1..], val);
}
fn parse_toml_scalar(token: &str) -> std::result::Result<Value, String> {
    match token {
        "true" => return Ok(Value::Bool(true)),
        "false" => return Ok(Value::Bool(false)),
        "inf" | "+inf" => return Ok(json!(f64::INFINITY)),
        "-inf" => return Ok(json!(f64::NEG_INFINITY)),
        "nan" | "+nan" | "-nan" => return Ok(Value::Null),
        _ => {}
    }
    let cleaned = token.replace('_', "");
    for (prefix, radix) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if let Some(digits) = cleaned.strip_prefix(prefix) {
            return i64::from_str_radix(digits, radix)
                .map(|n| json!(n))
                .map_err(|_| format!("invalid TOML integer {token:?}"));
        }
    }
    if let Ok(n) = cleaned.parse::<i64>() {
        return Ok(json!(n));
    }
    if cleaned
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || c == '+' || c == '-')
        && cleaned
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
        && let Ok(f) = cleaned.parse::<f64>()
    {
        return Ok(json!(f));
    }
    // Datetimes and anything else stay strings, as Go's
    // map[string]interface{} decode would type them time.Time;
    // charts compare/print them textually.
    if token.is_empty() {
        return Err("expected a value in TOML".into());
    }
    Ok(Value::String(token.to_string()))
}

/// Minimal TOML parser for Sprig `fromToml` (#116): tables,
/// array tables, dotted/quoted keys, strings (basic/literal,
/// multiline), integers, floats, booleans, arrays, inline
/// tables, and datetimes (kept as strings).
pub(crate) fn parse_toml(text: &str) -> std::result::Result<Value, String> {
    let mut parser = TomlParser {
        chars: text.chars().collect(),
        pos: 0,
        depth: 0,
    };
    let mut root = serde_json::Map::new();
    let mut table_path: Vec<String> = Vec::new();
    loop {
        parser.skip_ws_comments(true);
        let Some(c) = parser.peek() else { break };
        if c == '[' {
            let array_table = parser.chars[parser.pos..].starts_with(&['[', '[']);
            parser.pos += if array_table { 2 } else { 1 };
            table_path = parser.key()?;
            if array_table {
                parser.expect(']')?;
                parser.expect(']')?;
                // Append a fresh object at the array-table path.
                fn append_table(map: &mut serde_json::Map<String, Value>, keys: &[String]) {
                    if keys.len() == 1 {
                        let entry = map
                            .entry(keys[0].clone())
                            .or_insert_with(|| Value::Array(Vec::new()));
                        if !entry.is_array() {
                            *entry = Value::Array(Vec::new());
                        }
                        entry
                            .as_array_mut()
                            .unwrap()
                            .push(Value::Object(serde_json::Map::new()));
                        return;
                    }
                    let entry = map
                        .entry(keys[0].clone())
                        .or_insert_with(|| Value::Object(serde_json::Map::new()));
                    if !entry.is_object() {
                        *entry = Value::Object(serde_json::Map::new());
                    }
                    append_table(entry.as_object_mut().unwrap(), &keys[1..]);
                }
                append_table(&mut root, &table_path);
            } else {
                parser.expect(']')?;
            }
        } else {
            let keys = parser.key()?;
            parser.expect('=')?;
            let val = parser.value()?;
            let mut full = table_path.clone();
            full.extend(keys);
            // Insert, descending into the last array-table element
            // when the table path crosses one.
            fn insert_full(map: &mut serde_json::Map<String, Value>, keys: &[String], val: Value) {
                if keys.len() == 1 {
                    map.insert(keys[0].clone(), val);
                    return;
                }
                let entry = map
                    .entry(keys[0].clone())
                    .or_insert_with(|| Value::Object(serde_json::Map::new()));
                match entry {
                    Value::Object(inner) => insert_full(inner, &keys[1..], val),
                    Value::Array(items) => {
                        if let Some(Value::Object(inner)) = items.last_mut() {
                            insert_full(inner, &keys[1..], val);
                        }
                    }
                    other => {
                        *other = Value::Object(serde_json::Map::new());
                        if let Value::Object(inner) = other {
                            insert_full(inner, &keys[1..], val);
                        }
                    }
                }
            }
            insert_full(&mut root, &full, val);
        }
        // Rest of the line must be blank or a comment.
        parser.skip_ws_comments(false);
        match parser.peek() {
            None | Some('\n') => {}
            Some('#') => parser.skip_ws_comments(true),
            Some(other) => return Err(format!("unexpected {other:?} in TOML")),
        }
    }
    Ok(Value::Object(root))
}
