use super::*;

/// Pick the discovered definition for a dynamic GVR. A qualified
/// `plural.group` name carries no version (resolve() guesses v1),
/// so match resource+group at whatever version discovery serves
/// first; an explicit `group/version/resource` must match exactly.
/// Either way the discovered scope/kind win over the assumed
/// namespaced/plural fallback.
pub(crate) fn pick_discovered(
    resource: &str,
    dynamic: &Gvr,
    discovered: &[(Gvr, bool, String)],
) -> Option<ResourceDef> {
    let qualified = resource.contains('.') && !resource.contains('/');
    discovered
        .iter()
        .find(|(gvr, _, _)| {
            if qualified {
                gvr.resource == dynamic.resource && gvr.group == dynamic.group
            } else {
                gvr == dynamic
            }
        })
        .map(|(gvr, namespaced, kind)| ResourceDef {
            kind: if kind.is_empty() {
                gvr.resource.clone()
            } else {
                kind.clone()
            },
            namespaced: *namespaced,
            aliases: &[],
            gvr: gvr.clone(),
        })
}

/// Match a user-typed name against discovery: plural, kind,
/// `plural.group`, shortNames (`wdg`), or singular name (#17).
/// Discovery carries shortNames, so this works even when the
/// caller cannot list CRD objects.
pub(crate) fn find_discovered(
    resource: &str,
    discovered: &[crate::client::DiscoveredResource],
) -> Option<ResourceDef> {
    discovered
        .iter()
        .filter(|r| r.verbs.iter().any(|v| v == "list"))
        .find(|r| {
            let qualified = resource
                .split_once('.')
                .map(|(plural, group)| plural == r.gvr.resource && group == r.gvr.group)
                .unwrap_or(false);
            r.gvr.resource == resource
                || r.kind.eq_ignore_ascii_case(resource)
                || qualified
                || r.shortnames.iter().any(|s| s == resource)
                || r.singular_name == resource
        })
        .map(|r| ResourceDef {
            kind: r.kind.clone(),
            namespaced: r.namespaced,
            aliases: &[],
            gvr: r.gvr.clone(),
        })
}

pub(crate) async fn resolve_def(client: &KubeClient, resource: &str) -> Result<ResourceDef> {
    if resource.is_empty() {
        bail!("error: You must specify the type of resource.");
    }
    match resolve(resource, &[]) {
        Some(Resolved::Resource(def)) => Ok(def),
        Some(Resolved::Dynamic(gvr)) => {
            // Scope/version are not knowable from the name alone:
            // a cluster-scoped CRD assumed namespaced would be
            // addressed under the context namespace (404 at best).
            let discovered = client.discover().await.unwrap_or_default();
            Ok(
                pick_discovered(resource, &gvr, &discovered).unwrap_or(ResourceDef {
                    kind: gvr.resource.clone(),
                    namespaced: true,
                    aliases: &[],
                    gvr,
                }),
            )
        }
        _ => {
            // Discovery fallback for CRDs and full names.
            let discovered = client.discover_resources().await.unwrap_or_default();
            if let Some(def) = find_discovered(resource, &discovered) {
                return Ok(def);
            }
            // CRD objects as a last resort (shortNames for a
            // version discovery did not serve).
            let crd_gvr = Gvr::new("apiextensions.k8s.io", "v1", "customresourcedefinitions");
            if let Ok(crds) = client.list(&crd_gvr, None).await {
                for crd in &crds {
                    let crd = crate::types::CustomResourceDefinition::parse(crd);
                    let names = crd.spec.names.as_ref();
                    let plural = names.and_then(|n| n.plural).unwrap_or("");
                    let group = crd.spec.group.unwrap_or("");
                    let hit = plural == resource
                        || format!("{plural}.{group}") == resource
                        || names.and_then(|n| n.singular) == Some(resource)
                        || names
                            .and_then(|n| n.short_names.as_ref())
                            .map(|ss| ss.contains(&resource))
                            .unwrap_or(false);
                    if hit {
                        let versions = crd.spec.versions.as_deref().unwrap_or(&[]);
                        let version = versions
                            .iter()
                            .find(|v| v.storage)
                            .or_else(|| versions.first())
                            .and_then(|v| v.name)
                            .unwrap_or("v1")
                            .to_string();
                        return Ok(ResourceDef {
                            kind: names.and_then(|n| n.kind).unwrap_or(plural).to_string(),
                            namespaced: crd.spec.scope == Some("Namespaced"),
                            aliases: &[],
                            gvr: Gvr::new(group, &version, plural),
                        });
                    }
                }
            }
            bail!("error: the server doesn't have a resource type \"{resource}\"")
        }
    }
}

/// Namespace scope for a namespaced resource: explicit `-n` wins,
/// else the kubeconfig context's namespace (via the client), not a
/// hardcoded "default" — `kubectl config set-context --current
/// --namespace=prod` must affect delete/apply/exec/... alike.
pub(crate) fn scope_ns<'a>(
    opts: &'a GlobalOpts,
    client: &'a KubeClient,
    def: &ResourceDef,
) -> Option<&'a str> {
    if !def.namespaced || opts.all_namespaces {
        None
    } else {
        // An empty -n must never build `namespaces//...` paths:
        // effective_namespace filters it out.
        Some(effective_namespace(opts, client))
    }
}

/// Effective namespace: explicit -n, else context namespace,
/// else "default" — never empty.
pub(crate) fn effective_namespace<'a>(opts: &'a GlobalOpts, client: &'a KubeClient) -> &'a str {
    opts.namespace
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if client.default_namespace.is_empty() {
                "default"
            } else {
                &client.default_namespace
            }
        })
}

/// `scope_ns` for the optional-client (client dry-run, no
/// kubeconfig) paths: no context namespace exists, so the
/// explicit `-n` or "default" applies.
pub(crate) fn scope_ns_optional(
    opts: &GlobalOpts,
    client: Option<&KubeClient>,
    def: &ResourceDef,
) -> Option<String> {
    if !def.namespaced || opts.all_namespaces {
        return None;
    }
    Some(match client {
        Some(client) => effective_namespace(opts, client).to_string(),
        None => opts
            .namespace
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| dry_run_context_namespace(opts))
            .unwrap_or_else(|| "default".into()),
    })
}

/// `resolve_def` for optional-client paths: built-in registry
/// types resolve offline; anything needing discovery (CRDs)
/// errors clearly instead of guessing a plural/scope.
pub(crate) async fn resolve_def_optional(
    client: Option<&KubeClient>,
    resource: &str,
) -> Result<ResourceDef> {
    if let Some(client) = client {
        return resolve_def(client, resource).await;
    }
    if resource.is_empty() {
        bail!("error: You must specify the type of resource.");
    }
    match resolve(resource, &[]) {
        Some(Resolved::Resource(def)) => Ok(def),
        _ => bail!(
            "error: the server doesn't have a resource type \"{resource}\" (no kubeconfig for discovery; --dry-run=client can only preview built-in types offline)"
        ),
    }
}
