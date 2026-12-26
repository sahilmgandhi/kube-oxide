#!/usr/bin/env python3
"""Read-only cluster benchmark + parity check (#103).

Compares kubectl-oxide against upstream kubectl (and helm-oxide
against helm, when present) on a real cluster without mutating
anything: every command is a get/list/version call.

Usage:
    python3 scripts/cluster-bench.py --context <ctx> [--runs N]
        [--allow-prod-like] [--json] [--out report.md]
        [--oxide ./target/release/kube-oxide]

Safety: --context is required (never the ambient current-context),
and a context whose name looks like production is refused unless
--allow-prod-like is passed. The report is sanitized: it carries
counts, timings, and versions, never resource names, namespaces,
or the context/cluster name.

Timing uses hyperfine when available, else repeated wall-clock
runs. Peak RSS is parsed from /usr/bin/time (-l on macOS, -v on
GNU/Linux) when available.
"""

import argparse
import json
import os
import platform
import re
import shlex
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

PROD_LIKE = re.compile(r"(prod|production|live)", re.IGNORECASE)

# Read-only command pairs: (label, oxide argv tail, upstream argv).
# {ctx} is replaced with the context name.
KUBECTL_COMMANDS = [
    ("version", ["kubectl", "version", "--context", "{ctx}"],
     ["kubectl", "version", "--context", "{ctx}"]),
    ("get pods -A", ["kubectl", "get", "pods", "-A", "--context", "{ctx}"],
     ["kubectl", "get", "pods", "-A", "--context", "{ctx}"]),
    ("get nodes", ["kubectl", "get", "nodes", "--context", "{ctx}"],
     ["kubectl", "get", "nodes", "--context", "{ctx}"]),
    ("get deploy -A", ["kubectl", "get", "deploy", "-A", "--context", "{ctx}"],
     ["kubectl", "get", "deploy", "-A", "--context", "{ctx}"]),
    ("api-resources", ["kubectl", "api-resources", "--context", "{ctx}"],
     ["kubectl", "api-resources", "--context", "{ctx}"]),
    ("api-resources -o wide", ["kubectl", "api-resources", "-o", "wide", "--context", "{ctx}"],
     ["kubectl", "api-resources", "-o", "wide", "--context", "{ctx}"]),
    ("get pods -A -o wide", ["kubectl", "get", "pods", "-A", "-o", "wide", "--context", "{ctx}"],
     ["kubectl", "get", "pods", "-A", "-o", "wide", "--context", "{ctx}"]),
    ("get pods -A -o json", ["kubectl", "get", "pods", "-A", "-o", "json", "--context", "{ctx}"],
     ["kubectl", "get", "pods", "-A", "-o", "json", "--context", "{ctx}"]),
    ("get all -A", ["kubectl", "get", "all", "-A", "--context", "{ctx}"],
     ["kubectl", "get", "all", "-A", "--context", "{ctx}"]),
    ("get events -A", ["kubectl", "get", "events", "-A", "--context", "{ctx}"],
     ["kubectl", "get", "events", "-A", "--context", "{ctx}"]),
    ("top nodes", ["kubectl", "top", "nodes", "--context", "{ctx}"],
     ["kubectl", "top", "nodes", "--context", "{ctx}"]),
    ("cold api-resources", ["kubectl", "api-resources", "--context", "{ctx}"],
     ["kubectl", "api-resources", "--cached=false", "--context", "{ctx}"]),
    ("warm api-resources", ["kubectl", "api-resources", "--context", "{ctx}"],
     ["kubectl", "api-resources", "--cached=true", "--context", "{ctx}"]),
]
HELM_COMMANDS = [
    ("helm list -A", ["helm", "list", "-A", "--kube-context", "{ctx}"],
     ["helm", "list", "-A", "--kube-context", "{ctx}"]),
]


