// SPDX-License-Identifier: Apache-2.0
//! `HELM_DRIVER=sql` release storage (#148): Postgres backend
//! compatible with upstream Helm's SQL driver
//! (`pkg/storage/driver/sql.go`): `releases_v1` +
//! `custom_labels_v1` tables, `gorp_migrations` bookkeeping
//! (`init` / `custom_labels`), key
//! `sh.helm.release.v1.<name>.v<version>`, body =
//! base64(gzip(release JSON)) — the same payload as the
//! Secret/ConfigMap drivers, so releases written by real Helm
//! are readable here and vice versa.
//!
//! Connection string comes from
//! `HELM_DRIVER_SQL_CONNECTION_STRING` in lib/pq form (URL or
//! keyword/value), with `PG*` environment fallbacks like pq.
//! `sslmode` disable/allow/prefer/require/verify-ca/verify-full
//! plus `sslrootcert`/`sslcert`/`sslkey` follow pq semantics:
//! prefer/require encrypt without verifying unless a root CA
//! file is present, verify-ca checks the chain only,
//! verify-full also checks the hostname.
//!
//! Ring builds only: postgres-protocol's SCRAM/MD5 auth links
//! sha2/md-5, which the FIPS graph must not contain, so a FIPS
//! build fails closed on this driver (like bcrypt templates).

use super::*;

#[cfg(not(feature = "ring"))]
const SQL_FIPS_ERROR: &str = "Error: HELM_DRIVER=sql is not supported in the FIPS build \
     (Postgres SCRAM/MD5 auth is not FIPS-validated); use secret, configmap, or memory";

/// Validate the SQL connection configuration (parse + TLS
/// files) without connecting, so a bad string fails before
/// any cluster mutation (#148).
pub(crate) fn sql_validate() -> Result<()> {
    #[cfg(feature = "ring")]
    {
        imp::parse_connection(&imp::connection_string()).map(|_| ())
    }
    #[cfg(not(feature = "ring"))]
    {
        bail!("{SQL_FIPS_ERROR}")
    }
}

pub(crate) async fn sql_releases(
    namespace: Option<&str>,
) -> Result<Vec<crate::types::HelmRelease>> {
    #[cfg(feature = "ring")]
    {
        imp::releases(namespace).await
    }
    #[cfg(not(feature = "ring"))]
    {
        let _ = namespace;
        bail!("{SQL_FIPS_ERROR}")
    }
}

/// Store one revision: create-only for a new `pending-*`
/// record (a conflict means another operation won the race),
/// upsert for status updates on an existing revision.
pub(crate) async fn sql_store(
    release: &crate::types::HelmRelease,
    create_only: bool,
) -> Result<()> {
    #[cfg(feature = "ring")]
    {
        imp::store(release, create_only).await
    }
    #[cfg(not(feature = "ring"))]
    {
        let _ = (release, create_only);
        bail!("{SQL_FIPS_ERROR}")
    }
}

pub(crate) async fn sql_delete(namespace: &str, release_name: &str, version: u64) -> Result<()> {
    #[cfg(feature = "ring")]
    {
        imp::delete(namespace, release_name, version).await
    }
    #[cfg(not(feature = "ring"))]
    {
        let _ = (namespace, release_name, version);
        bail!("{SQL_FIPS_ERROR}")
    }
}

#[cfg(feature = "ring")]
mod imp {
    use super::*;
    use std::sync::Arc;
    use tokio_postgres::{Client, Config, config::SslMode};

    const SYSTEM_LABELS: [&str; 6] = [
        "name",
        "owner",
        "status",
        "version",
        "createdAt",
        "modifiedAt",
    ];

    pub(super) fn connection_string() -> String {
        std::env::var("HELM_DRIVER_SQL_CONNECTION_STRING").unwrap_or_default()
    }

    fn sql_err(e: tokio_postgres::Error) -> anyhow::Error {
        // tokio-postgres' Display hides the server message
        // behind "db error"; surface it (it never contains
        // the password) like lib/pq does.
        match e.as_db_error() {
            Some(db) => anyhow::anyhow!("Error: SQL storage driver: {}", db.message()),
            None => anyhow::anyhow!("Error: SQL storage driver: {e}"),
        }
    }

    // ---- connection-string parsing ----

    #[derive(Default, Debug, PartialEq)]
    struct SslParams {
        mode: Option<String>,
        rootcert: Option<String>,
        cert: Option<String>,
        key: Option<String>,
        negotiation_direct: bool,
    }

