#!/usr/bin/env python3
"""Emit a CycloneDX 1.5 SBOM from Cargo.lock (no extra tooling)."""
import json, re, pathlib
lock = pathlib.Path("Cargo.lock").read_text()
pkgs = re.findall(r'\[\[package\]\]\nname = "([^"]+)"\nversion = "([^"]+)"(?:\nsource = "([^"]+)")?(?:\nchecksum = "([^"]+)")?', lock)
components = []
for name, version, source, checksum in pkgs:
    c = {"type": "library", "name": name, "version": version,
         "purl": f"pkg:cargo/{name}@{version}"}
    if checksum:
        c["hashes"] = [{"alg": "SHA-256", "content": checksum}]
    components.append(c)
root = re.search(r'^name = "kube-oxide"\nversion = "([^"]+)"', lock, re.M)
print(json.dumps({
    "bomFormat": "CycloneDX", "specVersion": "1.5", "version": 1,
    "metadata": {"component": {"type": "application", "name": "kube-oxide",
                               "version": root.group(1) if root else "0.0.0"}},
    "components": components,
}, indent=2))
