#!/usr/bin/env python3
"""Emit a CycloneDX 1.5 SBOM for the resolved dependency graph.

Components are filtered to the graph `cargo metadata` resolves
for the requested features (default unless
--no-default-features/--features/--fips say otherwise), so
uncompiled optional crates (the FIPS aws-lc-* crates in a
default build) are not emitted (#133); full Cargo.lock only if
cargo metadata is unavailable. Licenses come from cargo
metadata / registry cache (#56), with legacy Cargo `/`
separators normalized to SPDX `OR` (#133).

Usage: sbom.py [--no-default-features] [--features <list>]...
               [--fips]
"""
import argparse
import datetime
import json
import os
import pathlib
import re
import subprocess
import tomllib
import uuid

ROOT = pathlib.Path(__file__).resolve().parent.parent
lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
manifest = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]
lock_pkgs = lock.get("package", [])


def parse_args():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--no-default-features", action="store_true")
    parser.add_argument("--features", action="append", default=[],
                        help="feature list, as for cargo (repeatable)")
    parser.add_argument("--fips", action="store_true",
                        help="shorthand for --no-default-features --features fips")
    return parser.parse_args()


ARGS = parse_args()


def cargo_metadata():
    cmd = ["cargo", "metadata", "--offline", "--locked",
           "--format-version", "1"]
    if ARGS.no_default_features or ARGS.fips:
        cmd.append("--no-default-features")
    features = list(ARGS.features) + (["fips"] if ARGS.fips else [])
    for feature in features:
        cmd += ["--features", feature]
    try:
        out = subprocess.run(cmd, cwd=ROOT, capture_output=True,
                             text=True, timeout=120)
    except (OSError, subprocess.SubprocessError):
        return None
    if out.returncode != 0:
        return None
    try:
        return json.loads(out.stdout)
    except ValueError:
        return None


METADATA = cargo_metadata()


def bom_ref(pkg):
    return f"{pkg['name']}@{pkg['version']}"


def is_root(pkg):
    return pkg["name"] == manifest["name"] and not pkg.get("source")


def dependency_licenses():
    """(name, version) -> SPDX license expression, best effort."""
    licenses = {}
    if METADATA:
        for pkg in METADATA.get("packages", []):
            if pkg.get("license"):
                licenses[(pkg["name"], pkg["version"])] = pkg["license"]
    # cargo metadata only resolves the requested features;
    # fill gaps from the registry cache.
    cargo_home = pathlib.Path(os.environ.get("CARGO_HOME", "~/.cargo")).expanduser()
    for manifest_path in cargo_home.glob("registry/src/*/*/Cargo.toml"):
        try:
            pkg = tomllib.loads(manifest_path.read_text())["package"]
        except (OSError, KeyError, tomllib.TOMLDecodeError):
            continue
        if pkg.get("license"):
            licenses.setdefault((pkg["name"], pkg["version"]), pkg["license"])
    return licenses


LICENSES = dependency_licenses()


def license_entry(expression):
    # Legacy Cargo `/` means OR; SPDX/CycloneDX requires `OR`.
    expression = re.sub(r"\s*/\s*", " OR ", expression.strip())
    # CycloneDX: a bare SPDX id goes in license.id; compound
    # expressions (OR/AND/WITH/parens) go in expression.
    if all(c.isalnum() or c in "-.+" for c in expression):
        return [{"license": {"id": expression}}]
    return [{"expression": expression}]


def resolved_graph():
    """(packages, {bom-ref: [bom-ref]}) for requested features,
    falling back to full Cargo.lock if metadata unavailable."""
    if METADATA and METADATA.get("resolve"):
        by_id = {pkg["id"]: pkg for pkg in METADATA.get("packages", [])}
        nodes = METADATA["resolve"].get("nodes", [])
        pkgs = [by_id[n["id"]] for n in nodes if n["id"] in by_id]
        deps = {}
        for node in nodes:
            pkg = by_id.get(node["id"])
            if pkg:
                deps[bom_ref(pkg)] = sorted({
                    bom_ref(by_id[d["pkg"]])
                    for d in node.get("deps", []) if d.get("pkg") in by_id})
        return pkgs, deps
    by_name = {}
    for pkg in lock_pkgs:
        by_name.setdefault(pkg["name"], []).append(pkg)

    def resolve(spec):
        parts = spec.split(" ")
        candidates = by_name.get(parts[0], [])
        if len(parts) > 1:
            candidates = [p for p in candidates if p["version"] == parts[1]]
        if len(parts) > 2:
            src = spec[spec.index("(") + 1:-1]
            candidates = [p for p in candidates if p.get("source") == src]
        return bom_ref(candidates[0]) if len(candidates) == 1 else None

    deps = {bom_ref(pkg): sorted(
        {r for d in pkg.get("dependencies", []) if (r := resolve(d))})
        for pkg in lock_pkgs}
    return lock_pkgs, deps


pkgs, graph_dependencies = resolved_graph()

root_pkg = next((p for p in pkgs if is_root(p)), None)
root_ref = bom_ref(root_pkg) if root_pkg else f"{manifest['name']}@{manifest['version']}"

components = []
for pkg in pkgs:
    if is_root(pkg):
        continue  # root is metadata.component, not a component of itself
    comp = {
        "type": "library",
        "bom-ref": bom_ref(pkg),
        "name": pkg["name"],
        "version": pkg["version"],
    }
    source = pkg.get("source", "") or ""
    if source.startswith("registry+"):
        comp["purl"] = f"pkg:cargo/{pkg['name']}@{pkg['version']}"
    elif source.startswith("git+"):
        comp["externalReferences"] = [
            {"type": "vcs", "url": source[len("git+") :].split("#")[0]}
        ]
    # path/workspace deps get no purl: pkg:cargo/ would be invalid for them.
    if pkg.get("checksum"):
        comp["hashes"] = [{"alg": "SHA-256", "content": pkg["checksum"]}]
    expression = LICENSES.get((pkg["name"], pkg["version"]))
    if expression:
        comp["licenses"] = license_entry(expression)
    components.append(comp)

dependencies = []
for pkg in pkgs:
    entry = {"ref": bom_ref(pkg)}
    if depends_on := graph_dependencies.get(bom_ref(pkg), []):
        entry["dependsOn"] = depends_on
    dependencies.append(entry)

# FIPS SBOM must omit non-FIPS crypto crates (#100 item 5)
if ARGS.fips:
    drop = {"ring", "bcrypt", "sha2"}
    components = [c for c in components if c["name"] not in drop]
    deps_out = []
    for d in dependencies:
        if d["ref"].split("@")[0] in drop:
            continue
        depends = d.get("dependsOn", [])
        if depends:
            d["dependsOn"] = [r for r in depends if r.split("@")[0] not in drop]
        deps_out.append(d)
    dependencies = deps_out

root_component = {
    "type": "application",
    "bom-ref": root_ref,
    "name": manifest["name"],
    "version": root_pkg["version"] if root_pkg else manifest["version"],
}
if manifest.get("license"):
    root_component["licenses"] = license_entry(manifest["license"])

print(
    json.dumps(
        {
            "bomFormat": "CycloneDX",
            "specVersion": "1.5",
            "serialNumber": f"urn:uuid:{uuid.uuid4()}",
            "version": 1,
            "metadata": {
                "timestamp": datetime.datetime.now(datetime.timezone.utc)
                .isoformat()
                .replace("+00:00", "Z"),
                "tools": [{"vendor": "kube-oxide", "name": "scripts/sbom.py"}],
                "component": root_component,
            },
            "components": components,
            "dependencies": dependencies,
        },
        indent=2,
    )
)
