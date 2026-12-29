#!/usr/bin/env python3
"""L3 real-window E2E runner using `gpui_kit::driver` (ADR-0096 Phase 3).

Runs `qaqh-gpui` built with `--features driver` (debug builds only) under an
isolated temp config/data/state directory and verifies real window rendering,
appearance switching, resize, and screenshot capture over `GPUI_KIT_DRIVER=stdin`.
"""
import argparse
import json
import os
import pathlib
import subprocess
import sys
import tempfile


PNG_MAGIC = b"\x89PNG\r\n\x1a\n"


def build_isolated_env(root: pathlib.Path) -> dict[str, str]:
    env = {k: v for k, v in os.environ.items() if not k.startswith("QAQH_")}
    cfg = root / "config"
    data = root / "data"
    state = root / "state"
    home = root / "home"
    for path in (cfg / "qaqh", data, state, home):
        path.mkdir(parents=True, exist_ok=True)
    env.update(
        {
            "HOME": str(home),
            "USERPROFILE": str(home),
            "XDG_CONFIG_HOME": str(cfg),
            "XDG_DATA_HOME": str(data),
            "XDG_STATE_HOME": str(state),
            "LOCALAPPDATA": str(state),
            "QAQH_ALLOW_TEST_DATA_ROOT": "1",
            "QAQH_DATA_DIR": str(cfg / "qaqh"),
            "GPUI_KIT_DRIVER": "stdin",
            "GPUI_KIT_DRIVER_SIZE": "1240x780",
        }
    )
    return env


def run_driver(client: pathlib.Path, out_dir: pathlib.Path, timeout: int) -> dict:
    root = pathlib.Path(tempfile.mkdtemp(prefix="qaqh-driver-e2e-"))
    out_dir.mkdir(parents=True, exist_ok=True)
    shot_dark = (out_dir / "main-dark.png").resolve()
    shot_light = (out_dir / "main-light.png").resolve()

    commands = [
        "windows",
        "appearance dark",
        "frame 2",
        f"screenshot {shot_dark}",
        "appearance light",
        "frame 2",
        f"screenshot {shot_light}",
        "resize 1024 680",
        "frame 2",
        "quit",
    ]
    payload = "\n".join(commands) + "\n"

    proc = subprocess.run(
        [str(client.resolve())],
        input=payload,
        text=True,
        capture_output=True,
        env=build_isolated_env(root),
        timeout=timeout,
    )
    replies = []
    for line in proc.stdout.splitlines():
        line = line.strip()
        if not line:
            continue
        reply = json.loads(line)
        replies.append(reply)

    if proc.returncode != 0:
        raise AssertionError(
            f"qaqh-gpui exited {proc.returncode}\nstderr:\n{proc.stderr}\nstdout:\n{proc.stdout}"
        )
    if len(replies) != len(commands):
        raise AssertionError(
            f"expected {len(commands)} driver replies, got {len(replies)}: {replies}"
        )
    for cmd, reply in zip(commands, replies):
        if not reply.get("ok"):
            raise AssertionError(f"driver command failed: {cmd!r} -> {reply}")

    for shot in (shot_dark, shot_light):
        raw = shot.read_bytes()
        if not raw.startswith(PNG_MAGIC) or len(raw) < 1024:
            raise AssertionError(f"invalid screenshot output: {shot} ({len(raw)} bytes)")

    report = {
        "passed": True,
        "client": str(client.resolve()),
        "root": str(root),
        "commands": len(commands),
        "screenshots": [str(shot_dark), str(shot_light)],
        "replies": replies,
    }
    report_path = out_dir / "driver-e2e.json"
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    return report


def main() -> int:
    parser = argparse.ArgumentParser(description="Run GPUI driver E2E smoke test")
    parser.add_argument("--client", required=True, type=pathlib.Path)
    parser.add_argument(
        "--out-dir",
        type=pathlib.Path,
        default=pathlib.Path(__file__).resolve().parents[1] / "dist/driver-e2e",
    )
    parser.add_argument("--timeout", type=int, default=60)
    args = parser.parse_args()
    report = run_driver(args.client, args.out_dir, args.timeout)
    print(f"driver E2E passed: {report['commands']} commands, screenshots={report['screenshots']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
