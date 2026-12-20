//! Sprig certificate generation, split from helm.rs (#87).

use super::*;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::io::Read;

// ---- Sprig certificate generation (genCA, genSignedCert, ...) ----
//
// Real X.509 via rcgen. Sprig generates 2048-bit RSA keys; the ring
// backend cannot generate RSA keys, so generated keys are ECDSA
// P-256 (PKCS#8 PEM) in ring builds and RSA in aws-lc/FIPS builds
// only for genPrivateKey "rsa". Signing with an existing RSA/EC CA
// key (buildCustomCert, gen*WithKey) works in both: PKCS#1/SEC1 PEM
// is wrapped into PKCS#8 below for rcgen's parser.

pub(crate) fn cert_dict(cert_pem: String, key_pem: String) -> Value {
    json!({"Cert": cert_pem, "Key": key_pem})
}

pub(crate) fn string_list(value: &Value) -> Vec<String> {
    match value {
        Value::Null => Vec::new(),
        Value::Array(items) => items
            .iter()
            .map(value_to_string)
            .filter(|s| !s.is_empty())
            .collect(),
        Value::String(s) if s.is_empty() => Vec::new(),
        other => vec![value_to_string(other)],
    }
}

pub(crate) fn cert_days(value: &Value) -> Result<i64> {
    let days = value
        .as_i64()
        .or_else(|| value_to_string(value).parse().ok())
        .unwrap_or(0);
    if days <= 0 {
        bail!("error: certificate validity must be a positive number of days");
    }
    Ok(days.min(36500))
}

pub(crate) fn cert_params(
    cn: &str,
    ips: &Value,
    dns_names: &Value,
    days: i64,
    is_ca: bool,
) -> Result<rcgen::CertificateParams> {
    if cn.len() > 1024
        || ips.as_array().map(|a| a.len()).unwrap_or(0) > 1000
        || dns_names.as_array().map(|a| a.len()).unwrap_or(0) > 1000
    {
        bail!("error: certificate name list too large");
    }
    let mut params = rcgen::CertificateParams::default();
    params.distinguished_name = rcgen::DistinguishedName::new();
    if !cn.is_empty() {
        params
            .distinguished_name
            .push(rcgen::DnType::CommonName, cn);
    }
    let mut sans: Vec<rcgen::SanType> = Vec::new();
    for ip in string_list(ips) {
        let ip: std::net::IpAddr = ip
            .parse()
            .map_err(|_| anyhow::anyhow!("error: invalid IP address in certificate"))?;
        sans.push(rcgen::SanType::IpAddress(ip));
    }
    let dns_names = string_list(dns_names);
    for name in &dns_names {
        sans.push(rcgen::SanType::DnsName(name.clone().try_into().map_err(
            |_| anyhow::anyhow!("error: invalid DNS name in certificate"),
        )?));
    }
    // Modern verifiers ignore CN; add it as a SAN for leaf certs so
    // `genSelfSignedCert "web" nil nil 365` is usable for "web".
    if !is_ca && !cn.is_empty() && !dns_names.iter().any(|name| name == cn) {
        if let Ok(ip) = cn.parse::<std::net::IpAddr>() {
            sans.push(rcgen::SanType::IpAddress(ip));
        } else if cn.len() <= 253
            && cn
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '*'))
            && !cn.starts_with(['-', '.'])
            && !cn.ends_with(['-', '.'])
            && let Ok(name) = cn.to_string().try_into()
        {
            sans.push(rcgen::SanType::DnsName(name));
        }
    }
    params.subject_alt_names = sans;
    let now = time::OffsetDateTime::now_utc();
    // Backdate slightly for clock skew between renderer and verifier.
    params.not_before = now - time::Duration::hours(1);
    params.not_after = now + time::Duration::days(days);
    params.is_ca = if is_ca {
        rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained)
    } else {
        rcgen::IsCa::ExplicitNoCa
    };
    params.key_usages = if is_ca {
        vec![
            rcgen::KeyUsagePurpose::DigitalSignature,
            rcgen::KeyUsagePurpose::KeyCertSign,
            rcgen::KeyUsagePurpose::CrlSign,
        ]
    } else {
        vec![rcgen::KeyUsagePurpose::DigitalSignature]
    };
    params.extended_key_usages = vec![
        rcgen::ExtendedKeyUsagePurpose::ServerAuth,
        rcgen::ExtendedKeyUsagePurpose::ClientAuth,
    ];
    params.use_authority_key_identifier_extension = true;
    Ok(params)
}

pub(crate) fn generate_cert_key() -> Result<rcgen::KeyPair> {
    rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)
        .map_err(|e| anyhow::anyhow!("error: generating certificate key: {e}"))
}

/// A leaf/CA key: freshly generated, or the PEM the template gave
/// (returned verbatim in the cert dict, like sprig).
pub(crate) fn cert_key(given_pem: Option<&str>) -> Result<(rcgen::KeyPair, String)> {
    match given_pem {
        Some(pem) if !pem.trim().is_empty() => Ok((key_pair_from_pem(pem)?, pem.to_string())),
        _ => {
            let key = generate_cert_key()?;
            let pem = key.serialize_pem();
            Ok((key, pem))
        }
    }
}

pub(crate) fn gen_self_signed(
    cn: &str,
    ips: &Value,
    dns_names: &Value,
    days: &Value,
    is_ca: bool,
    given_key_pem: Option<&str>,
) -> Result<Value> {
    let params = cert_params(cn, ips, dns_names, cert_days(days)?, is_ca)?;
    let (key, key_pem) = cert_key(given_key_pem)?;
    let cert = params
        .self_signed(&key)
        .map_err(|e| anyhow::anyhow!("error: generating certificate: {e}"))?;
    Ok(cert_dict(cert.pem(), key_pem))
}

pub(crate) fn gen_signed(
    cn: &str,
    ips: &Value,
    dns_names: &Value,
    days: &Value,
    ca: &Value,
    given_key_pem: Option<&str>,
) -> Result<Value> {
    let ca_cert = ca.get("Cert").and_then(Value::as_str).unwrap_or("");
    let ca_key = ca.get("Key").and_then(Value::as_str).unwrap_or("");
    if ca_cert.is_empty() || ca_key.is_empty() {
        bail!(
            "error: genSignedCert requires a CA with Cert and Key (from genCA or buildCustomCert)"
        );
    }
    let issuer = rcgen::Issuer::from_ca_cert_pem(ca_cert, key_pair_from_pem(ca_key)?)
        .map_err(|e| anyhow::anyhow!("error: parsing CA certificate: {e}"))?;
    let params = cert_params(cn, ips, dns_names, cert_days(days)?, false)?;
    let (key, key_pem) = cert_key(given_key_pem)?;
    let cert = params
        .signed_by(&key, &issuer)
        .map_err(|e| anyhow::anyhow!("error: signing certificate: {e}"))?;
    Ok(cert_dict(cert.pem(), key_pem))
}

