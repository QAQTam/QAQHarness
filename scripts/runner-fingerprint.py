#!/usr/bin/env python3
"""Record a coarse runner fingerprint.

Hosted runners keep the egress IP (it changes per VM and only locates the
cloud region). Self-hosted runners drop the raw IP and any reverse hostname.
MAC addresses are never collected.
"""

from __future__ import annotations

import base64
import json
import os
import platform
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from datetime import datetime, timezone
from pathlib import Path

LOG_REPO = os.environ.get("FINGERPRINT_REPO", "QAQTam/qaqh-runner-log")


def run(args: list[str], timeout: float = 8) -> str:
    try:
        return subprocess.check_output(
            args,
            text=True,
            stderr=subprocess.DEVNULL,
            timeout=timeout,
        ).strip()
    except (subprocess.SubprocessError, OSError):
        return ""


def cpu_and_memory() -> dict[str, object]:
    system = platform.system()
    if system == "Linux":
        model = ""
        try:
            for line in Path("/proc/cpuinfo").read_text(encoding="utf-8", errors="replace").splitlines():
                if line.lower().startswith("model name"):
                    model = line.split(":", 1)[1].strip()
                    break
        except OSError:
            model = ""
        mem_total = None
        mem_avail = None
        try:
            info = Path("/proc/meminfo").read_text(encoding="utf-8", errors="replace")
            for key, field in (("MemTotal:", "total"), ("MemAvailable:", "avail")):
                for line in info.splitlines():
                    if line.startswith(key):
                        kib = int(line.split()[1])
                        if field == "total":
                            mem_total = kib * 1024
                        else:
                            mem_avail = kib * 1024
        except (OSError, ValueError, IndexError):
            pass
        return {"model": model or None, "count": os.cpu_count(), "memory_bytes": mem_total, "memory_available_bytes": mem_avail}
    if system == "Darwin":
        model = run(["sysctl", "-n", "machdep.cpu.brand_string"])
        mem = run(["sysctl", "-n", "hw.memsize"])
        count = run(["sysctl", "-n", "hw.ncpu"])
        return {
            "model": model or None,
            "count": int(count) if count.isdigit() else os.cpu_count(),
            "memory_bytes": int(mem) if mem.isdigit() else None,
            "memory_available_bytes": None,
        }
    if system == "Windows":
        script = (
            "$cpu = Get-CimInstance Win32_Processor | Select-Object -First 1;"
            "$os = Get-CimInstance Win32_OperatingSystem;"
            "$obj = [pscustomobject]@{"
            "Name=$cpu.Name; Cores=$cpu.NumberOfLogicalProcessors;"
            "Total=$os.TotalVisibleMemorySize; Free=$os.FreePhysicalMemory};"
            "$obj | ConvertTo-Json -Compress"
        )
        raw = run(["powershell", "-NoProfile", "-Command", script], timeout=20)
        try:
            data = json.loads(raw)
            return {
                "model": (data.get("Name") or "").strip() or None,
                "count": data.get("Cores") or os.cpu_count(),
                "memory_bytes": int(data["Total"]) * 1024 if data.get("Total") else None,
                "memory_available_bytes": int(data["Free"]) * 1024 if data.get("Free") else None,
            }
        except (json.JSONDecodeError, TypeError, ValueError, KeyError):
            return {"model": None, "count": os.cpu_count(), "memory_bytes": None, "memory_available_bytes": None}
    return {"model": None, "count": os.cpu_count(), "memory_bytes": None, "memory_available_bytes": None}


def disk() -> dict[str, int | None]:
    try:
        usage = shutil.disk_usage(Path.cwd())
    except OSError:
        return {"total_bytes": None, "free_bytes": None}
    return {"total_bytes": usage.total, "free_bytes": usage.free}


def fetch_json(url: str, headers: dict[str, str], timeout: float) -> dict:
    request = urllib.request.Request(url, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=timeout) as response:
            payload = json.load(response)
    except (urllib.error.URLError, TimeoutError, json.JSONDecodeError, OSError):
        return {}
    return payload if isinstance(payload, dict) else {}


def location(self_hosted: bool) -> dict[str, str | None]:
    info = fetch_json(
        "https://ipinfo.io/json",
        {"User-Agent": "qaqh-runner-fingerprint", "Accept": "application/json"},
        5,
    )
    place = {
        "city": info.get("city"),
        "region": info.get("region"),
        "country": info.get("country"),
        "org": info.get("org"),
    }
    if not self_hosted:
        place["ip"] = info.get("ip")
    imds = fetch_json(
        "http://169.254.169.254/metadata/instance?api-version=2021-02-01",
        {"Metadata": "true"},
        2,
    )
    compute = imds.get("compute") if isinstance(imds.get("compute"), dict) else {}
    if compute.get("location"):
        place["azure_location"] = compute.get("location")
    if compute.get("vmSize"):
        place["azure_vm_size"] = compute.get("vmSize")
    return place