    /// Percent-decode a URL query value (`+` is a space, as in
    /// Go's url.ParseQuery, which lib/pq uses).
    fn percent_decode(raw: &str) -> String {
        let bytes = raw.as_bytes();
        let mut out = Vec::with_capacity(bytes.len());
        let mut i = 0;
        while i < bytes.len() {
            match bytes[i] {
                b'+' => {
                    out.push(b' ');
                    i += 1;
                }
                b'%' if i + 2 < bytes.len() => {
                    let hex = |b: u8| (b as char).to_digit(16).map(|d| d as u8);
                    match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                        (Some(hi), Some(lo)) => {
                            out.push(hi * 16 + lo);
                            i += 3;
                        }
                        _ => {
                            out.push(bytes[i]);
                            i += 1;
                        }
                    }
                }
                b => {
                    out.push(b);
                    i += 1;
                }
            }
        }
        String::from_utf8_lossy_owned(out)
    }

    /// Split `ssl*` parameters (which tokio-postgres does not
    /// accept, except sslmode's disable/prefer/require) out of
    /// a lib/pq connection string, returning the remainder for
    /// tokio-postgres to parse. `sslsni`/`sslcompression` are
    /// dropped: rustls sends SNI for hostnames and never
    /// compresses, matching pq's effective behavior.
    fn extract_ssl_params(raw: &str) -> Result<(String, SslParams)> {
        let mut params = SslParams::default();
        let take = |key: &str, value: String, params: &mut SslParams| match key {
            "sslmode" => params.mode = Some(value),
            "sslrootcert" => params.rootcert = Some(value),
            "sslcert" => params.cert = Some(value),
            "sslkey" => params.key = Some(value),
            "sslnegotiation" => params.negotiation_direct = value == "direct",
            _ => {}
        };
        let trimmed = raw.trim();
        if trimmed.starts_with("postgres://") || trimmed.starts_with("postgresql://") {
            let (base, query) = match trimmed.split_once('?') {
                Some((base, query)) => (base, query),
                None => (trimmed, ""),
            };
            let mut kept = Vec::new();
            for pair in query.split('&').filter(|p| !p.is_empty()) {
                let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
                match key {
                    "sslmode" | "sslrootcert" | "sslcert" | "sslkey" => {
                        take(key, percent_decode(value), &mut params)
                    }
                    "sslnegotiation" => {
                        take(key, percent_decode(value), &mut params);
                        kept.push(pair);
                    }
                    "sslsni" | "sslcompression" => {}
                    _ => kept.push(pair),
                }
            }
            let cleaned = if kept.is_empty() {
                base.to_string()
            } else {
                format!("{base}?{}", kept.join("&"))
            };
            return Ok((cleaned, params));
        }
        // Keyword/value form: key=value pairs, values optionally
        // single-quoted; backslash escapes the next character
        // in both forms (lib/pq grammar).
        let mut kept: Vec<(String, String)> = Vec::new();
        let chars: Vec<char> = trimmed.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i >= chars.len() {
                break;
            }
            let key_start = i;
            while i < chars.len() && chars[i] != '=' && !chars[i].is_whitespace() {
                i += 1;
            }
            let key: String = chars[key_start..i].iter().collect();
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i >= chars.len() || chars[i] != '=' || key.is_empty() {
                bail!(
                    "Error: unable to instantiate SQL driver: \
                     invalid HELM_DRIVER_SQL_CONNECTION_STRING"
                );
            }
            i += 1;
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            let mut value = String::new();
            if i < chars.len() && chars[i] == '\'' {
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                    }
                    value.push(chars[i]);
                    i += 1;
                }
                if i >= chars.len() {
                    bail!(
                        "Error: unable to instantiate SQL driver: \
                         invalid HELM_DRIVER_SQL_CONNECTION_STRING"
                    );
                }
                i += 1;
            } else {
                while i < chars.len() && !chars[i].is_whitespace() {
                    if chars[i] == '\\' && i + 1 < chars.len() {
                        i += 1;
                    }
                    value.push(chars[i]);
                    i += 1;
                }
            }
            match key.as_str() {
                "sslmode" | "sslrootcert" | "sslcert" | "sslkey" => take(&key, value, &mut params),
                "sslnegotiation" => {
                    take(&key, value.clone(), &mut params);
                    kept.push((key, value));
                }
                "sslsni" | "sslcompression" => {}
                _ => kept.push((key, value)),
            }
        }
        let cleaned = kept
            .iter()
            .map(|(k, v)| format!("{k}='{}'", v.replace('\\', "\\\\").replace('\'', "\\'")))
            .collect::<Vec<_>>()
            .join(" ");
        Ok((cleaned, params))
    }

    fn pg_env(name: &str) -> Option<String> {
        std::env::var(name).ok().filter(|v| !v.is_empty())
    }

    fn home_postgresql(file: &str) -> Option<std::path::PathBuf> {
        let home = std::env::var_os("HOME")?;
        let path = std::path::PathBuf::from(home)
            .join(".postgresql")
            .join(file);
        path.exists().then_some(path)
    }

    fn read_pem_file(path: &std::path::Path, what: &str) -> Result<Vec<u8>> {
        // User-named TLS file; cap like other user files.
        use std::io::Read;
        let handle = std::fs::File::open(path)
            .map_err(|e| anyhow::anyhow!("Error: SQL storage driver: open {what} file: {e}"))?;
        let mut bytes = Vec::new();
        handle
            .take(1024 * 1024 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| anyhow::anyhow!("Error: SQL storage driver: read {what} file: {e}"))?;
        if bytes.len() > 1024 * 1024 {
            bail!("Error: SQL storage driver: {what} file too large");
        }
        Ok(bytes)
    }

    /// Chain-only verifier for `sslmode=verify-ca` (and
    /// prefer/require with a root CA file): validates the
    /// chain against the given roots, not the hostname.
    #[derive(Debug)]
    struct VerifyCaVerifier {
        roots: Vec<Vec<u8>>,
        provider: Arc<rustls::crypto::CryptoProvider>,
        /// `verify-full` additionally checks the hostname;
        /// `verify-ca` checks the chain only.
        check_hostname: bool,
    }

    impl rustls::client::danger::ServerCertVerifier for VerifyCaVerifier {
        fn verify_server_cert(
            &self,
            end_entity: &rustls::pki_types::CertificateDer<'_>,
            intermediates: &[rustls::pki_types::CertificateDer<'_>],
            server_name: &rustls::pki_types::ServerName<'_>,
            _ocsp_response: &[u8],
            now: rustls::pki_types::UnixTime,
        ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error>
        {
            // A self-signed server certificate named directly
            // as sslrootcert is a pin (lib/pq/Go accept it in
            // the root pool); webpki chain building does not.
            if self
                .roots
                .iter()
                .any(|root| root.as_slice() == end_entity.as_ref())
            {
                // Pinning must not accept an expired/not-yet-valid
                // certificate: verify validity + signature with
                // the pinned cert as its own trust anchor.
                let cert = webpki::EndEntityCert::try_from(end_entity).map_err(|e| {
                    rustls::Error::General(format!("invalid server certificate: {e}"))
                })?;
                let anchor = webpki::anchor_from_trusted_cert(end_entity).map_err(|e| {
                    rustls::Error::General(format!("invalid pinned certificate: {e}"))
                })?;
                cert.verify_for_usage(
                    self.provider.signature_verification_algorithms.all,
                    &[anchor],
                    &[],
                    now,
                    webpki::KeyUsage::server_auth(),
                    None,
                    None,
                )
                .map_err(|e| {
                    rustls::Error::General(format!("certificate verification failed: {e}"))
                })?;
                if self.check_hostname {
                    let cert = webpki::EndEntityCert::try_from(end_entity).map_err(|e| {
                        rustls::Error::General(format!("invalid server certificate: {e}"))
                    })?;
                    cert.verify_is_valid_for_subject_name(server_name)
                        .map_err(|e| {
                            rustls::Error::General(format!("certificate verification failed: {e}"))
                        })?;
                }
                return Ok(rustls::client::danger::ServerCertVerified::assertion());
            }
            let root_certs: Vec<rustls::pki_types::CertificateDer<'_>> = self
                .roots
                .iter()
                .map(|der| rustls::pki_types::CertificateDer::from(der.as_slice()))
                .collect();
            let anchors: Vec<rustls::pki_types::TrustAnchor<'_>> = root_certs
                .iter()
                .filter_map(|cert| webpki::anchor_from_trusted_cert(cert).ok())
                .collect();
            if anchors.is_empty() {
                return Err(rustls::Error::General(
                    "sslrootcert contains no usable CA certificates".into(),
                ));
            }
            let cert = webpki::EndEntityCert::try_from(end_entity)
                .map_err(|e| rustls::Error::General(format!("invalid server certificate: {e}")))?;
            cert.verify_for_usage(
                self.provider.signature_verification_algorithms.all,
                &anchors,
                intermediates,
                now,
                webpki::KeyUsage::server_auth(),
                None,
                None,
            )
            .map_err(|e| rustls::Error::General(format!("certificate verification failed: {e}")))?;
            if self.check_hostname {
                cert.verify_is_valid_for_subject_name(server_name)
                    .map_err(|e| {
                        rustls::Error::General(format!("certificate verification failed: {e}"))
                    })?;
            }
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }

        fn verify_tls12_signature(
            &self,
            message: &[u8],
            cert: &rustls::pki_types::CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error>
        {
            rustls::crypto::verify_tls12_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn verify_tls13_signature(
            &self,
            message: &[u8],
            cert: &rustls::pki_types::CertificateDer<'_>,
            dss: &rustls::DigitallySignedStruct,
        ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error>
        {
            rustls::crypto::verify_tls13_signature(
                message,
                cert,
                dss,
                &self.provider.signature_verification_algorithms,
            )
        }

        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.provider
                .signature_verification_algorithms
                .supported_schemes()
        }
    }

    /// Parse the connection string and build the rustls config
    /// for its sslmode. No network I/O; TLS files are read so
    /// bad paths fail fast.
    /// lib/pq `PG*` environment fallbacks for fields the
    /// connection string did not set, plus pq defaults
    /// (host localhost, dbname = user).
    fn apply_pg_env(config: &mut Config) -> Result<()> {
        // lib/pq PG* environment fallbacks for unset fields.
        if config.get_hosts().is_empty() {
            match pg_env("PGHOST") {
                Some(hosts) => {
                    for host in hosts.split(',').filter(|h| !h.is_empty()) {
                        config.host(host);
                    }
                }
                None => {
                    config.host("localhost");
                }
            }
        }
        if config.get_ports().is_empty()
            && let Some(port) = pg_env("PGPORT")
        {
            let port: u16 = port.parse().map_err(|_| {
                anyhow::anyhow!("Error: unable to instantiate SQL driver: invalid PGPORT")
            })?;
            config.port(port);
        }
        if config.get_user().is_none()
            && let Some(user) = pg_env("PGUSER").or_else(|| pg_env("USER"))
        {
            config.user(&user);
        }
        if config.get_password().is_none()
            && let Some(password) = pg_env("PGPASSWORD")
        {
            config.password(&password);
        }
        if config.get_dbname().is_none() {
            match pg_env("PGDATABASE") {
                Some(db) => {
                    config.dbname(&db);
                }
                None => {
                    if let Some(user) = config.get_user().map(str::to_string) {
                        config.dbname(&user);
                    }
                }
            }
        }
        if config.get_application_name().is_none()
            && let Some(name) = pg_env("PGAPPNAME")
        {
            config.application_name(&name);
        }
        if config.get_connect_timeout().is_none()
            && let Some(timeout) = pg_env("PGCONNECT_TIMEOUT")
            && let Ok(secs) = timeout.parse::<u64>()
            && secs > 0
        {
            config.connect_timeout(std::time::Duration::from_secs(secs));
        }

        Ok(())
    }

    pub(super) fn parse_connection(raw: &str) -> Result<(Config, Arc<rustls::ClientConfig>)> {
        let (cleaned, ssl) = extract_ssl_params(raw)?;
        let mut config: Config = cleaned.parse().map_err(|_| {
            anyhow::anyhow!(
                "Error: unable to instantiate SQL driver: \
                 invalid HELM_DRIVER_SQL_CONNECTION_STRING"
            )
        })?;
        apply_pg_env(&mut config)?;

        let mode_explicit = ssl.mode.is_some() || pg_env("PGSSLMODE").is_some();
        let mut mode = ssl
            .mode
            .clone()
            .or_else(|| pg_env("PGSSLMODE"))
            .unwrap_or_else(|| "prefer".to_string());
        let rootcert = ssl.rootcert.clone().or_else(|| pg_env("PGSSLROOTCERT"));
        if rootcert.as_deref() == Some("system") {
            if !mode_explicit {
                mode = "verify-full".to_string();
            } else if mode != "verify-full" {
                bail!(
                    "Error: unable to instantiate SQL driver: \
                     sslrootcert=system requires sslmode=verify-full"
                );
            }
        }
        let ssl_mode = match mode.as_str() {
            "disable" => SslMode::Disable,
            // pq `allow` tries plaintext first, then TLS;
            // tokio-postgres has no equivalent, `prefer` is
            // the closest (TLS first, plaintext fallback).
            "allow" | "prefer" => SslMode::Prefer,
            "require" | "verify-ca" | "verify-full" => SslMode::Require,
            other => bail!(
                "Error: unable to instantiate SQL driver: \
                 unsupported sslmode \"{other}\""
            ),
        };
        config.ssl_mode(ssl_mode);

        let tls = build_tls_config(&ssl, &mode, rootcert.as_deref())?;
        Ok((config, tls))
    }

    /// rustls config for the resolved sslmode (see module
    /// docs for pq semantics). Reads TLS files so bad paths
    /// fail before connecting.
    fn build_tls_config(
        ssl: &SslParams,
        mode: &str,
        rootcert: Option<&str>,
    ) -> Result<Arc<rustls::ClientConfig>> {
        crate::crypto::install_crypto_provider()
            .map_err(|e| anyhow::anyhow!("Error: TLS setup: {e}"))?;
        let provider = crate::crypto::crypto_provider();
        let builder = rustls::ClientConfig::builder_with_provider(provider.clone())
            .with_safe_default_protocol_versions()
            .map_err(|e| anyhow::anyhow!("Error: TLS setup: {e}"))?;

        // Root CA resolution, pq-style: explicit sslrootcert,
        // else ~/.postgresql/root.crt when it exists.
        let rootcert_path: Option<std::path::PathBuf> = match rootcert {
            Some("system") => None,
            Some(path) => Some(std::path::PathBuf::from(path)),
            None => home_postgresql("root.crt"),
        };
        let root_ders = |path: &std::path::Path| -> Result<Vec<Vec<u8>>> {
            let pem = read_pem_file(path, "sslrootcert")?;
            let ders = crate::http_client::pem_blocks(&pem, &["CERTIFICATE"], "sslrootcert")?;
            if ders.is_empty() {
                bail!("Error: SQL storage driver: sslrootcert contains no certificates");
            }
            Ok(ders)
        };
        let native_roots = || -> Result<rustls::RootCertStore> {
            let mut roots = rustls::RootCertStore::empty();
            for cert in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(cert);
            }
            if roots.is_empty() {
                bail!("Error: TLS setup: no system root certificates found");
            }
            Ok(roots)
        };
        let builder = match mode {
            "disable" => builder
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(crate::http_client::InsecureVerifier(
                    provider.clone(),
                ))),
            "allow" | "prefer" | "require" => {
                // pq: encrypt without verifying, unless a root
                // CA file is present, which upgrades to
                // verify-ca. A named-but-missing rootcert file
                // is ignored in these modes.
                match rootcert_path.filter(|p| p.exists()) {
                    Some(path) => builder
                        .dangerous()
                        .with_custom_certificate_verifier(Arc::new(VerifyCaVerifier {
                            roots: root_ders(&path)?,
                            provider: provider.clone(),
                            check_hostname: false,
                        })),
                    None => builder
                        .dangerous()
                        .with_custom_certificate_verifier(Arc::new(
                            crate::http_client::InsecureVerifier(provider.clone()),
                        )),
                }
            }
            "verify-ca" => {
                let Some(path) = rootcert_path.filter(|p| p.exists()) else {
                    bail!(
                        "Error: unable to instantiate SQL driver: \
                         sslmode=verify-ca requires an sslrootcert file"
                    );
                };
                builder
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(VerifyCaVerifier {
                        roots: root_ders(&path)?,
                        provider: provider.clone(),
                        check_hostname: false,
                    }))
            }
            "verify-full" => match rootcert_path {
                Some(path) => builder
                    .dangerous()
                    .with_custom_certificate_verifier(Arc::new(VerifyCaVerifier {
                        roots: root_ders(&path)?,
                        provider: provider.clone(),
                        check_hostname: true,
                    })),
                None => builder.with_root_certificates(native_roots()?),
            },
            _ => unreachable!("sslmode validated above"),
        };

        finish_tls_config(builder, ssl, mode)
    }

    /// Client-certificate half of `build_tls_config`:
    /// explicit sslcert/sslkey, else
    /// ~/.postgresql/postgresql.{crt,key} when both exist.
    fn finish_tls_config(
        builder: rustls::ConfigBuilder<rustls::ClientConfig, rustls::client::WantsClientCert>,
        ssl: &SslParams,
        mode: &str,
    ) -> Result<Arc<rustls::ClientConfig>> {
        // Client certificate: explicit sslcert/sslkey, else
        // ~/.postgresql/postgresql.{crt,key} when both exist.
        let cert_path = ssl
            .cert
            .clone()
            .or_else(|| pg_env("PGSSLCERT"))
            .map(std::path::PathBuf::from)
            .or_else(|| home_postgresql("postgresql.crt"));
        let key_path = ssl
            .key
            .clone()
            .or_else(|| pg_env("PGSSLKEY"))
            .map(std::path::PathBuf::from)
            .or_else(|| home_postgresql("postgresql.key"));
        let mut tls = match (cert_path, key_path) {
            (Some(cert), Some(key)) if mode != "disable" => {
                let chain: Vec<rustls::pki_types::CertificateDer<'static>> =
                    crate::http_client::pem_blocks(
                        &read_pem_file(&cert, "sslcert")?,
                        &["CERTIFICATE"],
                        "sslcert",
                    )?
                    .into_iter()
                    .map(rustls::pki_types::CertificateDer::from)
                    .collect();
                let keys = crate::http_client::pem_blocks(
                    &read_pem_file(&key, "sslkey")?,
                    &["PRIVATE KEY", "RSA PRIVATE KEY", "EC PRIVATE KEY"],
                    "sslkey",
                )?;
                if chain.is_empty() || keys.len() != 1 {
                    bail!(
                        "Error: SQL storage driver: sslcert/sslkey do not form \
                         a usable client credential"
                    );
                }
                let key =
                    rustls::pki_types::PrivateKeyDer::try_from(keys.into_iter().next().unwrap())
                        .map_err(|_| {
                            anyhow::anyhow!(
                                "Error: SQL storage driver: sslkey is not a supported private key"
                            )
                        })?;
                builder.with_client_auth_cert(chain, key).map_err(|_| {
                    anyhow::anyhow!(
                        "Error: SQL storage driver: sslcert/sslkey do not form \
                         a usable client credential"
                    )
                })?
            }
            (Some(_), None) | (None, Some(_)) if mode != "disable" => {
                bail!(
                    "Error: unable to instantiate SQL driver: \
                     sslcert and sslkey must be given together"
                );
            }
            _ => builder.with_no_client_auth(),
        };
        if ssl.negotiation_direct {
            tls.alpn_protocols = vec![b"postgresql".to_vec()];
        }
        Ok(Arc::new(tls))
    }

    // ---- connection + schema setup ----

    /// One connection per process, serialized: transactions
    /// need `&mut Client`, and a CLI invocation's storage
    /// operations are sequential anyway.
    type ClientCache = tokio::sync::Mutex<Option<(String, Arc<tokio::sync::Mutex<Client>>)>>;

    fn client_cache() -> &'static ClientCache {
        static CACHE: std::sync::OnceLock<ClientCache> = std::sync::OnceLock::new();
        CACHE.get_or_init(|| tokio::sync::Mutex::new(None))
    }

    async fn sql_client_for(raw: &str) -> Result<Arc<tokio::sync::Mutex<Client>>> {
        let raw = raw.to_string();
        let mut cache = client_cache().lock().await;
        if let Some((cached_raw, client)) = cache.as_ref()
            && *cached_raw == raw
            && !client.lock().await.is_closed()
        {
            return Ok(client.clone());
        }
        let (config, tls) = parse_connection(&raw)?;
        let connector = tokio_postgres_rustls::MakeRustlsConnect::new((*tls).clone());
        let (client, connection) =
            config
                .connect(connector)
                .await
                .map_err(|e| match e.as_db_error() {
                    Some(db) => {
                        anyhow::anyhow!("Error: unable to instantiate SQL driver: {}", db.message())
                    }
                    None => anyhow::anyhow!("Error: unable to instantiate SQL driver: {e}"),
                })?;
        tokio::spawn(async move {
            let _ = connection.await;
        });
        let mut client = client;
        ensure_setup(&mut client).await?;
        let client = Arc::new(tokio::sync::Mutex::new(client));
        *cache = Some((raw, client.clone()));
        Ok(client)
    }

    /// Upstream migrations (`init`, `custom_labels`), applied
    /// only when `gorp_migrations` does not already record
    /// them, so a database set up by real Helm (or a read-only
    /// user against one) needs no DDL privileges here.
    async fn ensure_setup(client: &mut Client) -> Result<()> {
        let applied = async |id: &str| -> Result<bool> {
            match client
                .query_opt("SELECT 1 FROM gorp_migrations WHERE id = $1", &[&id])
                .await
            {
                Ok(row) => Ok(row.is_some()),
                // 42P01 undefined_table: fresh database.
                Err(e) if e.code() == Some(&tokio_postgres::error::SqlState::UNDEFINED_TABLE) => {
                    Ok(false)
                }
                Err(e) => Err(sql_err(e)),
            }
        };
        let init_done = applied("init").await?;
        let labels_done = applied("custom_labels").await?;
        if init_done && labels_done {
            return Ok(());
        }
        let tx = client.transaction().await.map_err(sql_err)?;
        // Serialize first-run setup across processes.
        tx.execute(
            "SELECT pg_advisory_xact_lock(hashtext('helm-oxide-sql-setup'))",
            &[],
        )
        .await
        .map_err(sql_err)?;
        tx.batch_execute(
            "CREATE TABLE IF NOT EXISTS gorp_migrations \
             (id VARCHAR(255) PRIMARY KEY, applied_at TIMESTAMP WITH TIME ZONE)",
        )
        .await
        .map_err(sql_err)?;
        if !init_done {
            tx.batch_execute(
                "CREATE TABLE IF NOT EXISTS releases_v1 (\
                    key VARCHAR(90), \
                    type VARCHAR(64) NOT NULL, \
                    body TEXT NOT NULL, \
                    name VARCHAR(64) NOT NULL, \
                    namespace VARCHAR(64) NOT NULL, \
                    version INTEGER NOT NULL, \
                    status TEXT NOT NULL, \
                    owner TEXT NOT NULL, \
                    createdAt INTEGER NOT NULL, \
                    modifiedAt INTEGER NOT NULL DEFAULT 0, \
                    PRIMARY KEY(key, namespace)); \
                 CREATE INDEX IF NOT EXISTS releases_v1_name_key_idx \
                    ON releases_v1 (name, key); \
                 CREATE INDEX IF NOT EXISTS releases_v1_namespace_idx \
                    ON releases_v1 (namespace); \
                 CREATE INDEX IF NOT EXISTS releases_v1_version_idx \
                    ON releases_v1 (version); \
                 CREATE INDEX IF NOT EXISTS releases_v1_status_idx \
                    ON releases_v1 (status); \
                 CREATE INDEX IF NOT EXISTS releases_v1_owner_idx \
                    ON releases_v1 (owner); \
                 CREATE INDEX IF NOT EXISTS releases_v1_createdat_idx \
                    ON releases_v1 (createdAt); \
                 CREATE INDEX IF NOT EXISTS releases_v1_modifiedat_idx \
                    ON releases_v1 (modifiedAt); \
                 GRANT ALL ON releases_v1 TO PUBLIC; \
                 ALTER TABLE releases_v1 ENABLE ROW LEVEL SECURITY; \
                 INSERT INTO gorp_migrations (id, applied_at) \
                    VALUES ('init', now()) ON CONFLICT (id) DO NOTHING",
            )
            .await
            .map_err(sql_err)?;
        }
        if !labels_done {
            tx.batch_execute(
                "CREATE TABLE IF NOT EXISTS custom_labels_v1 (\
                    releaseKey VARCHAR(64), \
                    releaseNamespace VARCHAR(67), \
                    key VARCHAR(317), \
                    value VARCHAR(63)); \
                 CREATE INDEX IF NOT EXISTS custom_labels_v1_release_idx \
                    ON custom_labels_v1 (releaseKey, releaseNamespace); \
                 GRANT ALL ON custom_labels_v1 TO PUBLIC; \
                 ALTER TABLE custom_labels_v1 ENABLE ROW LEVEL SECURITY; \
                 INSERT INTO gorp_migrations (id, applied_at) \
                    VALUES ('custom_labels', now()) ON CONFLICT (id) DO NOTHING",
            )
            .await
            .map_err(sql_err)?;
        }
        tx.commit().await.map_err(sql_err)
    }

    // ---- release rows ----

    fn release_key(name: &str, version: u64) -> String {
        format!("sh.helm.release.v1.{name}.v{version}")
    }

    /// Non-system labels from the release body, as upstream
    /// stores them in `custom_labels_v1` on Create.
    fn custom_labels(release: &crate::types::HelmRelease) -> Vec<(String, String)> {
        let mut labels: Vec<(String, String)> = release
            .extra
            .get("labels")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter(|(k, _)| !SYSTEM_LABELS.contains(&k.as_str()))
                    .filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_string())))
                    .collect()
            })
            .unwrap_or_default();
        labels.sort();
        labels
    }

    pub(super) async fn releases(
        namespace: Option<&str>,
    ) -> Result<Vec<crate::types::HelmRelease>> {
        releases_for(&connection_string(), namespace).await
    }

    async fn releases_for(
        conn: &str,
        namespace: Option<&str>,
    ) -> Result<Vec<crate::types::HelmRelease>> {
        let client = sql_client_for(conn).await?;
        let client = client.lock().await;
        let rows = match namespace {
            Some(ns) => client
                .query(
                    "SELECT key, namespace, body FROM releases_v1 \
                     WHERE owner = 'helm' AND namespace = $1",
                    &[&ns],
                )
                .await
                .map_err(sql_err)?,
            None => client
                .query(
                    "SELECT key, namespace, body FROM releases_v1 \
                     WHERE owner = 'helm'",
                    &[],
                )
                .await
                .map_err(sql_err)?,
        };
        let label_rows = match namespace {
            Some(ns) => client
                .query(
                    "SELECT releaseKey, releaseNamespace, key, value \
                     FROM custom_labels_v1 WHERE releaseNamespace = $1",
                    &[&ns],
                )
                .await
                .map_err(sql_err)?,
            None => client
                .query(
                    "SELECT releaseKey, releaseNamespace, key, value \
                     FROM custom_labels_v1",
                    &[],
                )
                .await
                .map_err(sql_err)?,
        };
        let mut labels_by_release: std::collections::BTreeMap<
            (String, String),
            Vec<(String, String)>,
        > = std::collections::BTreeMap::new();
        for row in &label_rows {
            let key: String = row.get(0);
            let ns: String = row.get(1);
            let label_key: String = row.get(2);
            let label_value: String = row.get(3);
            if !SYSTEM_LABELS.contains(&label_key.as_str()) {
                labels_by_release
                    .entry((key, ns))
                    .or_default()
                    .push((label_key, label_value));
            }
        }
        let mut releases = Vec::new();
        for row in &rows {
            let key: String = row.get(0);
            let ns: String = row.get(1);
            let body: String = row.get(2);
            let Some(decoded) = crate::helm::decode_release_payload(body.trim()) else {
                continue;
            };
            let mut release = crate::types::HelmRelease::parse(&decoded);
            // A planted row must not impersonate another
            // release: key/namespace columns must match the
            // payload (same check as the Secret driver).
            if release.namespace() != ns || key != release_key(release.name(), release.version()) {
                continue;
            }
            // Upstream List: labels = custom + system labels.
            let mut labels = json!({
                "name": release.name(),
                "owner": "helm",
                "status": release.status(),
                "version": release.version().to_string(),
            });
            if let Some(custom) = labels_by_release.get(&(key, ns)) {
                for (k, v) in custom {
                    labels[k] = json!(v);
                }
            }
            release.extra.insert("labels".to_string(), labels);
            releases.push(release);
        }
        releases.sort_by_key(|r| r.version());
        Ok(releases)
    }

    pub(super) async fn store(
        release: &crate::types::HelmRelease,
        create_only: bool,
    ) -> Result<()> {
        store_for(&connection_string(), release, create_only).await
    }

    async fn store_for(
        conn: &str,
        release: &crate::types::HelmRelease,
        create_only: bool,
    ) -> Result<()> {
        let client = sql_client_for(conn).await?;
        let name = release.name().to_string();
        let namespace = release
            .namespace
            .clone()
            .unwrap_or_else(|| "default".to_string());
        let version = release.version.unwrap_or(1);
        let status = release.status().to_string();
        let key = release_key(&name, version);
        let body = crate::helm::release_payload(&serde_json::to_value(release)?);
        let labels = custom_labels(release);
        for (k, v) in &labels {
            if k.chars().count() > 317 || v.chars().count() > 63 {
                bail!(
                    "Error: SQL storage driver: release label {k:?} exceeds \
                     the custom_labels_v1 column limits"
                );
            }
        }
        let now = crate::resource::now_unix() as i32;
        let mut client = client.lock().await;
        let tx = client.transaction().await.map_err(sql_err)?;
        let insert = "INSERT INTO releases_v1 \
            (key, type, body, name, namespace, version, status, owner, createdAt) \
            VALUES ($1, 'helm.sh/release.v1', $2, $3, $4, $5, $6, 'helm', $7)";
        let inserted = if create_only {
            match tx
                .execute(
                    insert,
                    &[
                        &key,
                        &body,
                        &name,
                        &namespace,
                        &(version as i32),
                        &status,
                        &now,
                    ],
                )
                .await
            {
                Ok(_) => true,
                Err(e) if e.code() == Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION) => {
                    let _ = tx.rollback().await;
                    bail!(
                        "Error: another operation (install/upgrade/rollback) \
                         is in progress"
                    );
                }
                Err(e) => {
                    let _ = tx.rollback().await;
                    return Err(sql_err(e));
                }
            }
        } else {
            // Upsert: status updates keep createdAt and the
            // custom labels written at Create (upstream
            // Update); a fresh row gets its labels below.
            let row = tx
                .query_one(
                    &format!(
                        "{insert} ON CONFLICT (key, namespace) DO UPDATE SET \
                         type = EXCLUDED.type, body = EXCLUDED.body, \
                         name = EXCLUDED.name, version = EXCLUDED.version, \
                         status = EXCLUDED.status, owner = EXCLUDED.owner, \
                         modifiedAt = $8 \
                         RETURNING (xmax = 0) AS inserted"
                    ),
                    &[
                        &key,
                        &body,
                        &name,
                        &namespace,
                        &(version as i32),
                        &status,
                        &now,
                        &now,
                    ],
                )
                .await
                .map_err(sql_err)?;
            row.get::<_, bool>(0)
        };
        if inserted {
            tx.execute(
                "DELETE FROM custom_labels_v1 \
                 WHERE releaseKey = $1 AND releaseNamespace = $2",
                &[&key, &namespace],
            )
            .await
            .map_err(sql_err)?;
            for (k, v) in &labels {
                tx.execute(
                    "INSERT INTO custom_labels_v1 \
                     (releaseKey, releaseNamespace, key, value) \
                     VALUES ($1, $2, $3, $4)",
                    &[&key, &namespace, k, v],
                )
                .await
                .map_err(sql_err)?;
            }
        }
        tx.commit().await.map_err(sql_err)
    }

    pub(super) async fn delete(namespace: &str, release_name: &str, version: u64) -> Result<()> {
        delete_for(&connection_string(), namespace, release_name, version).await
    }

    async fn delete_for(
        conn: &str,
        namespace: &str,
        release_name: &str,
        version: u64,
    ) -> Result<()> {
        let client = sql_client_for(conn).await?;
        let key = release_key(release_name, version);
        let mut client = client.lock().await;
        let tx = client.transaction().await.map_err(sql_err)?;
        tx.execute(
            "DELETE FROM custom_labels_v1 \
             WHERE releaseKey = $1 AND releaseNamespace = $2",
            &[&key, &namespace],
        )
        .await
        .map_err(sql_err)?;
        let deleted = tx
            .execute(
                "DELETE FROM releases_v1 WHERE key = $1 AND namespace = $2",
                &[&key, &namespace],
            )
            .await
            .map_err(sql_err)?;
        if deleted == 0 {
            let _ = tx.rollback().await;
            bail!("Error: release: not found");
        }
        tx.commit().await.map_err(sql_err)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn extract_ssl_params_url_and_keyword_148() {
            let (cleaned, params) = extract_ssl_params(
                "postgres://u:p%40ss@db.example.com:5433/helm\
                 ?sslmode=verify-full&sslrootcert=/etc/ca%20cert.pem&connect_timeout=5",
            )
            .unwrap();
            assert_eq!(
                cleaned,
                "postgres://u:p%40ss@db.example.com:5433/helm?connect_timeout=5"
            );
            assert_eq!(params.mode.as_deref(), Some("verify-full"));
            assert_eq!(params.rootcert.as_deref(), Some("/etc/ca cert.pem"));

            let (cleaned, params) = extract_ssl_params(
                "host=db user='helm user' password='p\\'w\\\\x' dbname=helm \
                 sslmode=require sslcert=/tmp/c.crt sslkey=/tmp/c.key",
            )
            .unwrap();
            assert_eq!(params.mode.as_deref(), Some("require"));
            assert_eq!(params.cert.as_deref(), Some("/tmp/c.crt"));
            assert_eq!(params.key.as_deref(), Some("/tmp/c.key"));
            // Round-trips through tokio-postgres' parser with
            // the quoted values intact.
            let config: Config = cleaned.parse().unwrap();
            assert_eq!(config.get_user(), Some("helm user"));
            assert_eq!(config.get_password(), Some("p'w\\x".as_bytes()));
            assert_eq!(config.get_dbname(), Some("helm"));

            assert!(extract_ssl_params("host").is_err());
            assert!(extract_ssl_params("host='unterminated").is_err());
            let (cleaned, params) = extract_ssl_params("").unwrap();
            assert_eq!(cleaned, "");
            assert_eq!(params, SslParams::default());
        }

        #[test]
        fn parse_connection_sslmodes_148() {
            // Hermetic: explicit sslmode in every string, so
            // PGSSLMODE in the environment cannot interfere.
            let (config, _) = parse_connection("host=db user=u dbname=d sslmode=disable").unwrap();
            assert_eq!(config.get_ssl_mode(), SslMode::Disable);
            let (config, _) = parse_connection("postgres://u@db/d?sslmode=require").unwrap();
            assert_eq!(config.get_ssl_mode(), SslMode::Require);
            let (config, _) = parse_connection("postgres://u@db/d?sslmode=verify-full").unwrap();
            assert_eq!(config.get_ssl_mode(), SslMode::Require);
            // verify-ca without a root CA file fails fast.
            assert!(
                parse_connection(
                    "host=db user=u dbname=d sslmode=verify-ca \
                     sslrootcert=/nonexistent/ca.pem"
                )
                .is_err()
            );
            assert!(parse_connection("host=db sslmode=bogus").is_err());
            assert!(parse_connection("host=db sslmode=prefer sslrootcert=system").is_err());
            // Errors never echo the connection string/password.
            let err = parse_connection("host=db password=hunter2secret sslmode=bogus")
                .unwrap_err()
                .to_string();
            assert!(!err.contains("hunter2secret"), "{err}");
        }

        #[test]
        fn custom_labels_filter_system_148() {
            let release = crate::types::HelmRelease::parse(&json!({
                "name": "web", "namespace": "default", "version": 1,
                "info": {"status": "deployed"},
                "labels": {"team": "a", "status": "deployed", "owner": "helm"}
            }));
            assert_eq!(
                custom_labels(&release),
                vec![("team".to_string(), "a".to_string())]
            );
            assert_eq!(release_key("web", 2), "sh.helm.release.v1.web.v2");
        }

        /// Live Postgres round-trip; set
        /// `HELM_OXIDE_TEST_PG` to a connection string for a
        /// scratch database to run it (not hermetic, ignored
        /// by default).
        #[tokio::test]
        #[ignore = "needs a live Postgres via HELM_OXIDE_TEST_PG"]
        async fn sql_driver_live_roundtrip_148() {
            let Ok(conn) = std::env::var("HELM_OXIDE_TEST_PG") else {
                return;
            };
            let release = crate::types::HelmRelease::parse(&json!({
                "name": "web", "namespace": "team-a", "version": 1,
                "info": {"status": "pending-install"},
                "config": {"replicas": 5},
                "labels": {"team": "a"}
            }));
            let _ = delete_for(&conn, "team-a", "web", 1).await;
            store_for(&conn, &release, true).await.unwrap();
            // Create-only conflict = another operation.
            assert!(store_for(&conn, &release, true).await.is_err());
            let mut deployed = release.clone();
            deployed.set_status("deployed");
            store_for(&conn, &deployed, false).await.unwrap();
            let found_releases = releases_for(&conn, Some("team-a")).await.unwrap();
            let found = found_releases.iter().find(|r| r.name() == "web").unwrap();
            assert_eq!(found.status(), "deployed");
            assert_eq!(found.config, Some(json!({"replicas": 5})));
            assert_eq!(found.extra["labels"]["team"], json!("a"));
            assert_eq!(found.extra["labels"]["owner"], json!("helm"));
            delete_for(&conn, "team-a", "web", 1).await.unwrap();
            assert!(delete_for(&conn, "team-a", "web", 1).await.is_err());
            assert!(
                releases_for(&conn, Some("team-a"))
                    .await
                    .unwrap()
                    .iter()
                    .all(|r| r.name() != "web")
            );
        }
        // Minimal PostgreSQL wire-protocol fake: enough of the
        // extended query protocol for tokio-postgres to run the
        // driver's real queries against in-memory tables, so the
        // SQL driver is covered without a live database.
        #[derive(Default)]
        struct FakePg {
            migrations: std::collections::HashSet<String>,
            releases: std::collections::HashMap<(String, String), String>,
            labels: Vec<(String, String, String, String)>,
        }

        fn pg_msg(kind: u8, body: &[u8]) -> Vec<u8> {
            let mut out = vec![kind];
            out.extend_from_slice(&((body.len() + 4) as i32).to_be_bytes());
            out.extend_from_slice(body);
            out
        }

        fn pg_row_desc(cols: &[(&str, u32)]) -> Vec<u8> {
            let mut body = (cols.len() as i16).to_be_bytes().to_vec();
            for (name, oid) in cols {
                body.extend_from_slice(name.as_bytes());
                body.push(0);
                body.extend_from_slice(&0i32.to_be_bytes());
                body.extend_from_slice(&0i16.to_be_bytes());
                body.extend_from_slice(&oid.to_be_bytes());
                body.extend_from_slice(&(-1i16).to_be_bytes());
                body.extend_from_slice(&(-1i32).to_be_bytes());
                body.extend_from_slice(&0i16.to_be_bytes());
            }
            pg_msg(b'T', &body)
        }

        fn pg_data_row(vals: &[Option<&str>]) -> Vec<u8> {
            let mut body = (vals.len() as i16).to_be_bytes().to_vec();
            for v in vals {
                match v {
                    Some(s) => {
                        body.extend_from_slice(&(s.len() as i32).to_be_bytes());
                        body.extend_from_slice(s.as_bytes());
                    }
                    None => body.extend_from_slice(&(-1i32).to_be_bytes()),
                }
            }
            pg_msg(b'D', &body)
        }

        fn pg_error(code: &str, message: &str) -> Vec<u8> {
            let mut body = Vec::new();
            for (field, value) in [
                (b'S', "ERROR"),
                (b'V', "ERROR"),
                (b'C', code),
                (b'M', message),
            ] {
                body.push(field);
                body.extend_from_slice(value.as_bytes());
                body.push(0);
            }
            body.push(0);
            pg_msg(b'E', &body)
        }

        fn pg_cols(query: &str) -> Option<Vec<(&'static str, u32)>> {
            if query.contains("FROM gorp_migrations") {
                Some(vec![("?column?", 23)])
            } else if query.contains("SELECT key, namespace, body") {
                Some(vec![("key", 1043), ("namespace", 1043), ("body", 25)])
            } else if query.contains("SELECT releaseKey") {
                Some(vec![
                    ("releasekey", 1043),
                    ("releasenamespace", 1043),
                    ("key", 1043),
                    ("value", 1043),
                ])
            } else if query.contains("RETURNING") {
                Some(vec![("inserted", 16)])
            } else if query.contains("pg_advisory") {
                Some(vec![("pg_advisory_xact_lock", 2278)])
            } else {
                None
            }
        }

        fn pg_execute(state: &mut FakePg, query: &str, params: &[String]) -> Vec<u8> {
            let mut out = Vec::new();
            let q = query.trim();
            if q.contains("FROM gorp_migrations") {
                if state.migrations.contains(&params[0]) {
                    out.extend(pg_data_row(&[Some("1")]));
                }
                out.extend(pg_msg(b'C', b"SELECT 1\0"));
            } else if q.contains("SELECT key, namespace, body") {
                let mut n = 0;
                for ((key, ns), body) in state.releases.clone() {
                    if params.is_empty() || params[0] == ns {
                        out.extend(pg_data_row(&[Some(&key), Some(&ns), Some(&body)]));
                        n += 1;
                    }
                }
                out.extend(pg_msg(b'C', format!("SELECT {n}\0").as_bytes()));
            } else if q.contains("SELECT releaseKey") {
                let mut n = 0;
                for (rk, rns, k, v) in state.labels.clone() {
                    if params.is_empty() || params[0] == rns {
                        out.extend(pg_data_row(&[Some(&rk), Some(&rns), Some(&k), Some(&v)]));
                        n += 1;
                    }
                }
                out.extend(pg_msg(b'C', format!("SELECT {n}\0").as_bytes()));
            } else if q.starts_with("INSERT INTO releases_v1") {
                let key = (params[0].clone(), params[3].clone());
                let existed = state.releases.contains_key(&key);
                if existed && !q.contains("ON CONFLICT") {
                    out.extend(pg_error(
                        "23505",
                        "duplicate key value violates unique constraint",
                    ));
                } else {
                    state.releases.insert(key, params[1].clone());
                    if q.contains("RETURNING") {
                        out.extend(pg_data_row(&[Some(if existed { "f" } else { "t" })]));
                        out.extend(pg_msg(b'C', b"INSERT 0 1\0"));
                    } else {
                        out.extend(pg_msg(b'C', b"INSERT 0 1\0"));
                    }
                }
            } else if q.starts_with("DELETE FROM custom_labels_v1") {
                let before = state.labels.len();
                state
                    .labels
                    .retain(|(rk, rns, _, _)| !(rk == &params[0] && rns == &params[1]));
                out.extend(pg_msg(
                    b'C',
                    format!("DELETE {}\0", before - state.labels.len()).as_bytes(),
                ));
            } else if q.starts_with("INSERT INTO custom_labels_v1") {
                state.labels.push((
                    params[0].clone(),
                    params[1].clone(),
                    params[2].clone(),
                    params[3].clone(),
                ));
                out.extend(pg_msg(b'C', b"INSERT 0 1\0"));
            } else if q.starts_with("DELETE FROM releases_v1") {
                let deleted = state
                    .releases
                    .remove(&(params[0].clone(), params[1].clone()))
                    .is_some();
                out.extend(pg_msg(
                    b'C',
                    format!("DELETE {}\0", u8::from(deleted)).as_bytes(),
                ));
            } else if q.contains("pg_advisory") {
                out.extend(pg_data_row(&[Some("")]));
                out.extend(pg_msg(b'C', b"SELECT 1\0"));
            } else {
                // DDL / BEGIN / COMMIT / ROLLBACK via simple or
                // extended protocol: record migrations mentioned.
                if q.contains("'init'") {
                    state.migrations.insert("init".into());
                }
                if q.contains("'custom_labels'") {
                    state.migrations.insert("custom_labels".into());
                }
                let tag = if q.starts_with("BEGIN") {
                    "BEGIN"
                } else if q.starts_with("COMMIT") {
                    "COMMIT"
                } else if q.starts_with("ROLLBACK") {
                    "ROLLBACK"
                } else {
                    "CREATE TABLE"
                };
                out.extend(pg_msg(b'C', format!("{tag}\0").as_bytes()));
            }
            out
        }

        fn fake_pg_server() -> u16 {
            use std::io::{Read, Write};
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            std::thread::spawn(move || {
                let state = std::sync::Arc::new(std::sync::Mutex::new(FakePg::default()));
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { break };
                    let state = state.clone();
                    std::thread::spawn(move || {
                        // Startup phase (handle SSL/GSS refusals).
                        loop {
                            let mut head = [0u8; 8];
                            if stream.read_exact(&mut head).is_err() {
                                return;
                            }
                            let len = i32::from_be_bytes(head[0..4].try_into().unwrap()) as usize;
                            let code = i32::from_be_bytes(head[4..8].try_into().unwrap());
                            let mut rest = vec![0u8; len - 8];
                            if stream.read_exact(&mut rest).is_err() {
                                return;
                            }
                            if code == 80877103 || code == 80877104 {
                                if stream.write_all(b"N").is_err() {
                                    return;
                                }
                                continue;
                            }
                            break;
                        }
                        let mut hello = pg_msg(b'R', &0i32.to_be_bytes());
                        for (k, v) in [
                            ("server_version", "16.0"),
                            ("client_encoding", "UTF8"),
                            ("standard_conforming_strings", "on"),
                        ] {
                            hello.extend(pg_msg(b'S', format!("{k}\0{v}\0").as_bytes()));
                        }
                        hello.extend(pg_msg(b'K', &[0, 0, 0, 1, 0, 0, 0, 2]));
                        hello.extend(pg_msg(b'Z', b"I"));
                        if stream.write_all(&hello).is_err() {
                            return;
                        }
                        let mut statements: std::collections::HashMap<String, String> =
                            Default::default();
                        let mut portals: std::collections::HashMap<String, (String, Vec<String>)> =
                            Default::default();
                        let mut in_tx = false;
                        loop {
                            let mut head = [0u8; 5];
                            if stream.read_exact(&mut head).is_err() {
                                return;
                            }
                            let kind = head[0];
                            let len = i32::from_be_bytes(head[1..5].try_into().unwrap()) as usize;
                            let mut body = vec![0u8; len - 4];
                            if stream.read_exact(&mut body).is_err() {
                                return;
                            }
                            let cstr = |b: &[u8], start: usize| -> (String, usize) {
                                let end = b[start..].iter().position(|c| *c == 0).unwrap() + start;
                                (
                                    String::from_utf8_lossy(&b[start..end]).into_owned(),
                                    end + 1,
                                )
                            };
                            let mut out: Vec<u8> = Vec::new();
                            match kind {
                                b'P' => {
                                    let (name, next) = cstr(&body, 0);
                                    let (query, _) = cstr(&body, next);
                                    statements.insert(name, query);
                                    out.extend(pg_msg(b'1', &[]));
                                }
                                b'B' => {
                                    let (portal, next) = cstr(&body, 0);
                                    let (stmt, mut pos) = cstr(&body, next);
                                    let nfmt =
                                        i16::from_be_bytes(body[pos..pos + 2].try_into().unwrap())
                                            as usize;
                                    pos += 2;
                                    let mut fmts = Vec::new();
                                    for _ in 0..nfmt {
                                        fmts.push(i16::from_be_bytes(
                                            body[pos..pos + 2].try_into().unwrap(),
                                        ));
                                        pos += 2;
                                    }
                                    let nparams =
                                        i16::from_be_bytes(body[pos..pos + 2].try_into().unwrap())
                                            as usize;
                                    pos += 2;
                                    let mut params = Vec::new();
                                    for i in 0..nparams {
                                        let plen = i32::from_be_bytes(
                                            body[pos..pos + 4].try_into().unwrap(),
                                        );
                                        pos += 4;
                                        if plen < 0 {
                                            params.push(String::new());
                                            continue;
                                        }
                                        let raw = &body[pos..pos + plen as usize];
                                        pos += plen as usize;
                                        let fmt = if fmts.len() == 1 {
                                            fmts[0]
                                        } else {
                                            *fmts.get(i).unwrap_or(&0)
                                        };
                                        let query_so_far =
                                            statements.get(&stmt).cloned().unwrap_or_default();
                                        if fmt == 1
                                            && raw.len() == 4
                                            && query_so_far.starts_with("INSERT INTO releases_v1")
                                            && matches!(i, 4 | 6 | 7)
                                        {
                                            params.push(
                                                i32::from_be_bytes(raw.try_into().unwrap())
                                                    .to_string(),
                                            );
                                        } else {
                                            params.push(String::from_utf8_lossy(raw).into_owned());
                                        }
                                    }
                                    let query = statements.get(&stmt).cloned().unwrap_or_default();
                                    portals.insert(portal, (query, params));
                                    out.extend(pg_msg(b'2', &[]));
                                }
                                b'D' => {
                                    let what = body[0];
                                    let (name, _) = cstr(&body, 1);
                                    let query = if what == b'S' {
                                        statements.get(&name).cloned().unwrap_or_default()
                                    } else {
                                        portals.get(&name).map(|p| p.0.clone()).unwrap_or_default()
                                    };
                                    if what == b'S' {
                                        let nparams = query.matches('$').count();
                                        let mut pd = (nparams as i16).to_be_bytes().to_vec();
                                        for i in 0..nparams {
                                            let oid: u32 = if query
                                                .starts_with("INSERT INTO releases_v1")
                                                && matches!(i, 4 | 6 | 7)
                                            {
                                                23
                                            } else {
                                                25
                                            };
                                            pd.extend_from_slice(&oid.to_be_bytes());
                                        }
                                        out.extend(pg_msg(b't', &pd));
                                    }
                                    match pg_cols(&query) {
                                        Some(cols) => out.extend(pg_row_desc(&cols)),
                                        None => out.extend(pg_msg(b'n', &[])),
                                    }
                                }
                                b'E' => {
                                    let (portal, _) = cstr(&body, 0);
                                    let (query, params) =
                                        portals.get(&portal).cloned().unwrap_or_default();
                                    if query.trim_start().starts_with("BEGIN") {
                                        in_tx = true;
                                    }
                                    if query.trim_start().starts_with("COMMIT")
                                        || query.trim_start().starts_with("ROLLBACK")
                                    {
                                        in_tx = false;
                                    }
                                    let mut state = state.lock().unwrap();
                                    out.extend(pg_execute(&mut state, &query, &params));
                                }
                                b'Q' => {
                                    let (query, _) = cstr(&body, 0);
                                    let mut state = state.lock().unwrap();
                                    out.extend(pg_execute(&mut state, &query, &[]));
                                    out.extend(pg_msg(b'Z', if in_tx { b"T" } else { b"I" }));
                                }
                                b'S' => {
                                    out.extend(pg_msg(b'Z', if in_tx { b"T" } else { b"I" }));
                                }
                                b'H' => {}
                                b'C' => {
                                    out.extend(pg_msg(b'3', &[]));
                                }
                                b'X' => return,
                                _ => {}
                            }
                            if !out.is_empty() && stream.write_all(&out).is_err() {
                                return;
                            }
                        }
                    });
                }
            });
            port
        }

        #[tokio::test]
        async fn cov_sql_driver_against_fake_postgres() {
            let port = fake_pg_server();
            let conn = format!("postgres://helm@127.0.0.1:{port}/helm?sslmode=disable");
            let release = crate::types::HelmRelease::parse(&json!({
                "name": "web", "namespace": "team-a", "version": 1,
                "info": {"status": "pending-install"},
                "config": {"replicas": 5},
                "labels": {"team": "a"}
            }));
            store_for(&conn, &release, true).await.unwrap();
            assert!(store_for(&conn, &release, true).await.is_err());
            let mut deployed = release.clone();
            deployed.set_status("deployed");
            store_for(&conn, &deployed, false).await.unwrap();
            let found = releases_for(&conn, Some("team-a")).await.unwrap();
            let web = found.iter().find(|r| r.name() == "web").unwrap();
            assert_eq!(web.status(), "deployed");
            assert_eq!(
                web.extra["labels"]["team"],
                json!("a"),
                "labels: {}",
                web.extra["labels"]
            );
            assert_eq!(releases_for(&conn, None).await.unwrap().len(), 1);
            delete_for(&conn, "team-a", "web", 1).await.unwrap();
            assert!(delete_for(&conn, "team-a", "web", 1).await.is_err());
            assert!(
                releases_for(&conn, Some("team-a"))
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
}