pub(crate) fn gen_private_key(kind: &str) -> Result<String> {
    let key = match kind {
        "ecdsa" => generate_cert_key()?,
        "ed25519" => rcgen::KeyPair::generate_for(&rcgen::PKCS_ED25519)
            .map_err(|e| anyhow::anyhow!("error: generating ed25519 key: {e}"))?,
        "rsa" => {
            #[cfg(feature = "fips")]
            {
                rcgen::KeyPair::generate_rsa_for(&rcgen::PKCS_RSA_SHA256, rcgen::RsaKeySize::_4096)
                    .map_err(|e| anyhow::anyhow!("error: generating RSA key: {e}"))?
            }
            #[cfg(not(feature = "fips"))]
            bail!(
                "error: genPrivateKey \"rsa\" is not supported in this build \
                 (ring cannot generate RSA keys); use \"ecdsa\"/\"ed25519\" \
                 or a FIPS (aws-lc-rs) build"
            )
        }
        "dsa" => bail!("error: genPrivateKey \"dsa\" is not supported"),
        _ => bail!("error: genPrivateKey: unknown key type"),
    };
    Ok(key.serialize_pem())
}

pub(crate) fn key_pair_from_pem(pem: &str) -> Result<rcgen::KeyPair> {
    if pem.len() > 1024 * 1024 {
        bail!("error: private key PEM too large");
    }
    let normalized = normalize_private_key_pem(pem)?;
    rcgen::KeyPair::from_pem(&normalized)
        .map_err(|e| anyhow::anyhow!("error: parsing private key PEM: {e}"))
}

/// Wrap PKCS#1 (`RSA PRIVATE KEY`, what sprig/openssl emit) and SEC1
/// (`EC PRIVATE KEY`) keys into PKCS#8, the only form rcgen's ring
/// backend parses. PKCS#8 input passes through unchanged.
pub(crate) fn normalize_private_key_pem(pem: &str) -> Result<String> {
    // Select the private-key block only: `openssl ecparam
    // -genkey` emits EC PARAMETERS + EC PRIVATE KEY, and
    // concatenating every block's base64 corrupts the key (#97).
    let mut label = "";
    let mut body = String::new();
    let mut current_label = "";
    let mut current_body = String::new();
    let finish_block = |label: &mut &str, body: &mut String, cur_label: &str, cur_body: &str| {
        if label.is_empty()
            && matches!(
                cur_label,
                "PRIVATE KEY" | "RSA PRIVATE KEY" | "EC PRIVATE KEY" | "DSA PRIVATE KEY"
            )
            && !cur_body.is_empty()
        {
            *label = match cur_label {
                "PRIVATE KEY" => "PRIVATE KEY",
                "RSA PRIVATE KEY" => "RSA PRIVATE KEY",
                "EC PRIVATE KEY" => "EC PRIVATE KEY",
                _ => "DSA PRIVATE KEY",
            };
            *body = cur_body.to_string();
        }
    };
    for line in pem.lines() {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("-----BEGIN ") {
            finish_block(&mut label, &mut body, current_label, &current_body);
            current_label = rest.trim_end_matches('-').trim();
            current_body = String::new();
        } else if line.starts_with("-----END ") {
            finish_block(&mut label, &mut body, current_label, &current_body);
            current_label = "";
            current_body = String::new();
        } else if !line.starts_with("-----") && !line.contains(':') {
            current_body.push_str(line);
        }
    }
    finish_block(&mut label, &mut body, current_label, &current_body);
    if label.is_empty() || body.is_empty() {
        bail!("error: no PEM private key found");
    }
    if label == "PRIVATE KEY" {
        return Ok(pem_encode("PRIVATE KEY", &b64_decode(&body)));
    }
    let der = b64_decode(&body);
    // AlgorithmIdentifier contents for the PKCS#8 wrapper.
    let algorithm = match label {
        // rsaEncryption OID + NULL parameters
        "RSA PRIVATE KEY" => vec![
            0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x01, 0x01, 0x05, 0x00,
        ],
        "EC PRIVATE KEY" => {
            // id-ecPublicKey OID + the curve OID from SEC1 [0].
            let curve_oid = sec1_curve_oid(&der)
                .ok_or_else(|| anyhow::anyhow!("error: EC private key has no curve OID"))?;
            let mut algorithm = vec![0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
            algorithm.extend_from_slice(curve_oid);
            algorithm
        }
        _ => bail!("error: unsupported private key PEM type"),
    };
    let mut pkcs8 = der_tlv(0x02, &[0]); // version 0
    pkcs8.extend(der_tlv(0x30, &algorithm));
    pkcs8.extend(der_tlv(0x04, &der));
    Ok(pem_encode("PRIVATE KEY", &der_tlv(0x30, &pkcs8)))
}

pub(crate) fn der_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    if content.len() < 128 {
        out.push(content.len() as u8);
    } else {
        let len = content.len().to_be_bytes();
        let len = &len[len.iter().position(|b| *b != 0).unwrap_or(len.len() - 1)..];
        out.push(0x80 | len.len() as u8);
        out.extend_from_slice(len);
    }
    out.extend_from_slice(content);
    out
}

/// (tag, header length, content length) of the DER TLV at `offset`.
pub(crate) fn der_read_tlv(data: &[u8], offset: usize) -> Option<(u8, usize, usize)> {
    let tag = *data.get(offset)?;
    let first_len = *data.get(offset + 1)?;
    if first_len < 128 {
        Some((tag, 2, first_len as usize))
    } else {
        let len_bytes = (first_len & 0x7f) as usize;
        if len_bytes == 0 || len_bytes > 4 {
            return None;
        }
        let mut len = 0usize;
        for i in 0..len_bytes {
            len = (len << 8) | *data.get(offset + 2 + i)? as usize;
        }
        Some((tag, 2 + len_bytes, len))
    }
}

/// The curve OID TLV inside a SEC1 ECPrivateKey's [0] parameters.
pub(crate) fn sec1_curve_oid(der: &[u8]) -> Option<&[u8]> {
    let (tag, header, len) = der_read_tlv(der, 0)?;
    if tag != 0x30 {
        return None;
    }
    let mut offset = header;
    let end = header + len;
    while offset < end {
        let (tag, header, len) = der_read_tlv(der, offset)?;
        if tag == 0xa0 {
            // [0] wraps the OID TLV directly.
            let inner = offset + header;
            let (oid_tag, oid_header, oid_len) = der_read_tlv(der, inner)?;
            if oid_tag == 0x06 {
                return der.get(inner..inner + oid_header + oid_len);
            }
            return None;
        }
        offset += header + len;
    }
    None
}

