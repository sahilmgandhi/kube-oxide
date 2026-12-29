use super::*;

/// Random bytes for rand*/uuidv4. Charts use these for generated
/// passwords, so failing to read the OS RNG must error rather
/// than silently return predictable zero bytes.
pub(crate) fn random_bytes(n: usize) -> Result<Vec<u8>> {
    let mut bytes = vec![0u8; n];
    // FIPS builds must draw from the validated aws-lc DRBG,
    // not /dev/urandom directly; ring builds use getrandom
    // (also fixes Windows, which has no /dev/urandom).
    #[cfg(feature = "fips")]
    {
        use aws_lc_rs::rand::SecureRandom;
        aws_lc_rs::rand::SystemRandom::new()
            .fill(&mut bytes)
            .map_err(|_| anyhow::anyhow!("error: reading random bytes"))?;
    }
    #[cfg(all(feature = "ring", not(feature = "fips")))]
    {
        getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("error: reading random bytes"))?;
    }
    #[cfg(not(any(feature = "ring", feature = "fips")))]
    {
        use std::io::Read;
        std::fs::File::open("/dev/urandom")
            .and_then(|mut file| file.read_exact(&mut bytes))
            .map_err(|_| anyhow::anyhow!("error: reading random bytes"))?;
    }
    Ok(bytes)
}

pub fn b64_encode(data: &[u8]) -> String {
    crate::util::base64_encode(data)
}

pub fn b64_decode(text: &str) -> Vec<u8> {
    crate::util::base64_decode_lenient(text)
}

/// Sprig `b64dec`: Go StdEncoding.DecodeString, "" on error.
/// Unlike the lenient internal decoder (release payloads, PEM
/// bodies), junk characters, missing padding, and a length that
/// is not a multiple of 4 are errors, not silently skipped.
pub(crate) fn strict_b64_decode(text: &str) -> Option<Vec<u8>> {
    let cleaned: String = text.chars().filter(|c| !matches!(c, '\r' | '\n')).collect();
    if !cleaned.len().is_multiple_of(4) {
        return None;
    }
    let padding = cleaned.bytes().rev().take_while(|b| *b == b'=').count();
    if padding > 2
        || !cleaned[..cleaned.len() - padding]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return None;
    }
    crate::util::base64_decode(&cleaned)
}

/// Sprig `strslice` / cast.ToStringSlice: a list becomes its
/// stringified items, a scalar becomes a one-item list, nil
/// becomes empty. `join "-" "solo"` is "solo", not "".
/// Go encoding/json kind name for unmarshal error messages.
pub(crate) fn json_kind(value: &Value) -> &'static str {
    match value {
        Value::Array(_) => "array",
        Value::Object(_) => "object",
        Value::String(_) => "string",
        Value::Bool(_) => "bool",
        Value::Number(_) => "number",
        Value::Null => "null",
    }
}

pub(crate) fn str_slice(value: &Value) -> Vec<String> {
    match value {
        Value::Array(items) => items.iter().map(value_to_string).collect(),
        Value::Null => Vec::new(),
        other => vec![value_to_string(other)],
    }
}

pub(crate) fn b32_encode(data: &[u8]) -> String {
    const TABLE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::new();
    for chunk in data.chunks(5) {
        let mut buf = [0u8; 5];
        buf[..chunk.len()].copy_from_slice(chunk);
        let n = u64::from_be_bytes([0, 0, 0, buf[0], buf[1], buf[2], buf[3], buf[4]]);
        let chars = match chunk.len() {
            1 => 2,
            2 => 4,
            3 => 5,
            4 => 7,
            _ => 8,
        };
        for i in 0..8 {
            if i < chars {
                out.push(TABLE[((n >> (35 - 5 * i)) & 31) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

pub(crate) fn b32_decode(text: &str) -> Vec<u8> {
    let mut bits = 0u64;
    let mut count = 0;
    let mut out = Vec::new();
    for c in text.bytes() {
        let value = match c {
            b'A'..=b'Z' => c - b'A',
            b'2'..=b'7' => c - b'2' + 26,
            b'=' => break,
            _ => continue,
        };
        bits = (bits << 5) | value as u64;
        count += 5;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
        }
    }
    out
}

/// rand* length: exact within the template budget, error
/// beyond it (a silent clamp to 1024 corrupted generated
/// passwords/secrets that asked for more).
pub(crate) fn rand_count(value: &Value) -> Result<usize> {
    let n = to_i64_cast(value);
    if !(0..=1_000_000).contains(&n) {
        bail!("error: rand length {n} exceeds template budget");
    }
    Ok(n as usize)
}

/// Random string over `charset` with rejection sampling: plain
/// `byte % len` biases toward the first `256 % len` symbols
/// (#116).
pub(crate) fn random_string(charset: &[u8], n: usize) -> Result<String> {
    if charset.is_empty() || n == 0 {
        return Ok(String::new());
    }
    let limit = 256 - (256 % charset.len());
    let mut out = String::with_capacity(n);
    while out.len() < n {
        for byte in random_bytes((n - out.len()).saturating_mul(2).max(16))? {
            if (byte as usize) < limit {
                out.push(charset[byte as usize % charset.len()] as char);
                if out.len() == n {
                    break;
                }
            }
        }
    }
    Ok(out)
}

/// Go text/template `js` builtin escaper (#151).
pub(crate) fn js_escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            '"' => out.push_str("\\\""),
            '<' => out.push_str("\\u003C"),
            '>' => out.push_str("\\u003E"),
            '&' => out.push_str("\\u0026"),
            '=' => out.push_str("\\u003D"),
            '-' => out.push_str("\\u002D"),
            ';' => out.push_str("\\u003B"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            _ => out.push(c),
        }
    }
    out
}
