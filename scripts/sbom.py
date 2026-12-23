#!/usr/bin/env python3
"""Emit a CycloneDX 1.5 SBOM from Cargo.lock (no extra tooling).

Per-dependency licenses come from `cargo metadata --offline`
(falling back to the local registry cache's Cargo.toml files),
since Cargo.lock does not record them (#56).
"""
import datetime
import json
import os
import pathlib
import subprocess
import tomllib
import uuid

ROOT = pathlib.Path(__file__).resolve().parent.parent
lock = tomllib.loads((ROOT / "Cargo.lock").read_text())
manifest = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]
pkgs = lock.get("package", [])


def bom_ref(pkg):
    return f"{pkg['name']}@{pkg['version']}"


def is_root(pkg):
    return pkg["name"] == manifest["name"] and "source" not in pkg


def dependency_licenses():
    """(name, version) -> SPDX license expression, best effort."""
    licenses = {}
    try:
        out = subprocess.run(
            ["cargo", "metadata", "--offline", "--locked",
             "--format-version", "1"],
            cwd=ROOT, capture_output=True, text=True, timeout=120,
        )
        if out.returncode == 0:
            for pkg in json.loads(out.stdout).get("packages", []):
                if pkg.get("license"):
                    licenses[(pkg["name"], pkg["version"])] = pkg["license"]
    except (OSError, ValueError, subprocess.SubprocessError):
        pass
    # cargo metadata only resolves the current platform/features;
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
    # CycloneDX: a bare SPDX id goes in license.id; compound
    # expressions (OR/AND/WITH/parens) go in expression.
    if all(c.isalnum() or c in "-.+" for c in expression):
        return [{"license": {"id": expression}}]
    return [{"expression": expression}]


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
    source = pkg.get("source", "")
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

# Cargo.lock dependency specs: "name", "name version", or
# "name version (source)". Resolve each to a package bom-ref.
by_name = {}
for pkg in pkgs:
    by_name.setdefault(pkg["name"], []).append(pkg)


def resolve(spec):
    parts = spec.split(" ")
    candidates = by_name.get(parts[0], [])
    if len(parts) > 1:
        candidates = [p for p in candidates if p["version"] == parts[1]]
    if len(parts) > 2:
        src = spec[spec.index("(") + 1 : -1]
        candidates = [p for p in candidates if p.get("source") == src]
    return bom_ref(candidates[0]) if len(candidates) == 1 else None


dependencies = []
for pkg in pkgs:
    depends_on = sorted(
        {ref for dep in pkg.get("dependencies", []) if (ref := resolve(dep))}
    )
    entry = {"ref": bom_ref(pkg)}
    if depends_on:
        entry["dependsOn"] = depends_on
    dependencies.append(entry)

root_component = {
    "type": "application",
    "bom-ref": root_ref,
    "name": manifest["name"],
    "version": root_pkg["version"] if root_pkg else manifest["version"],
}
if manifest.get("license"):
    root_component["licenses"] = [{"license": {"id": manifest["license"]}}]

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
