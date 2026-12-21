#!/usr/bin/env python3
"""从 gpui manifest 派生 cargo-packager `--config` JSON，按需注入 Authenticode 签名。

单一真源仍是 `desktop/crates/qaqh-gpui/Cargo.toml` 的 `[package.metadata.packager]`：
本机自签证书 thumbprint 只经 `--sign-thumbprint` 注入，绝不写回仓库，避免没有证书的
CI runner 在打包时必然失败（ADR-0082）。

cargo-packager 0.11.8 的 `--config` 模式不会从 cargo metadata 派生 `version` /
`binaries_dir` / `out_dir`，所以这里显式补齐。
"""

from __future__ import annotations

import argparse
import json
import tomllib
from pathlib import Path


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", required=True)
    parser.add_argument("--version", required=True)
    parser.add_argument("--binaries-dir", required=True)
    parser.add_argument("--out-dir", required=True)
    parser.add_argument("--sign-thumbprint", default="")
    parser.add_argument("--timestamp-url", default="http://timestamp.digicert.com")
    args = parser.parse_args()

    manifest = Path(args.manifest)
    data = tomllib.loads(manifest.read_text(encoding="utf-8"))
    try:
        config = data["package"]["metadata"]["packager"]
    except KeyError as error:
        raise SystemExit(f"FAIL: missing package.metadata.packager in {manifest}: {error}")

    # tomllib 的表是 dict 子类；过一遍 JSON 保证 serde 拿到的是普通对象。
    config = json.loads(json.dumps(config, ensure_ascii=False))
    # cargo-packager 0.11.8 在 name 缺失时会把 cwd 设成配置文件路径本身（os error 267），必须显式给。
    config["name"] = data.get("package", {}).get("name", "qaqh-gpui")
    config["version"] = args.version
    config["binaries_dir"] = args.binaries_dir
    config["out_dir"] = args.out_dir

    # `--config` 模式会把 cwd 切到配置文件所在目录，manifest 里的相对路径必须在这里绝对化。
    manifest_dir = manifest.parent

    def absolute(value):
        return str((manifest_dir / value).resolve())

    for key in ("icons", "resources"):
        if isinstance(config.get(key), list):
            config[key] = [absolute(item) for item in config[key]]
    nsis = config.get("nsis")
    if isinstance(nsis, dict) and isinstance(nsis.get("installer-icon"), str):
        nsis["installer-icon"] = absolute(nsis["installer-icon"])

    description = data.get("package", {}).get("description")
    if isinstance(description, str) and "description" not in config:
        config["description"] = description

    if args.sign_thumbprint:
        win_cfg = {
            "certificate-thumbprint": args.sign_thumbprint,
            "digest-algorithm": "sha256",
        }
        if args.timestamp_url:
            win_cfg["tsp"] = True
            win_cfg["timestamp-url"] = args.timestamp_url
        else:
            win_cfg["tsp"] = False
        config["windows"] = win_cfg

    print(json.dumps(config, ensure_ascii=False))


if __name__ == "__main__":
    main()
