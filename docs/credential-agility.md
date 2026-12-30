# Credential and crypto agility

kube-oxide does not invent credential formats; it consumes the
standard Kubernetes/Helm ones, so formats can rotate without a
kube-oxide-specific migration:

- **kubeconfig auth**: bearer tokens, client certificates, exec
  credential plugins (with `expirationTimestamp` refresh), and
  auth-provider entries are all supported. Switching a cluster
  from token to certificate (or rotating either) is a kubeconfig
  change only.
- **TLS**: rustls with ring by default, AWS-LC in the FIPS build;
  the provider is a build-time choice, certificates are standard
  PEM. CA bundles, mTLS client certs, and `--insecure-skip-tls-verify`
  follow kubectl/Helm semantics.
- **Helm registry / repo credentials**: stored in the standard
  Helm/Docker config locations; `helm registry login/logout`
  rotates them. Passwords are never echoed in errors.
- **Release signing**: cosign keyless (Sigstore) over SHA256SUMS;
  no long-lived signing key to rotate or leak.
- **Password hashing in templates**: bcrypt/htpasswd and scrypt
  `derivePassword` follow Sprig semantics; hashes carry their
  algorithm parameters in-band, so parameter upgrades verify old
  hashes and mint new ones.

If a credential format must change (e.g. a future kubeconfig
version), support is added alongside the old format for at least
one minor release and the change is called out in CHANGELOG.md
per the SemVer policy in AGENTS.md.