def run(argv, timeout=120):
    """Run argv, return (rc, stdout, stderr, seconds)."""
    start = time.perf_counter()
    try:
        proc = subprocess.run(
            argv, capture_output=True, text=True, timeout=timeout, check=False
        )
        return proc.returncode, proc.stdout, proc.stderr, time.perf_counter() - start
    except (OSError, subprocess.TimeoutExpired) as err:
        return 1, "", str(err), time.perf_counter() - start


def time_command(argv, runs):
    """Median wall time over `runs`, plus peak RSS in MiB if measurable."""
    times = []
    rss_mib = None
    time_bin = "/usr/bin/time"
    use_time = shutil.which(time_bin) is not None
    for _ in range(runs):
        if use_time:
            flag = "-l" if platform.system() == "Darwin" else "-v"
            rc, _out, err, elapsed = run([time_bin, flag, *argv])
            rss_mib = parse_rss(err, platform.system()) or rss_mib
        else:
            rc, _out, err, elapsed = run(argv)
        if rc != 0:
            return None, rss_mib, err.strip().splitlines()[-1:] or ["failed"]
        times.append(elapsed)
    return statistics.median(times), rss_mib, []


def parse_rss(time_stderr, system):
    """Peak RSS (MiB) from /usr/bin/time output, or None."""
    if system == "Darwin":
        match = re.search(r"(\d+)\s+maximum resident set size", time_stderr)
        return int(match.group(1)) / (1024 * 1024) if match else None
    match = re.search(
        r"Maximum resident set size \(kbytes\):\s*(\d+)", time_stderr
    )
    return int(match.group(1)) / 1024 if match else None


def hyperfine_median(argv, runs):
    """Median seconds via hyperfine, or None if unavailable/failed."""
    if not shutil.which("hyperfine"):
        return None
    with tempfile.NamedTemporaryFile(suffix=".json", delete=False) as tmp:
        tmp_path = tmp.name
    try:
        rc, _out, _err, _elapsed = run(
            ["hyperfine", "--warmup", "1", "--runs", str(runs),
             "--export-json", tmp_path, "--", shlex.join(argv)]
        )
        if rc != 0:
            return None
        with open(tmp_path, "r", encoding="utf-8") as f:
            data = json.load(f)
        return data["results"][0]["median"]
    except (OSError, ValueError, KeyError, IndexError):
        return None
    finally:
        try:
            os.unlink(tmp_path)
        except OSError:
            pass


def row_count(output):
    lines = [line for line in output.splitlines() if line.strip()]
    return max(0, len(lines) - 1)  # minus header


def header_columns(output):
    for line in output.splitlines():
        if line.strip():
            return line.split()
    return []


def api_resource_set(output):
    """Set of resource names from `api-resources` table output."""
    names = set()
    for line in output.splitlines()[1:]:
        parts = line.split()
        if parts:
            names.add(parts[0])
    return names


def table_records(output):
    """Parse table output into lowercase header + whitespace-split rows."""
    header = []
    rows = []
    for line in output.splitlines():
        if not line.strip():
            continue
        parts = line.split()
        if not header:
            header = [c.lower() for c in parts]
        else:
            rows.append(parts)
    return header, rows


def field(row, header, name):
    if name in header:
        idx = header.index(name)
        if idx < len(row):
            return row[idx]
    return ""


def api_resource_records(output):
    """Normalized (name, apigroup, namespaced, kind) records."""
    header, rows = table_records(output)
    records = set()
    for row in rows:
        records.add((
            field(row, header, "name"),
            field(row, header, "apigroup"),
            field(row, header, "namespaced"),
            field(row, header, "kind"),
        ))
    return records


def server_version_from(output):
    m = re.search(r"Server Version:\s*(\S+)", output)
    return m.group(1) if m else None


def json_item_count(output):
    try:
        obj = json.loads(output)
        items = obj.get("items", [])
        return len(items)
    except ValueError:
        return None


