#!/usr/bin/env python3
"""Run a Cargo build command in CI with throttled `==>` progress snapshots.

GitHub Actions logs do not render carriage-return (`\\r`) overwrites. This
wrapper enables Cargo's progress bar, drops noisy `Compiling`/`Checking` lines,
emits throttled `Building [===> ] X/Y` snapshots to stdout, and forwards all
warnings, errors, `Finished`, and other diagnostics to stderr verbatim.

If the wrapped command exits non-zero, the full raw stderr tail is dumped so
nothing useful is ever hidden.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import tempfile
import time

ANSI_RE = re.compile(r"\x1b\[[0-9;?]*[A-Za-z]")
PROGRESS_RE = re.compile(r"^\s*Building\s+\[[^\]]*\]\s+(\d+)/(\d+)\b")
NOISE_RE = re.compile(r"^\s*(Compiling|Checking|Fresh)\s+")


def strip_ansi(text: str) -> str:
    return ANSI_RE.sub("", text)


def read_records(stream):
    """Yield (record_text, delimiter) splitting on \\r or \\n."""
    buf = []
    while True:
        ch = stream.read(1)
        if not ch:
            if buf:
                yield "".join(buf), ""
            break
        if ch in ("\r", "\n"):
            yield "".join(buf), ch
            buf.clear()
        else:
            buf.append(ch)


def main() -> int:
    if len(sys.argv) < 2:
        sys.stderr.write("usage: ci-build-progress.py <command> [args...]\n")
        return 2

    if hasattr(sys.stderr, "reconfigure"):
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")

    cmd = sys.argv[1:]
    env = os.environ.copy()
    env.setdefault("CARGO_TERM_PROGRESS_WHEN", "always")
    env.setdefault("CARGO_TERM_PROGRESS_WIDTH", "60")
    env.setdefault("CARGO_TERM_COLOR", "always")
    env.setdefault("CARGO_TERM_UNICODE", "false")

    min_interval = float(os.environ.get("CI_PROGRESS_INTERVAL_SEC", "5"))
    min_percent_step = float(os.environ.get("CI_PROGRESS_STEP_PCT", "5"))

    last_emit_time = 0.0
    last_emit_pct = -100.0
    last_progress_line = ""
    last_printed_progress = ""
    raw_log = tempfile.NamedTemporaryFile(
        mode="w", encoding="utf-8", errors="replace", suffix=".log", delete=False
    )
    raw_log_path = raw_log.name

    try:
        proc = subprocess.Popen(
            cmd,
            env=env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
            errors="replace",
            bufsize=1,
        )
        assert proc.stderr is not None

        for raw, delim in read_records(proc.stderr):
            raw_log.write(raw + (delim if delim else "\n"))
            clean = strip_ansi(raw).strip().replace("\u2026", "...")
            if not clean:
                continue

            m = PROGRESS_RE.match(clean)
            if m:
                done, total = int(m.group(1)), int(m.group(2))
                pct = (done / total * 100.0) if total > 0 else 0.0
                now = time.monotonic()
                last_progress_line = clean
                if (
                    done == total
                    or (pct - last_emit_pct) >= min_percent_step
                    or (now - last_emit_time) >= min_interval
                ):
                    sys.stderr.write(f"[progress] {clean} ({pct:.0f}%)\n")
                    sys.stderr.flush()
                    last_emit_time = now
                    last_emit_pct = pct
                    last_printed_progress = clean
                continue

            if NOISE_RE.match(clean):
                continue

            sys.stderr.write(raw + "\n")
            sys.stderr.flush()

        rc = proc.wait()
        raw_log.close()

        if last_progress_line and rc == 0 and last_progress_line != last_printed_progress:
            sys.stderr.write(f"[progress] {last_progress_line} (done)\n")
            sys.stderr.flush()

        if rc != 0:
            sys.stderr.write(
                f"\n[ci-build-progress] command exited with {rc}; tail of raw stderr:\n"
            )
            with open(raw_log_path, "r", encoding="utf-8", errors="replace") as fh:
                lines = fh.read().splitlines()
            for line in lines[-200:]:
                if not PROGRESS_RE.match(strip_ansi(line).strip()):
                    sys.stderr.write(line + "\n")
            sys.stderr.flush()

        return rc
    finally:
        try:
            raw_log.close()
        except Exception:
            pass
        try:
            os.remove(raw_log_path)
        except OSError:
            pass


if __name__ == "__main__":
    raise SystemExit(main())