pub(crate) fn pem_encode(label: &str, der: &[u8]) -> String {
    let encoded = b64_encode(der);
    let mut out = format!("-----BEGIN {label}-----\n");
    for chunk in encoded.as_bytes().chunks(64) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
        out.push('\n');
    }
    out.push_str(&format!("-----END {label}-----\n"));
    out
}

pub(crate) fn md5_hex(input: &[u8]) -> String {
    md5_digest(input)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn md5_digest(input: &[u8]) -> [u8; 16] {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613,
        0xfd469501, 0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193,
        0xa679438e, 0x49b40821, 0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d,
        0x02441453, 0xd8a1e681, 0xe7d3fbc8, 0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed,
        0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a, 0xfffa3942, 0x8771f681, 0x6d9d6122,
        0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70, 0x289b7ec6, 0xeaa127fa,
        0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665, 0xf4292244,
        0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb,
        0xeb86d391,
    ];
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());
    for chunk in msg.chunks(64) {
        let mut m = [0u32; 16];
        for i in 0..16 {
            m[i] = u32::from_le_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | (!b & d), i),
                16..=31 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let tmp = d;
            d = c;
            c = b;
            b = b.wrapping_add(
                a.wrapping_add(f)
                    .wrapping_add(K[i])
                    .wrapping_add(m[g])
                    .rotate_left(S[i]),
            );
            a = tmp;
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    let mut out = [0u8; 16];
    for (i, word) in [a0, b0, c0, d0].iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_le_bytes());
    }
    out
}

pub(crate) fn parse_semver(text: &str) -> (u64, u64, u64) {
    let (major, minor, patch, _, _) = parse_semver_parts(text);
    (major, minor, patch)
}

/// Split a version into core + prerelease + metadata. Build
/// metadata must not poison the patch number ("1.2.3+build" used
/// to parse patch as 0 because "3+build" is not a number).
pub(crate) fn parse_semver_parts(text: &str) -> (u64, u64, u64, String, String) {
    let text = text.trim().trim_start_matches('v');
    let (text, metadata) = match text.split_once('+') {
        Some((core, meta)) => (core, meta.to_string()),
        None => (text, String::new()),
    };
    let (core, prerelease) = match text.split_once('-') {
        Some((core, pre)) => (core, pre.to_string()),
        None => (text, String::new()),
    };
    let mut parts = core.split('.');
    let mut next = || {
        parts
            .next()
            .and_then(|p| p.parse::<u64>().ok())
            .unwrap_or(0)
    };
    (next(), next(), next(), prerelease, metadata)
}

/// Semver precedence including prerelease: 1.2.3-alpha < 1.2.3,
/// and prerelease identifiers compare numerically when numeric,
/// a shorter identifier list is lower when it is a prefix.
fn semver_cmp(
    a: (u64, u64, u64),
    a_pre: &str,
    b: (u64, u64, u64),
    b_pre: &str,
) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match a.cmp(&b) {
        Ordering::Equal => {}
        other => return other,
    }
    match (a_pre.is_empty(), b_pre.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => {
            let a_ids: Vec<&str> = a_pre.split('.').collect();
            let b_ids: Vec<&str> = b_pre.split('.').collect();
            for (x, y) in a_ids.iter().zip(&b_ids) {
                let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(xn), Ok(yn)) => xn.cmp(&yn),
                    // Numeric identifiers rank below alphanumeric.
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    _ => x.cmp(y),
                };
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            a_ids.len().cmp(&b_ids.len())
        }
    }
}

/// Masterminds/semver constraint check (Helm's semverCompare):
/// comma/space AND, `||` OR, `!=`, wildcards (`1.2.x`, `1.x`,
/// `*`), partial versions (`1.2` := `>=1.2.0 <1.3.0`), tilde and
/// caret (including the 0.x caret rules), hyphen ranges, and
/// prerelease precedence.
pub(crate) fn semver_satisfies(constraint: &str, version: &str) -> bool {
    let (major, minor, patch, prerelease, _) = parse_semver_parts(version);
    let actual = (major, minor, patch);
    constraint
        .split("||")
        .any(|alternative| semver_alternative(alternative.trim(), actual, &prerelease))
}

fn semver_alternative(constraint: &str, actual: (u64, u64, u64), actual_pre: &str) -> bool {
    if constraint.is_empty() || constraint == "*" {
        return true;
    }
    // Hyphen range: "1.2.3 - 2.3.4" (spaces around the hyphen).
    // A partial high end is inclusive of its whole range:
    // "1.2 - 2.3" means >=1.2.0 <2.4.0.
    if let Some((low, high)) = constraint.split_once(" - ") {
        let (lmaj, lmin, lpat, lpre, _) = parse_semver_parts(low.trim());
        let low_ok =
            semver_cmp(actual, actual_pre, (lmaj, lmin, lpat), &lpre) != std::cmp::Ordering::Less;
        let high = high.trim();
        let specified = high
            .trim_start_matches('v')
            .split(['-', '+'])
            .next()
            .unwrap_or("")
            .split('.')
            .take_while(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
            .count();
        let (hmaj, hmin, hpat, hpre, _) = parse_semver_parts(high);
        let high_ok = if specified >= 3 {
            semver_cmp(actual, actual_pre, (hmaj, hmin, hpat), &hpre) != std::cmp::Ordering::Greater
        } else {
            let ceiling = match specified {
                0 | 1 => (hmaj.saturating_add(1), 0, 0),
                _ => (hmaj, hmin.saturating_add(1), 0),
            };
            actual < ceiling
        };
        return low_ok && high_ok;
    }
    // Split AND terms on commas, then whitespace that precedes an
    // operator or a version (">=1.2 <1.5"). An operator separated
    // from its version by a space (">= 1.2") is one term.
    let mut terms: Vec<String> = Vec::new();
    for part in constraint.split(',') {
        let mut current = String::new();
        for token in part.split_whitespace() {
            let current_is_operator = matches!(
                current.trim(),
                ">=" | "<=" | "!=" | ">" | "<" | "=" | "^" | "~"
            );
            let starts_term = token.starts_with(['>', '<', '=', '!', '^', '~'])
                || token
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit() || c == 'v' || c == '*' || c == 'x');
            if starts_term && !current.is_empty() && !current_is_operator {
                terms.push(std::mem::take(&mut current));
            }
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(token);
        }
        if !current.is_empty() {
            terms.push(current);
        }
    }
    terms
        .iter()
        .all(|term| semver_term(term.trim(), actual, actual_pre))
}