def parity(label, oxide_out, upstream_out):
    """Sanitized parity notes + ok flag: counts/columns/sets, never names."""
    notes = []
    ok = True
    if label == "version":
        oxide_v = server_version_from(oxide_out)
        upstream_v = server_version_from(upstream_out)
        if oxide_v and upstream_v:
            notes.append(f"server version equal: {oxide_v == upstream_v}")
            ok = oxide_v == upstream_v
        else:
            notes.append("server version not parseable")
            ok = False
        return notes, ok
    if label == "api-resources" or label.endswith(" api-resources"):
        oxide_records = api_resource_records(oxide_out)
        upstream_records = api_resource_records(upstream_out)
        notes.append(
            f"api-resources records equal ({len(oxide_records)} records)"
        )
        ok = oxide_records == upstream_records
        if not ok:
            notes.append("api-resources records differ")
        return notes, ok
    if "-o json" in label:
        oxide_count = json_item_count(oxide_out)
        upstream_count = json_item_count(upstream_out)
        notes.append(
            f"json items oxide={oxide_count} upstream={upstream_count}"
        )
        ok = oxide_count == upstream_count and oxide_count is not None
        return notes, ok
    oxide_rows, upstream_rows = row_count(oxide_out), row_count(upstream_out)
    notes.append(
        f"rows oxide={oxide_rows} upstream={upstream_rows}"
        + ("" if oxide_rows == upstream_rows else " MISMATCH")
    )
    oxide_cols = [c.lower() for c in header_columns(oxide_out)]
    upstream_cols = [c.lower() for c in header_columns(upstream_out)]
    if oxide_cols and upstream_cols:
        notes.append(
            "columns equal" if oxide_cols == upstream_cols
            else f"columns differ oxide={oxide_cols} upstream={upstream_cols}"
        )
    ok = oxide_rows == upstream_rows and oxide_cols == upstream_cols
    return notes, ok


def tool_version(argv):
    rc, out, _err, _elapsed = run([*argv, "--version"], timeout=15)
    if rc == 0 and out.strip():
        return out.strip().splitlines()[0][:80]
    rc, out, _err, _elapsed = run([*argv, "version", "--client"], timeout=15)
    if rc == 0 and out.strip():
        return out.strip().splitlines()[0][:80]
    return "unknown"