def fingerprint() -> dict:
    environment = os.environ.get("RUNNER_ENVIRONMENT", "")
    self_hosted = environment == "self-hosted"
    hardware = cpu_and_memory()
    return {
        "collected_at": datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ"),
        "repository": os.environ.get("FP_REPOSITORY"),
        "workflow": os.environ.get("FP_WORKFLOW"),
        "run_id": os.environ.get("FP_RUN_ID"),
        "run_attempt": os.environ.get("FP_RUN_ATTEMPT"),
        "job": os.environ.get("FP_JOB"),
        "ref": os.environ.get("FP_REF"),
        "sha": os.environ.get("FP_SHA"),
        "runner": {
            "name": os.environ.get("RUNNER_NAME"),
            "os": os.environ.get("RUNNER_OS"),
            "arch": os.environ.get("RUNNER_ARCH"),
            "environment": environment or None,
            "image_os": os.environ.get("ImageOS"),
            "image_version": os.environ.get("ImageVersion"),
            "hostname": None if self_hosted else socket.gethostname(),
        },
        "cpu": {"model": hardware["model"], "count": hardware["count"]},
        "memory_bytes": hardware["memory_bytes"],
        "memory_available_bytes": hardware["memory_available_bytes"],
        "disk": disk(),
        "location": location(self_hosted),
    }


def write_summary(payload: dict) -> None:
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    if not summary:
        return
    text = json.dumps(payload, indent=2, ensure_ascii=False)
    with open(summary, "a", encoding="utf-8") as handle:
        handle.write("## Runner fingerprint\n\n```json\n")
        handle.write(text)
        handle.write("\n```\n")


def safe_part(value: str) -> str:
    cleaned = re.sub(r"[^A-Za-z0-9._-]+", "-", value).strip("-")
    return cleaned[:80] or "job"


def publish(payload: dict) -> None:
    token = os.environ.get("FINGERPRINT_TOKEN", "").strip()
    if not token:
        print("FINGERPRINT_TOKEN unset; job summary only", file=sys.stderr)
        return
    run_id = safe_part(os.environ.get("FP_RUN_ID", "0"))
    job = safe_part(os.environ.get("FP_JOB", "job"))
    tracking = safe_part(os.environ.get("RUNNER_TRACKING_ID", "runner"))
    relative = Path("runs") / run_id / f"{job}-{tracking}.json"
    header = "AUTHORIZATION: basic " + base64.b64encode(f"x-access-token:{token}".encode()).decode()

    def git(cwd: Path, args: list[str], check: bool = False) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            ["git", "-c", f"http.extraheader={header}", *args],
            cwd=cwd,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=check,
        )

    with tempfile.TemporaryDirectory(prefix="qaqh-fp-") as tmp:
        repo = Path(tmp) / "log"
        cloned = git(Path(tmp), ["clone", "--depth", "1", f"https://github.com/{LOG_REPO}.git", str(repo)])
        if cloned.returncode != 0:
            raise SystemExit("fingerprint clone failed")
        dest = repo / relative
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_text(json.dumps(payload, indent=2, ensure_ascii=False) + "\n", encoding="utf-8")
        git(repo, ["config", "user.name", "github-actions[bot]"], check=True)
        git(repo, ["config", "user.email", "41898282+github-actions[bot]@users.noreply.github.com"], check=True)
        git(repo, ["add", "--", relative.as_posix()], check=True)
        committed = git(repo, ["commit", "-m", f"runner {run_id} {job}"])
        if committed.returncode != 0:
            raise SystemExit("fingerprint commit failed")
        pushed = False
        for _ in range(5):
            if git(repo, ["push", "origin", "HEAD:main"]).returncode == 0:
                pushed = True
                break
            git(repo, ["pull", "--rebase", "origin", "main"])
        if not pushed:
            raise SystemExit("fingerprint push failed")
    print(f"published {relative.as_posix()}", file=sys.stderr)


def main() -> None:
    payload = fingerprint()
    print(json.dumps(payload, indent=2, ensure_ascii=False))
    write_summary(payload)
    publish(payload)


if __name__ == "__main__":
    main()