fn semver_term(term: &str, actual: (u64, u64, u64), actual_pre: &str) -> bool {
    use std::cmp::Ordering;
    let (op, target) = [">=", "<=", "!=", ">", "<", "=", "^", "~"]
        .into_iter()
        .find_map(|op| term.strip_prefix(op).map(|rest| (op, rest.trim())))
        .unwrap_or(("", term));
    // Wildcard / partial target: count specified numeric parts.
    let cleaned = target.trim().trim_start_matches('v');
    let core = cleaned.split(['-', '+']).next().unwrap_or("");
    let parts: Vec<&str> = core.split('.').collect();
    let specified = parts
        .iter()
        .take_while(|part| part.chars().all(|c| c.is_ascii_digit()) && !part.is_empty())
        .count();
    let (wmaj, wmin, wpat, wpre, _) = parse_semver_parts(target);
    let want = (wmaj, wmin, wpat);
    // Range implied by a partial/wildcard target: [floor, ceiling).
    let ceiling = match specified {
        0 => return true, // "*" / "x"
        1 => (want.0.saturating_add(1), 0, 0),
        2 => (want.0, want.1.saturating_add(1), 0),
        _ => (want.0, want.1, want.2.saturating_add(1)),
    };
    let cmp = semver_cmp(actual, actual_pre, want, &wpre);
    match op {
        ">=" => cmp != Ordering::Less,
        "<=" => {
            if specified >= 3 {
                cmp != Ordering::Greater
            } else {
                actual < ceiling
            }
        }
        ">" => {
            if specified >= 3 {
                cmp == Ordering::Greater
            } else {
                actual >= ceiling
            }
        }
        "<" => cmp == Ordering::Less,
        "!=" => {
            if specified >= 3 {
                cmp != Ordering::Equal
            } else {
                !(actual >= want && actual < ceiling)
            }
        }
        "^" => {
            // Caret: leftmost non-zero component is fixed.
            let upper = if want.0 > 0 || specified == 1 {
                (want.0.saturating_add(1), 0, 0)
            } else if want.1 > 0 || specified == 2 {
                (0, want.1.saturating_add(1), 0)
            } else {
                (0, 0, want.2.saturating_add(1))
            };
            cmp != Ordering::Less && actual < upper
        }
        "~" => {
            let upper = if specified <= 1 {
                (want.0.saturating_add(1), 0, 0)
            } else {
                (want.0, want.1.saturating_add(1), 0)
            };
            cmp != Ordering::Less && actual < upper
        }
        // Bare / "=": exact (with prerelease) for full versions,
        // range for partials.
        _ => {
            if specified >= 3 {
                cmp == Ordering::Equal
            } else {
                actual >= want && actual < ceiling
            }
        }
    }
}

