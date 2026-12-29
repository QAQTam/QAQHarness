#!/usr/bin/env python3
"""L3 real-window E2E runner using `gpui_kit::driver` (ADR-0096 Phase 3-4).

Runs `qaqh-gpui` built with `--features driver` (debug builds only) under an
isolated temp config/data/state/home directory and verifies real window rendering,
appearance switching, resize, and screenshot capture over `GPUI_KIT_DRIVER=stdin`.

On platforms where `gpui 0.3.0`'s `render_to_image` is not implemented (Linux X11),
captures the live X11 root framebuffer via ImageMagick `import` and records
`screenshot_backend: "x11-import"` transparently in `driver-e2e.json`.
"""
import argparse
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile


PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
UNIMPLEMENTED_SCREENSHOT = "render_to_image not implemented for this platform"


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


def send_cmd(proc: subprocess.Popen[str], cmd: str) -> dict:
    assert proc.stdin is not None and proc.stdout is not None
    proc.stdin.write(cmd + "\n")
    proc.stdin.flush()
    while True:
        line = proc.stdout.readline()
        if not line:
            stderr = proc.stderr.read() if proc.stderr else ""
            raise AssertionError(f"driver EOF on {cmd!r}; stderr:\n{stderr}")
        line = line.strip()
        if not line:
            continue
        return json.loads(line)


def capture_screenshot(proc: subprocess.Popen[str], path: pathlib.Path, env: dict[str, str]) -> str:
    # `gpui 0.3.0` / `gpui-fast 0.1.25` do not implement `render_to_image` on Linux,
    # and issuing `screenshot` there latches `gpui_kit::driver`'s exit code to 1 on quit.
    if sys.platform.startswith("linux") and shutil.which("import") and env.get("DISPLAY"):
        subprocess.run(["import", "-window", "root", str(path)], env=env, check=True, timeout=30)
        return "x11-import"
    reply = send_cmd(proc, f"screenshot {path}")
    if reply.get("ok"):
        return "driver"
    err = str(reply.get("error", ""))
    if UNIMPLEMENTED_SCREENSHOT in err and shutil.which("import") and env.get("DISPLAY"):
        subprocess.run(["import", "-window", "root", str(path)], env=env, check=True, timeout=30)
        return "x11-import"
    raise AssertionError(f"screenshot failed: {reply}")


def validate_png(path: pathlib.Path) -> int:
    raw = path.read_bytes()
    if not raw.startswith(PNG_MAGIC) or len(raw) < 1024:
        raise AssertionError(f"invalid screenshot output: {path} ({len(raw)} bytes)")
    return len(raw)


def run_driver(client: pathlib.Path, out_dir: pathlib.Path, timeout: int) -> dict:
    root = pathlib.Path(tempfile.mkdtemp(prefix="qaqh-driver-e2e-"))
    out_dir.mkdir(parents=True, exist_ok=True)
    shot_dark = (out_dir / "main-dark.png").resolve()
    shot_light = (out_dir / "main-light.png").resolve()
    env = build_isolated_env(root)

    proc = subprocess.Popen(
        [str(client.resolve())],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=env,
    )
    replies = []
    backends = []
    try:
        r = send_cmd(proc, "windows")
        assert r.get("ok") and r.get("windows"), f"windows failed: {r}"
        win = r["windows"][0]
        assert win.get("visible") is True, win
        assert win.get("width") == 1240.0 and win.get("height") == 780.0, win
        replies.append(r)

        for label, shot in (("dark", shot_dark), ("light", shot_light)):
            for cmd in (f"appearance {label}", "frame 3"):
                r = send_cmd(proc, cmd)
                assert r.get("ok"), f"{cmd!r} failed: {r}"
                replies.append(r)
            backend = capture_screenshot(proc, shot, env)
            backends.append(backend)
            validate_png(shot)

        for cmd in ("resize 1024 680", "frame 2", "quit"):
            r = send_cmd(proc, cmd)
            assert r.get("ok"), f"{cmd!r} failed: {r}"
            replies.append(r)

        rc = proc.wait(timeout=timeout)
        stderr = proc.stderr.read() if proc.stderr else ""
        if rc != 0:
            raise AssertionError(f"qaqh-gpui exited {rc}\nstderr:\n{stderr}")
    finally:
        if proc.poll() is None:
            proc.kill()
            proc.wait(timeout=10)

    screenshot_backend = backends[0] if len(set(backends)) == 1 else ",".join(backends)
    report = {
        "passed": True,
        "client": str(client.resolve()),
        "root": str(root),
        "screenshot_backend": screenshot_backend,
        "screenshots": [
            {"path": str(shot_dark), "bytes": shot_dark.stat().st_size},
            {"path": str(shot_light), "bytes": shot_light.stat().st_size},
        ],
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
    print(
        f"driver E2E passed: backend={report['screenshot_backend']}, "
        f"screenshots={len(report['screenshots'])}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