def main(argv=None):
    parser = argparse.ArgumentParser(
        description="Read-only kubectl-oxide vs kubectl cluster benchmark "
                    "and parity check. Never mutates the cluster."
    )
    parser.add_argument("--context", required=True,
                        help="kubeconfig context to benchmark (required; "
                             "the ambient current-context is never used)")
    parser.add_argument("--runs", type=int, default=5,
                        help="timed runs per command (default 5)")
    parser.add_argument("--allow-prod-like", action="store_true",
                        help="allow a context name that looks like production")
    parser.add_argument("--oxide", default="kube-oxide",
                        help="kube-oxide binary (default: kube-oxide on PATH)")
    parser.add_argument("--kubectl", default="kubectl",
                        help="upstream kubectl binary")
    parser.add_argument("--helm", default="helm",
                        help="upstream helm binary (skipped if absent)")
    parser.add_argument("--json", action="store_true",
                        help="emit the report as JSON")
    parser.add_argument("--out", help="also write the report to this file")
    parser.add_argument("--dry-run", action="store_true",
                        help="print the commands that would run and exit")
    args = parser.parse_args(argv)

    if PROD_LIKE.search(args.context) and not args.allow_prod_like:
        parser.exit(
            2,
            f"refusing context {args.context!r}: name looks like production; "
            "pass --allow-prod-like if this is really intended "
            "(commands are read-only, but be sure)\n",
        )
    if args.runs < 1:
        parser.exit(2, "--runs must be at least 1\n")

    commands = list(KUBECTL_COMMANDS)
    if shutil.which(args.helm):
        commands += HELM_COMMANDS

    def fill(template, binary, is_oxide):
        filled = [part.replace("{ctx}", args.context) for part in template]
        return [binary, *filled] if is_oxide else [binary, *filled[1:]]

    if args.dry_run:
        for label, oxide_t, upstream_t in commands:
            print(f"# {label}")
            print("oxide:   ", " ".join(fill(oxide_t, args.oxide, True)))
            upstream_bin = args.helm if label.startswith("helm") else args.kubectl
            print("upstream:", " ".join(fill(upstream_t, upstream_bin, False)))
        return 0

    if not shutil.which(args.oxide) and "/" not in args.oxide:
        parser.exit(2, f"kube-oxide binary not found: {args.oxide}\n")
    if not shutil.which(args.kubectl):
        parser.exit(2, f"upstream kubectl not found: {args.kubectl}\n")

    # Metadata block: scale/version/RTT/auth mode/OS/tool versions.
    # No context, cluster, namespace, or resource names.
    _rc, nodes_out, _err, rtt = run(
        [args.kubectl, "get", "nodes", "--context", args.context,
         "-o", "name"]
    )
    _rc, pods_out, _err, _elapsed = run(
        [args.kubectl, "get", "pods", "-A", "--context", args.context,
         "-o", "name"]
    )
    _rc, version_out, _err, _elapsed = run(
        [args.kubectl, "version", "--context", args.context, "-o", "json"]
    )
    server_version = "unknown"
    try:
        server_version = json.loads(version_out)["serverVersion"]["gitVersion"]
    except (ValueError, KeyError):
        pass
    auth_mode = "unknown"
    rc, config_out, _err, _elapsed = run(
        [args.kubectl, "config", "view", "--minify", "--context", args.context,
         "-o", "jsonpath={.users[0].user}"]
    )
    if rc == 0:
        if "exec" in config_out:
            auth_mode = "exec-plugin"
        elif "auth-provider" in config_out:
            auth_mode = "auth-provider"
        elif "client-certificate" in config_out or "clientCertificate" in config_out:
            auth_mode = "client-cert"
        elif "token" in config_out:
            auth_mode = "token"

    _rc, crds_out, _err, _elapsed = run(
        [args.kubectl, "get", "crds", "--context", args.context, "-o", "name"]
    )
    crds = len([l for l in crds_out.splitlines() if l.strip()])
    helm_releases = None
    if shutil.which(args.helm):
        _rc, helm_out, _err, _elapsed = run(
            [args.helm, "list", "-A", "--kube-context", args.context, "-q"]
        )
        helm_releases = len([l for l in helm_out.splitlines() if l.strip()])
    cpu = "unknown"
    if platform.system() == "Darwin":
        _rc, cpu_out, _err, _elapsed = run(["sysctl", "-n", "machdep.cpu.brand_string"])
        cpu = cpu_out.strip() or "unknown"
    else:
        try:
            with open("/proc/cpuinfo") as handle:
                for line in handle:
                    if line.startswith("model name"):
                        cpu = line.split(":", 1)[1].strip()
                        break
        except OSError:
            pass
    metadata = {
        "crds": crds,
        "helm_releases": helm_releases,
        "cpu": cpu,
        "nodes": len([l for l in nodes_out.splitlines() if l.strip()]),
        "pods": len([l for l in pods_out.splitlines() if l.strip()]),
        "server_version": server_version,
        "rtt_seconds_first_call": round(rtt, 3),
        "auth_mode": auth_mode,
        "os": f"{platform.system()} {platform.machine()}",
        "oxide_version": tool_version([args.oxide]),
        "kubectl_version": tool_version([args.kubectl]),
        "helm_version": tool_version([args.helm]) if shutil.which(args.helm) else None,
        "timing": "hyperfine" if shutil.which("hyperfine") else "wall-clock median",
        "runs": args.runs,
    }

    helm_dynamic = []
    if shutil.which(args.helm):
        _rc, helm_json_out, _err, _elapsed = run(
            [args.helm, "list", "-A", "--kube-context", args.context, "-o", "json"]
        )
        try:
            releases = json.loads(helm_json_out).get("items", [])
        except ValueError:
            releases = []
        if releases:
            first_release = releases[0].get("name", "")
            if first_release:
                helm_dynamic = [
                    ("helm status (1 release)",
                     ["helm", "status", first_release, "--kube-context", "{ctx}"],
                     ["helm", "status", first_release, "--kube-context", "{ctx}"]),
                    ("helm history (1 release)",
                     ["helm", "history", first_release, "--kube-context", "{ctx}"],
                     ["helm", "history", first_release, "--kube-context", "{ctx}"]),
                ]
    commands = list(commands) + helm_dynamic
    results = []
    for label, oxide_t, upstream_t in commands:
        upstream_bin = args.helm if label.startswith("helm") else args.kubectl
        oxide_argv = fill(oxide_t, args.oxide, True)
        upstream_argv = fill(upstream_t, upstream_bin, False)
        if label == "cold api-resources":
            cache_root = os.environ.get("KUBE_OXIDE_CACHE_DIR") or os.path.expanduser("~/.kube/cache")
            discovery_dir = os.path.join(cache_root, "discovery")
            shutil.rmtree(discovery_dir, ignore_errors=True)
        oxide_rc, oxide_out, oxide_err, _ = run(oxide_argv)
        upstream_rc, upstream_out, upstream_err, _ = run(upstream_argv)
        entry = {"command": label, "parity": [], "errors": []}
        if oxide_rc != 0:
            entry["errors"].append(
                f"oxide rc={oxide_rc}: {(oxide_err.strip().splitlines() or [''])[-1]}"
            )
        if upstream_rc != 0:
            entry["errors"].append(
                f"upstream rc={upstream_rc}: "
                f"{(upstream_err.strip().splitlines() or [''])[-1]}"
            )
        if label == "top nodes" and (
            "Metrics API not available" in (upstream_out + upstream_err)
        ):
            entry["skipped"] = "Metrics API not available"
            results.append(entry)
            continue
        if oxide_rc == 0 and upstream_rc == 0:
            notes, parity_ok = parity(label, oxide_out, upstream_out)
            entry["parity"] = notes
            entry["parity_ok"] = parity_ok
            for key, cmd in (("oxide", oxide_argv), ("upstream", upstream_argv)):
                median = hyperfine_median(cmd, args.runs)
                rss = None
                if median is None:
                    median, rss, errs = time_command(cmd, args.runs)
                    entry["errors"].extend(errs)
                else:
                    _m, rss, _e = time_command(cmd, 1)
                entry[f"{key}_median_seconds"] = (
                    round(median, 4) if median is not None else None
                )
                entry[f"{key}_rss_mib"] = round(rss, 1) if rss else None
        results.append(entry)

    report = {"metadata": metadata, "results": results}
    if args.json:
        text = json.dumps(report, indent=2)
    else:
        lines = ["# cluster-bench report (sanitized)", "", "## Metadata", ""]
        lines += [f"- {k}: {v}" for k, v in metadata.items()]
        lines += ["", "## Results", "",
                  "| command | oxide median | upstream median | oxide RSS | upstream RSS | parity |",
                  "|---|---|---|---|---|---|"]
        for entry in results:
            def fmt(value, suffix=""):
                return f"{value}{suffix}" if value is not None else "—"
            lines.append(
                f"| {entry['command']} "
                f"| {fmt(entry.get('oxide_median_seconds'), 's')} "
                f"| {fmt(entry.get('upstream_median_seconds'), 's')} "
                f"| {fmt(entry.get('oxide_rss_mib'), ' MiB')} "
                f"| {fmt(entry.get('upstream_rss_mib'), ' MiB')} "
                f"| {'; '.join(entry['parity'])} |"
            )
            for error in entry["errors"]:
                lines.append(f"  - error: {error}")
        text = "\n".join(lines) + "\n"
    print(text, end="" if text.endswith("\n") else "\n")
    if args.out:
        with open(args.out, "w", encoding="utf-8") as handle:
            handle.write(text)
    failed = any(
        entry["errors"] or not entry.get("parity_ok", True) for entry in results
    )
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