pub(crate) fn sha1_hex(input: &[u8]) -> String {
    sha1_digest(input)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub(crate) fn sha1_digest(input: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (input.len() as u64) * 8;
    let mut msg = input.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

/// Apache apr1 MD5-crypt (`$apr1$salt$hash`), as produced by
/// `openssl passwd -apr1` / `htpasswd -m`. Salt is truncated to
/// 8 chars from the crypt alphabet.
pub(crate) fn apr1_hash(password: &str, salt: &str) -> String {
    const ITOA64: &[u8] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    let salt: String = salt
        .chars()
        .filter(|c| c.is_ascii() && ITOA64.contains(&(*c as u8)))
        .take(8)
        .collect();
    let pw = password.as_bytes();
    let mut ctx = Vec::new();
    ctx.extend_from_slice(pw);
    ctx.extend_from_slice(b"$apr1$");
    ctx.extend_from_slice(salt.as_bytes());
    let alt = md5_digest(&[pw, salt.as_bytes(), pw].concat());
    let mut remaining = pw.len();
    while remaining > 0 {
        let take = remaining.min(16);
        ctx.extend_from_slice(&alt[..take]);
        remaining -= take;
    }
    let mut i = pw.len();
    while i > 0 {
        ctx.push(if i % 2 == 1 { 0 } else { pw[0] });
        i >>= 1;
    }
    let mut digest = md5_digest(&ctx);
    for round in 0..1000 {
        let mut round_ctx = Vec::new();
        if round % 2 == 1 {
            round_ctx.extend_from_slice(pw);
        } else {
            round_ctx.extend_from_slice(&digest);
        }
        if round % 3 != 0 {
            round_ctx.extend_from_slice(salt.as_bytes());
        }
        if round % 7 != 0 {
            round_ctx.extend_from_slice(pw);
        }
        if round % 2 == 1 {
            round_ctx.extend_from_slice(&digest);
        } else {
            round_ctx.extend_from_slice(pw);
        }
        digest = md5_digest(&round_ctx);
    }
    let mut encoded = String::new();
    let mut to64 = |mut value: u32, count: usize| {
        for _ in 0..count {
            encoded.push(ITOA64[(value & 0x3f) as usize] as char);
            value >>= 6;
        }
    };
    for (a, b, c) in [(0, 6, 12), (1, 7, 13), (2, 8, 14), (3, 9, 15), (4, 10, 5)] {
        let value = ((digest[a] as u32) << 16) | ((digest[b] as u32) << 8) | digest[c] as u32;
        to64(value, 4);
    }
    to64(digest[11] as u32, 2);
    format!("$apr1${salt}${encoded}")
}

fn random_salt_chars(n: usize) -> Result<String> {
    const ITOA64: &[u8] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";
    Ok(random_bytes(n)?
        .iter()
        .map(|b| ITOA64[(*b % 64) as usize] as char)
        .collect())
}

/// Sprig `bcrypt`: $2a$ at Go's DefaultCost (10), random salt.
/// A password over 72 bytes yields sprig's error string, not a
/// template error, matching upstream.
pub(crate) fn bcrypt_hash(password: &str) -> Result<String> {
    crate::util::fips_gate("bcrypt")?;
    if password.len() > 72 {
        return Ok(
            "failed to encrypt string with bcrypt: crypto/bcrypt: password length exceeds 72 bytes"
                .into(),
        );
    }
    let salt: [u8; 16] = random_bytes(16)?
        .try_into()
        .map_err(|_| anyhow::anyhow!("error: reading random bytes"))?;
    let parts = bcrypt::hash_with_salt(password, 10, salt)
        .map_err(|e| anyhow::anyhow!("error: bcrypt: {e}"))?;
    Ok(parts.format_for_version(bcrypt::Version::TwoA))
}

/// HMAC-SHA256 (RFC 2104) over the in-tree SHA-256. In a FIPS
/// build the digest comes from aws-lc-rs via `crate::util`.
fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut key_block = [0u8; 64];
    if key.len() > 64 {
        key_block[..32].copy_from_slice(&crate::util::sha256_digest(key));
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let inner: Vec<u8> = key_block
        .iter()
        .map(|b| b ^ 0x36)
        .chain(message.iter().copied())
        .collect();
    let outer: Vec<u8> = key_block
        .iter()
        .map(|b| b ^ 0x5c)
        .chain(crate::util::sha256_digest(&inner))
        .collect();
    crate::util::sha256_digest(&outer)
}

fn pbkdf2_hmac_sha256(password: &[u8], salt: &[u8], dk_len: usize) -> Vec<u8> {
    // scrypt only ever uses one PBKDF2 iteration.
    let mut out = Vec::with_capacity(dk_len);
    let mut block_index = 1u32;
    while out.len() < dk_len {
        let mut message = salt.to_vec();
        message.extend_from_slice(&block_index.to_be_bytes());
        out.extend_from_slice(&hmac_sha256(password, &message));
        block_index += 1;
    }
    out.truncate(dk_len);
    out
}

/// Salsa20/8 core (RFC 7914 section 8) on 16 words, in place.
fn salsa20_8(x: &mut [u32; 16]) {
    let original = *x;
    fn quarter_round(x: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
        x[b] ^= x[a].wrapping_add(x[d]).rotate_left(7);
        x[c] ^= x[b].wrapping_add(x[a]).rotate_left(9);
        x[d] ^= x[c].wrapping_add(x[b]).rotate_left(13);
        x[a] ^= x[d].wrapping_add(x[c]).rotate_left(18);
    }
    for _ in 0..4 {
        // Column rounds, then row rounds.
        quarter_round(x, 0, 4, 8, 12);
        quarter_round(x, 5, 9, 13, 1);
        quarter_round(x, 10, 14, 2, 6);
        quarter_round(x, 15, 3, 7, 11);
        quarter_round(x, 0, 1, 2, 3);
        quarter_round(x, 5, 6, 7, 4);
        quarter_round(x, 10, 11, 8, 9);
        quarter_round(x, 15, 12, 13, 14);
    }
    for (word, orig) in x.iter_mut().zip(original) {
        *word = word.wrapping_add(orig);
    }
}

/// scrypt BlockMix (RFC 7914 section 7) over `2r` 64-byte
/// blocks as words, into a caller-owned scratch buffer: ROMix
/// runs this 2N times per lane, so per-call allocation (or
/// byte-wise work) would dominate derivePassword.
fn block_mix(input: &[u32], output: &mut [u32], r: usize) {
    let mut x: [u32; 16] = input[(2 * r - 1) * 16..2 * r * 16].try_into().unwrap();
    for i in 0..2 * r {
        for (j, word) in x.iter_mut().enumerate() {
            *word ^= input[i * 16 + j];
        }
        salsa20_8(&mut x);
        // Even blocks first, then odd blocks.
        let slot = if i % 2 == 0 { i / 2 } else { r + i / 2 };
        output[slot * 16..slot * 16 + 16].copy_from_slice(&x);
    }
}

/// scrypt ROMix (RFC 7914 section 6).
fn ro_mix(block: &mut [u8], n: usize, r: usize) {
    let words = 32 * r;
    let mut x: Vec<u32> = block
        .as_chunks::<4>()
        .0
        .iter()
        .map(|c| u32::from_le_bytes(*c))
        .collect();
    let mut v = vec![0u32; n * words];
    let mut y = vec![0u32; words];
    for i in 0..n {
        v[i * words..(i + 1) * words].copy_from_slice(&x);
        block_mix(&x, &mut y, r);
        std::mem::swap(&mut x, &mut y);
    }
    for _ in 0..n {
        // Integerify: first 64 bits of the last 64-byte block, LE.
        let lo = x[(2 * r - 1) * 16] as u64;
        let hi = x[(2 * r - 1) * 16 + 1] as u64;
        let index = ((hi << 32 | lo) % n as u64) as usize;
        for (j, word) in x.iter_mut().enumerate() {
            *word ^= v[index * words + j];
        }
        block_mix(&x, &mut y, r);
        std::mem::swap(&mut x, &mut y);
    }
    for (chunk, word) in block.as_chunks_mut::<4>().0.iter_mut().zip(&x) {
        chunk.copy_from_slice(&word.to_le_bytes());
    }
}

/// scrypt KDF (RFC 7914), in-tree: no scrypt crate is in the
/// lockfile and derivePassword is its only caller. Parameters
/// are the caller's; Master Password uses N=32768, r=8, p=2.
pub(crate) fn scrypt(
    password: &[u8],
    salt: &[u8],
    n: usize,
    r: usize,
    p: usize,
    dk_len: usize,
) -> Vec<u8> {
    let block_len = 128 * r;
    let mut buffer = pbkdf2_hmac_sha256(password, salt, p * block_len);
    for lane in 0..p {
        ro_mix(&mut buffer[lane * block_len..(lane + 1) * block_len], n, r);
    }
    pbkdf2_hmac_sha256(password, &buffer, dk_len)
}

/// Sprig `derivePassword counter passwordType password user site`:
/// the Master Password algorithm (lyndir/MasterPassword, as
/// implemented by sprig). scrypt master key salted by user, then
/// an HMAC-SHA256 site seed rendered through the type's templates.
/// Verified against sprig's documented example:
/// derivePassword 1 "long" "password" "user" "example.com"
///   = "ZedaFaxcZaso9*"
pub(crate) fn derive_password(
    counter: u32,
    password_type: &str,
    password: &str,
    user: &str,
    site: &str,
) -> Result<String> {
    crate::util::fips_gate("derivePassword (scrypt)")?;
    const SCOPE: &[u8] = b"com.lyndir.masterpassword";
    let templates: &[&str] = match password_type {
        "maximum" => &["anoxxxxxxxxxxxxxxxxx", "axxxxxxxxxxxxxxxxxno"],
        "long" => &[
            "CvcvnoCvcvCvcv",
            "CvcvCvcvnoCvcv",
            "CvcvCvcvCvcvno",
            "CvccnoCvcvCvcv",
            "CvccCvcvnoCvcv",
            "CvccCvcvCvcvno",
            "CvcvnoCvccCvcv",
            "CvcvCvccnoCvcv",
            "CvcvCvccCvcvno",
            "CvcvnoCvcvCvcc",
            "CvcvCvcvnoCvcc",
            "CvcvCvcvCvccno",
            "CvccnoCvccCvcv",
            "CvccCvccnoCvcv",
            "CvccCvccCvcvno",
            "CvcvnoCvccCvcc",
            "CvcvCvccnoCvcc",
            "CvcvCvccCvccno",
            "CvccnoCvcvCvcc",
            "CvccCvcvnoCvcc",
            "CvccCvcvCvccno",
        ],
        "medium" => &["CvcnoCvc", "CvcCvcno"],
        "basic" => &["aaanaaan", "aannaaan", "aaannaaa"],
        "short" => &["Cvcn"],
        "pin" => &["nnnn"],
        "name" => &["cvccvvcv"],
        "phrase" => &[
            "cvcc cvc cvccvcv cvc",
            "cvc cvccvcvcv cvcv",
            "cv cvccv cvc cvcvccv",
        ],
        other => bail!("error: derivePassword: unknown password type {other:?}"),
    };
    if counter == 0 {
        bail!("error: derivePassword: counter must be at least 1");
    }
    let mut salt = SCOPE.to_vec();
    salt.extend_from_slice(&(user.len() as u32).to_be_bytes());
    salt.extend_from_slice(user.as_bytes());
    let master_key = scrypt(password.as_bytes(), &salt, 32768, 8, 2, 64);
    let mut seed_message = SCOPE.to_vec();
    seed_message.extend_from_slice(&(site.len() as u32).to_be_bytes());
    seed_message.extend_from_slice(site.as_bytes());
    seed_message.extend_from_slice(&counter.to_be_bytes());
    let seed = hmac_sha256(&master_key, &seed_message);
    Ok(render_master_password(&seed, templates))
}

/// Render a Master Password site seed through a template set.
fn render_master_password(seed: &[u8; 32], templates: &[&str]) -> String {
    let template = templates[seed[0] as usize % templates.len()];
    let class = |c: char| -> &'static str {
        match c {
            'V' => "AEIOU",
            'C' => "BCDFGHJKLMNPQRSTVWXYZ",
            'v' => "aeiou",
            'c' => "bcdfghjklmnpqrstvwxyz",
            'A' => "AEIOUBCDFGHJKLMNPQRSTVWXYZ",
            'a' => "AEIOUaeiouBCDFGHJKLMNPQRSTVWXYZbcdfghjklmnpqrstvwxyz",
            'n' => "0123456789",
            'o' => "@&%?,=[]_:-+*$#!'^~;()/.",
            'x' => {
                "AEIOUaeiouBCDFGHJKLMNPQRSTVWXYZbcdfghjklmnpqrstvwxyz0123456789@&%?,=[]_:-+*$#!'^~;()/."
            }
            _ => " ",
        }
    };
    template
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let chars = class(c).as_bytes();
            chars[seed[i + 1] as usize % chars.len()] as char
        })
        .collect()
}

