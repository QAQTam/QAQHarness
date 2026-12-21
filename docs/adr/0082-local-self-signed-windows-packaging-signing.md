# ADR-0082: Windows 打包接入本机自签 Authenticode 签名

- 状态：已采纳（本机实测签名链；CI 明确保持未签名）· 2026-12-21
- 关联：ADR-0081（统一发布打包入口）、ADR-0080（MXC 与 MXC 遥测空路径）

## 1. 背景

`just release` 在 Windows 上产出 NSIS `setup.exe`，但产物完全未签名。用户希望在打包基础上加一次本地自检签名，并要求四个原生二进制（`qaqh` / `qaqh-gpui` / `qaqh-tui` / `qaqh-pet`）都覆盖。

本机已有 `signtool.exe`（Windows SDK 10.0.26100.0）但没有可用的代码签名证书；GitHub Actions runner 上更不可能有开发者的本机证书。

## 2. 决策

1. **本机自签证书**：`CN=QAQHarness Local Code Signing, O=QAQTam, E=tsy3minso@gmail.com`，RSA-2048 / SHA-256，EKU 仅代码签名，有效期至 2028-12-21，thumbprint `627926FB7A3CF925A9F1356DFDB9D89336395B3D`。
   - PFX / CER / 密码文件全部落在仓库外 `C:\Users\QAQTam\.qaqh\signing\`，绝不入库。
   - 用 Windows sudo 1.0.1（UAC 确认）把 `.cer` 导入 `LocalMachine\Root` 与 `LocalMachine\TrustedPublisher`，本机验签为 `Valid`。
2. **签名分工**：cargo-packager 0.11.8 的原生 Authenticode 只签 `main_binary`（这里是 `qaqh-gpui`）以及 NSIS 安装包与卸载器；另外三个二进制由 `scripts/nsis-package.ps1` 在暂存前用 `signtool sign /fd SHA256 /sha1 <thumb>` 签。四处加安装包共五个验签点，签名者 thumbprint 不符即中止（Fail-Closed）。
3. **thumbprint 不写进仓库**：`scripts/packager-config.py` 从 `desktop/crates/qaqh-gpui/Cargo.toml` 的 `[package.metadata.packager]` 派生 `--config` JSON，仅在收到 `--sign-thumbprint` 时注入 `[windows]` 签名段（并补齐 `--config` 模式不会自动派生的 `version` / `binaries_dir` / `out_dir` / `description`）。`just nsis` 默认注入本机 thumbprint，CI 通过 `QAQH_SIGN_THUMBPRINT: ""` 显式关闭。
4. **顺序**：签名 → 验签 → 写 `.sha256`。签名会改变文件字节，校验和必须在签名之后计算。
5. **不开时间戳**：自签证书没有可信 TSA，`tsp = false`。因此证书 2028 年过期后这些签名会失效；正式发布需要 CA 证书并开启 TSP。
6. 既有 `CN=WinUITest` 证书保留不动。

## 3. 被否决方案

- **把 thumbprint 硬编码进 `Cargo.toml` 的 `[package.metadata.packager.windows]`**：CI runner 没有这张证书，`can_sign()` 会变真然后 `signtool` 必败，直接打断发布流水线。
- **用 `cargo-packager signer`（minisign）替代 Authenticode**：只产出 `.sig` 完整性文件，不解决 Windows 发布者信任，且 CLI 无 `verify` 子命令。
- **只签 `setup.exe`**：用户明确要求四个 exe 都覆盖；安装包内的二进制未签会让“已验证发布者”只覆盖外壳。
- **在签名前算 `.sha256`**：签名改变字节，校验和会全错。

## 4. 实测记录

- 用现有四个二进制 + 临时目录实跑 `cargo-packager --config <生成配置> --formats nsis`：主二进制由 cargo-packager 签，另三个由 `signtool` 签，安装包与卸载器由 cargo-packager 签；`Get-AuthenticodeSignature` 对 `qaqh-gpui.exe` / `qaqh.exe` / `qaqh-tui.exe` / `qaqh-pet.exe` / `setup.exe` 五个文件全部返回 `Valid`，thumbprint 均为 `627926FB…`。
- 未签名路径（CI 口径）实跑 `cargo-packager --formats nsis --release --out-dir <tmp>`：成功产出安装包，签名状态 `NotSigned`，证明 CI 不会被本机证书牵连。
- 过程中发现并绕过 cargo-packager 0.11.8 两个缺陷：①`--config` 路径解析时若 `name` 缺失会 `set_current_dir` 到配置文件本身（os error 267），故生成配置显式写 `name`；②`--config` 模式会把 cwd 切到配置所在目录，故 `icons` / `resources` / `nsis.installer-icon` 在生成配置里绝对化。

## 5. 未验范围

- 未在本机跑完整 `just nsis` 的四二进制 release 重编（宿主机资源保护）；签名链验证以现有二进制 + 临时目录产包完成。
- CI 三平台实跑仍未触发；CI 侧明确走未签名路径。
- 其他机器默认不信任这张自签证书；需要把 `qaqh-local-codesign.cer` 导入目标机器的 Root + TrustedPublisher。
- 正式 CA 证书 / Azure Trusted Signing / macOS 签名与公证均未纳入本 ADR。

## 6. 回滚

删除 `scripts/packager-config.py`、恢复 `scripts/nsis-package.ps1` 的签名/验签段与 `justfile` 的 `sign_thumb`、清空 `release.yml` 的 `QAQH_SIGN_THUMBPRINT`。若要撤销本机信任：

```
sudo certutil -delstore Root 627926FB7A3CF925A9F1356DFDB9D89336395B3D
sudo certutil -delstore TrustedPublisher 627926FB7A3CF925A9F1356DFDB9D89336395B3D
```
