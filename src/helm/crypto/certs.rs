use super::*;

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
    let ca = crate::types::CertDict::parse(ca);
    let ca_cert = ca.cert.as_deref().unwrap_or("");
    let ca_key = ca.key.as_deref().unwrap_or("");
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
    // Sprig genPrivateKey "rsa": 4096-bit, PKCS#1 PEM. Ring
    // cannot generate RSA keys, so default builds use the
    // RustCrypto rsa crate (#151); FIPS builds use aws-lc-rs
    // via rcgen below.
    #[cfg(not(feature = "fips"))]
    if kind == "rsa" {
        use rsa::pkcs1::{EncodeRsaPrivateKey, LineEnding};
        let mut rng = rsa::rand_core::OsRng;
        let key = rsa::RsaPrivateKey::new(&mut rng, 4096)
            .map_err(|e| anyhow::anyhow!("error: generating RSA key: {e}"))?;
        return key
            .to_pkcs1_pem(LineEnding::LF)
            .map(|pem| pem.to_string())
            .map_err(|e| anyhow::anyhow!("error: encoding RSA key: {e}"));
    }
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
            unreachable!("rsa handled above")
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