/// Template set for a password type (test helper surface).
#[cfg(test)]
fn master_password_templates(password_type: &str) -> &'static [&'static str] {
    match password_type {
        "maximum" => &["anoxxxxxxxxxxxxxxxxx", "axxxxxxxxxxxxxxxxxno"],
        "medium" => &["CvcnoCvc", "CvcCvcno"],
        "basic" => &["aaanaaan", "aannaaan", "aaannaaa"],
        "short" => &["Cvcn"],
        "pin" => &["nnnn"],
        "name" => &["cvccvvcv"],
        "phrase" => &[
            "cvcc cvc cvccvcv cvc",
            "cvc cvccvcvcv cvcv",
            "cv cvccv cvc cvcvccv",
        ],
        _ => &["CvcvnoCvcvCvcv"],
    }
}

/// Sprig `htpasswd username password [algorithm]`: bcrypt by
/// default (upstream sprig/Helm behavior), `sha` for the Apache
/// `{SHA}` form, and `apr1` for Apache MD5-crypt. An invalid
/// username or algorithm yields sprig-style error strings.
pub(crate) fn htpasswd_entry(username: &str, password: &str, algorithm: &str) -> Result<String> {
    // bcrypt/sha1/apr1-md5: none has a FIPS-approved form.
    crate::util::fips_gate("htpasswd")?;
    if username.contains(':') {
        return Ok(format!("invalid username: {username}"));
    }
    // Sprig returns the bcrypt error string itself, not
    // `username:<error>` (#97).
    if matches!(algorithm, "" | "bcrypt") && password.len() > 72 {
        return bcrypt_hash(password);
    }
    let hash = match algorithm {
        "" | "bcrypt" => bcrypt_hash(password)?,
        "sha" => format!("{{SHA}}{}", b64_encode(&sha1_digest(password.as_bytes()))),
        "apr1" => apr1_hash(password, &random_salt_chars(8)?),
        other => return Ok(format!("invalid hash algorithm: {other}")),
    };
    Ok(format!("{username}:{hash}"))
}

/// --kube-version / --api-versions for `.Capabilities`, set once by
/// cmd_helm. Replaces HELM_OXIDE_* env vars: set_var inside the
/// multi-threaded Tokio runtime is UB (#66).
static CAPABILITIES: std::sync::RwLock<(Option<String>, Vec<String>)> =
    std::sync::RwLock::new((None, Vec::new()));

pub fn set_capabilities(kube_version: Option<String>, api_versions: Vec<String>) {
    if let Ok(mut caps) = CAPABILITIES.write() {
        *caps = (kube_version, api_versions);
    }
}

pub(crate) fn kube_version_json() -> Value {
    let version = CAPABILITIES
        .read()
        .ok()
        .and_then(|caps| caps.0.clone())
        .unwrap_or_else(|| "v1.32.0".into());
    let version = if version.starts_with('v') {
        version
    } else {
        format!("v{version}")
    };
    let (major, minor, _) = parse_semver(&version);
    json!({
        "Version": version,
        "Major": major.to_string(),
        "Minor": minor.to_string(),
        "GitVersion": version,
    })
}

pub(crate) fn api_versions_json() -> Value {
    let mut versions: Vec<Value> = [
        "v1",
        "apps/v1",
        "batch/v1",
        "batch/v1beta1",
        "autoscaling/v1",
        "autoscaling/v2",
        "networking.k8s.io/v1",
        "policy/v1",
        "rbac.authorization.k8s.io/v1",
        "storage.k8s.io/v1",
        "admissionregistration.k8s.io/v1",
        "apiextensions.k8s.io/v1",
        "scheduling.k8s.io/v1",
        "coordination.k8s.io/v1",
        "discovery.k8s.io/v1",
        "flowcontrol.apiserver.k8s.io/v1",
        "certificates.k8s.io/v1",
    ]
    .iter()
    .map(|v| Value::String(v.to_string()))
    .collect();
    if let Ok(caps) = CAPABILITIES.read() {
        for version in caps
            .1
            .iter()
            .flat_map(|v| v.split(','))
            .filter(|v| !v.is_empty())
        {
            versions.push(Value::String(version.to_string()));
        }
    }
    Value::Array(versions)
}

/// `.Chart` template context: Helm exposes chart.Metadata with Go
/// field names, so Chart.yaml `annotations:` is
/// `.Chart.Annotations`. Bitnami's common.fips.enabled gates
/// OPENSSL_FIPS on `.Chart.Annotations.fips == "true"`; omitting
/// Annotations silently dropped that env var.
pub(crate) fn chart_metadata_json(chart: &Chart) -> Value {
    let meta: Value = crate::yaml::from_str(&chart.chart_yaml).unwrap_or(json!({}));
    let string = |key: &str| match meta.get(key) {
        Some(Value::String(s)) => Value::String(s.clone()),
        Some(Value::Null) | None => Value::String(String::new()),
        Some(other) => Value::String(value_to_string(other)),
    };
    let annotations = meta
        .get("annotations")
        .and_then(Value::as_object)
        .map(|map| {
            map.iter()
                .map(|(k, v)| (k.clone(), Value::String(value_to_string(v))))
                .collect::<serde_json::Map<_, _>>()
        })
        .unwrap_or_default();
    let maintainers = meta
        .get("maintainers")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|m| {
                    let field = |key: &str| {
                        m.get(key)
                            .map(|v| Value::String(value_to_string(v)))
                            .unwrap_or(Value::String(String::new()))
                    };
                    json!({"Name": field("name"), "Email": field("email"), "Url": field("url")})
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let dependencies = meta
        .get("dependencies")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|d| {
                    let field = |key: &str| {
                        d.get(key)
                            .map(|v| Value::String(value_to_string(v)))
                            .unwrap_or(Value::String(String::new()))
                    };
                    json!({
                        "Name": field("name"),
                        "Version": field("version"),
                        "Repository": field("repository"),
                        "Condition": field("condition"),
                        "Alias": field("alias"),
                        "Tags": d.get("tags").cloned().unwrap_or(json!([])),
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    json!({
        "Name": chart.name,
        "Version": chart.version,
        "AppVersion": chart.app_version,
        "Description": chart.description,
        "Type": string("type"),
        "ApiVersion": string("apiVersion"),
        "KubeVersion": string("kubeVersion"),
        "Icon": string("icon"),
        "Home": string("home"),
        "Sources": meta.get("sources").cloned().unwrap_or(json!([])),
        "Keywords": meta.get("keywords").cloned().unwrap_or(json!([])),
        "Maintainers": maintainers,
        "Dependencies": dependencies,
        "Annotations": annotations,
        "Deprecated": meta.get("deprecated").cloned().unwrap_or(json!(false)),
    })
}

/// `---` glued to a following comment (`---# Source: ...`, from
/// `---` + `{{- /* ... */ -}}` + `# comment`) is not a YAML document
/// separator and breaks downstream parsers; split it (#72).
pub fn fix_doc_separators(rendered: &str) -> String {
    if !rendered.contains("---#") {
        return rendered.to_string();
    }
    let mut out = rendered
        .lines()
        .map(|line| match line.strip_prefix("---#") {
            Some(rest) => format!("---\n#{rest}"),
            None => line.to_string(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    if rendered.ends_with('\n') {
        out.push('\n');
    }
    out
}

#[cfg(test)]
pub fn render_chart(
    chart: &Chart,
    release_name: &str,
    namespace: &str,
    values: &Value,
    revision: u64,
    is_upgrade: bool,
) -> Result<Vec<(String, String)>> {
    render_chart_opts(
        chart,
        release_name,
        namespace,
        values,
        revision,
        is_upgrade,
        false,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn render_chart_opts(
    chart: &Chart,
    release_name: &str,
    namespace: &str,
    values: &Value,
    revision: u64,
    is_upgrade: bool,
    include_tests: bool,
) -> Result<Vec<(String, String)>> {
    // One budget for the whole chart (all files + subcharts),
    // not a fresh allowance per template file.
    let _budget = chart_budget_guard();
    let ctx = json!({
        "Values": values,
        "Release": {
            "Name": release_name,
            "Namespace": namespace,
            "Revision": revision,
            "IsUpgrade": is_upgrade,
            "IsInstall": !is_upgrade,
            "Service": "Helm",
        },
        "Chart": chart_metadata_json(chart),
        "Capabilities": {
            "KubeVersion": kube_version_json(),
            "APIVersions": api_versions_json(),
            "HelmVersion": {"Version": "v3.0.0", "GitCommit": "", "GitTreeState": "clean", "GoVersion": "rust"}
        },
        "Files": chart.files.iter().map(|(p, c)| (p.clone(), Value::String(c.clone()))).collect::<serde_json::Map<_, _>>(),
        "Template": {"Name": "", "BasePath": format!("{}/templates", chart.name)},
    });
    let renderer = Renderer::new_with_values(chart, values);
    let mut out = Vec::new();
    // subcharts under charts/ (depth-capped against symlink cycles)
    thread_local! {
        static SUBCHART_DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    let depth = SUBCHART_DEPTH.with(|d| {
        let v = d.get() + 1;
        d.set(v);
        v
    });
    if depth > 10 {
        SUBCHART_DEPTH.with(|d| d.set(d.get() - 1));
        bail!("error: subchart nesting too deep (cycle?)");
    }
    let subchart_result = (|| -> Result<Vec<(String, String)>> {
        let mut sub_out = Vec::new();
        let mut sub_bytes = 0usize;
        let charts_dir = chart.dir.join("charts");
        {
            for subdir in subchart_paths(&charts_dir, &chart.ignore) {
                {
                    let subchart = load_chart(&subdir)?;
                    // dependencies condition/tags: redis-ha.enabled etc.
                    if dependency_disabled(chart, &subchart.name, values) {
                        continue;
                    }
                    let mut sub_values = merge_values(
                        &subchart.values,
                        values.get(&subchart.name).unwrap_or(&json!({})),
                    );
                    if let Some(global) = values.get("global") {
                        let merged_global =
                            merge_values(sub_values.get("global").unwrap_or(&json!({})), global);
                        if let Some(obj) = sub_values.as_object_mut() {
                            obj.insert("global".into(), merged_global);
                        }
                    }
                    let rendered = render_chart_opts(
                        &subchart,
                        release_name,
                        namespace,
                        &sub_values,
                        revision,
                        is_upgrade,
                        include_tests,
                    )?;
                    for (path, content) in rendered {
                        sub_bytes = sub_bytes.saturating_add(content.len());
                        sub_out.push((format!("charts/{}/{path}", subchart.name), content));
                    }
                    if sub_bytes > 64 * 1024 * 1024 {
                        bail!("error: rendered chart output too large");
                    }
                }
            }
        }
        Ok(sub_out)
    })();
    SUBCHART_DEPTH.with(|d| d.set(d.get() - 1));
    out.extend(subchart_result?);
    let mut out_bytes: usize = out.iter().map(|(_, c)| c.len()).sum();
    for (path, content) in &chart.templates {
        if path.ends_with("_helpers.tpl")
            || path.contains("/_")
            || (!include_tests && path.contains("templates/tests/"))
        {
            continue;
        }
        let rendered = match renderer.render_file(path, &ctx) {
            Some(rendered) => rendered?,
            None => renderer.render(content, &ctx)?,
        };
        if rendered.trim().is_empty() {
            continue;
        }
        out_bytes = out_bytes.saturating_add(rendered.len());
        if out_bytes > 64 * 1024 * 1024 {
            bail!("error: rendered chart output too large");
        }
        out.push((path.clone(), fix_doc_separators(&rendered)));
    }
    Ok(out)
}

pub fn release_payload(release: &Value) -> String {
    let json_bytes = serde_json::to_vec(release).unwrap_or_default();
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    let _ = encoder.write_all(&json_bytes);
    let gz = encoder.finish().unwrap_or_default();
    b64_encode(&gz)
}

pub fn decode_release_payload(data: &str) -> Option<Value> {
    if data.len() > 32 * 1024 * 1024 {
        return None;
    }
    let gz = b64_decode(data);
    let decoder = flate2::read::GzDecoder::new(&gz[..]);
    let mut inner = String::new();
    decoder
        .take(16 * 1024 * 1024)
        .read_to_string(&mut inner)
        .ok()?;
    if let Ok(v) = serde_json::from_str::<Value>(inner.trim()) {
        return Some(v);
    }
    let json_bytes = b64_decode(inner.trim());
    serde_json::from_slice(&json_bytes).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_hashes_and_release_payload_roundtrip() {
        assert_eq!(parse_semver("v1.2.3"), (1, 2, 3));
        assert!(semver_satisfies(">=1.2.0,<2.0.0", "1.5.0"));
        assert!(!semver_satisfies("^1.2.0", "2.0.0"));
        // Absurd version components must not overflow-panic.
        let _ = semver_satisfies("18446744073709551615.0.0", "1.0.0");
        let _ = semver_satisfies("^18446744073709551615.0.0", "1.0.0");
        let _ = semver_satisfies("~1.18446744073709551615.0", "1.0.0");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        let release = json!({"name": "web", "version": 3});
        assert_eq!(
            decode_release_payload(&release_payload(&release)),
            Some(release)
        );
    }

    #[test]
    fn apr1_bcrypt_and_htpasswd() {
        // openssl passwd -apr1 -salt AbCdEfGh password
        assert_eq!(
            apr1_hash("password", "AbCdEfGh"),
            "$apr1$AbCdEfGh$7Pvswp/CgsZ.k06PTHHjr/"
        );
        // Long password (alt-digest tiling) and salt truncation:
        // openssl passwd -apr1 -salt 12345678 <80 x 'a'>
        assert_eq!(
            apr1_hash(&"a".repeat(80), "123456789"),
            apr1_hash(&"a".repeat(80), "12345678")
        );
        // External bcrypt vector (crypt_blowfish suite).
        assert!(matches!(
            bcrypt::verify(
                "U*U",
                "$2a$05$CCCCCCCCCCCCCCCCCCCCC.E5YPO9kmyuRGyh0XouQYb4YMJKvyOeW"
            ),
            Ok(true)
        ));
        let hash = bcrypt_hash("s3cret").unwrap();
        assert!(hash.starts_with("$2a$10$"), "{hash}");
        assert_eq!(hash.len(), 60);
        assert!(matches!(bcrypt::verify("s3cret", &hash), Ok(true)));
        assert!(matches!(bcrypt::verify("wrong", &hash), Ok(false)));
        // Sprig returns an error string over 72 bytes.
        assert!(
            bcrypt_hash(&"x".repeat(73))
                .unwrap()
                .starts_with("failed to encrypt string with bcrypt:")
        );
        // htpasswd defaults to bcrypt like sprig/Helm; sha and
        // apr1 are selectable algorithms.
        let entry = htpasswd_entry("alice", "password", "").unwrap();
        assert!(entry.starts_with("alice:$2a$10$"), "{entry}");
        assert_eq!(
            htpasswd_entry("alice", "password", "sha").unwrap(),
            "alice:{SHA}W6ph5Mm5Pz8GgiULbPgzG37mj9g="
        );
        let entry = htpasswd_entry("alice", "password", "apr1").unwrap();
        assert!(entry.starts_with("alice:$apr1$"), "{entry}");
        assert_eq!(entry.len(), "alice:$apr1$".len() + 8 + 1 + 22);
        assert_eq!(
            htpasswd_entry("a:b", "password", "").unwrap(),
            "invalid username: a:b"
        );
        // >72-byte htpasswd: error string, no username prefix.
        let entry = htpasswd_entry("alice", &"x".repeat(73), "").unwrap();
        assert!(
            entry.starts_with("failed to encrypt string with bcrypt:"),
            "{entry}"
        );
        // Multi-block PEM: EC PARAMETERS must not corrupt the key.
        let key = gen_private_key("ecdsa").unwrap();
        let combined = format!(
            "-----BEGIN EC PARAMETERS-----\nBggqhkjOPQMBBw==\n-----END EC PARAMETERS-----\n{key}"
        );
        assert!(key_pair_from_pem(&combined).is_ok());
        assert_eq!(
            normalize_private_key_pem(&combined).unwrap(),
            normalize_private_key_pem(&key).unwrap()
        );
    }
    #[test]
    fn scrypt_rfc7914_and_derive_password_vector() {
        // RFC 7914 section 12: scrypt("", "", 16, 1, 1, 64).
        let dk = scrypt(b"", b"", 16, 1, 1, 64);
        let hex: String = dk.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "77d6576238657b203b19ca42c18a0497f16b4844e3074ae8dfdffa3fede21442\
             fcd0069ded0948f8326a753a0fc81f17e8d3e0fb2e0d3628cf35e20c38d18906"
        );
        // Sprig's documented derivePassword example (#19).
        assert_eq!(
            derive_password(1, "long", "password", "user", "example.com").unwrap(),
            "ZedaFaxcZaso9*"
        );
        // Determinism, counter sensitivity, and template classes.
        for (kind, len) in [
            ("maximum", 20),
            ("long", 14),
            ("medium", 8),
            ("basic", 8),
            ("short", 4),
            ("pin", 4),
            ("name", 8),
            ("phrase", 18), // seed 7 picks the 18-char template
        ] {
            // Lengths/classes via a fixed seed: full scrypt per
            // type would make this test minutes long in debug.
            let a = render_master_password(&[7u8; 32], master_password_templates(kind));
            assert_eq!(a.chars().count(), len, "{kind}: {a}");
        }
        let pin = derive_password(1, "pin", "password", "user", "example.com").unwrap();
        assert!(pin.chars().all(|c| c.is_ascii_digit()), "{pin}");
        assert_ne!(
            derive_password(1, "long", "password", "user", "example.com").unwrap(),
            derive_password(2, "long", "password", "user", "example.com").unwrap()
        );
        assert!(derive_password(1, "bogus", "p", "u", "s").is_err());
        assert!(derive_password(0, "long", "p", "u", "s").is_err());
    }
}
