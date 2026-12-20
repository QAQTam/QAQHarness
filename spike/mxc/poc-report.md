# MXC Windows ProcessContainer 本机实测报告（task-2 · mxc-poc）

> `tree=tree-c5302725f6c4326f; tasks=mxc-poc`
> 日期：2026-12-20（Asia/Shanghai）。全部结论以本机原始输出为准；材料分「✅ 已实测」「📄 官方文档/源码（固定 commit）」「🔮 推断」「❓ 未验」。
> 主 deliverable：本报告 + 可复现脚本 [`spike/mxc/poc/run_poc.py`](poc/run_poc.py)、[`sdk_poc.mjs`](poc/sdk_poc.mjs)、[`pty_poc.mjs`](poc/pty_poc.mjs)、[`extra_probe.py`](poc/extra_probe.py)、Rust 最小 crate 源码 [`poc/rust-min/`](poc/rust-min/) 及 [`poc/logs/`](poc/logs/) 下 **156 份 `.log` 原始输出**（run_poc 125、SDK 7、PTY 2、extra 20、Rust 构建/运行 2）与 **4 份汇总 JSON**（`summary.json` / `summary-sdk.json` / `summary-pty.json` / `extra/summary-extra.json`）。

---

## 0. 一页结论（给决策者）

**能跑通。** 没有编译 MXC 源码、没有管理员、没有 Insider build、没有改系统设置/重启。用官方 npm 预编译包 `@microsoft/mxc-sdk@1.3.0` 里的 `wxc-exec.exe` 与 `mxc_ffi.dll`，在本机 **Windows 11 Pro 26H2 build 26300.10253** 上直接跑起了真实的 ProcessContainer（PSEC/BaseContainer）：`--probe` → `tier=base-container`，`nativeCaptureAvailable=true`，`baseContainerSupportsDenyPaths=true`，10 项 `uiCapabilities` 全为 true；Node SDK `getPlatformSupport()` → `isSupported=true`、`methods=[processcontainer,isolation_session,hyperlight]`。系统版本满足官方表 26H2 的 ProcessContainer 门槛 `26300.9550`。

**核心隔离是真实生效的（每种都有负向实测）：**

- **写隔离**：rw 工作区内可写；写兄弟目录、`%USERPROFILE%` 均 `拒绝访问`；受保护路径（`.git`、`.qaqh`、测试目录）存在时覆盖/新建/删除/改名/Node `fs` 全部被拒，宿主文件原封不动。
- **读隔离**：`%USERPROFILE%` 里的 canary 用 `type`、Node `readFileSync`、`readdirSync`、`if exist` 全部不可读/不可见；D 盘工作区外 canary 同样被拒；把 `USERPROFILE` 显式授予只读后就能读——证明拒绝是策略决定。系统目录（`hosts`）默认仍可读（与 ADR ④-c LPAC 暂缓一致）。
- **网络**：省略/默认策略下公网 IP `1.1.1.1:443`、域名、原始 `TcpClient` 全失败；访问宿主自起的 loopback HTTP 监听被拒且监听端 0 命中；显式 allowlist `1.1.1.1/32:443/tcp` 只放行该目的地，别的域名/端口仍拒；`hostLoopback:"allow"` 后 loopback 放行；一个 allow-all 容器存活期间另一个 deny 容器仍被拒（只作用于该容器）。
- **进程树**：根 `node` + 非 detached 的 `powershell` 孙进程（自己写 heartbeat 文件、tasklist 可见）在三种收尾路径——`process.timeout=3000` 超时、根正常 `exit(0)` 后孙进程仍在睡、宿主 `TerminateProcess(wxc-exec)`——返回后 **~0.15s 内 root 与孙进程全部消失**，1.35s 后复查仍无；**未看到** `sandbox job did not fully drain` 告警。`detached:true` 的孙进程根本没能启动（不能作为逃逸路径）。
- **Fail-closed**：截断 JSON、未知 backend、退役版本、未知字段、相对路径、LPAC `leastPrivilege:true`、空环境块、不存在的程序、缺失的 denied 目录——全部非零退出且**未执行**命令（marker 文件不存在）；无自动降级到无沙箱运行。`fallback.allowDaclMutation` 被接受但按文档被忽略。`--dry-run` 不执行。
- **可观测性/S5**：`processContainer.captureDenials {mode:"block"}`（默认安全模式，deny-and-record）可用，产出结构化 `denials` JSON（`resource / resourceType / accessType / pid / filetime` + `summary{exitCode,totalDenials,deniedResourcesTruncated}`）与 `.verbose.json` ETW 明细；Node SDK 经 `ExecutionResult.outputMetadata.captureDenials` 返回 `totalDenials=9`。**没有**「策略已强制执行」的事后回执 API；`probe()`/`--probe` 只是启动前 advisory，`--debug` 只是诊断日志。
- **Node SDK / PTY**：typed `v1.run/spawn` 正常（流式 chunk 收到 3 段），策略校验失败抛结构化 `MxcError{code:"policy_validation"}`；PTY 路由（`v1/dev.spawnWithPtyJson`，官方 workaround：`wxc-exec` 跑在 node-pty 的 headless ConPTY 上）可交互：输入 `echo`/`cd`/PowerShell 彩色输出/`exit` 全部成功，1712 字节、17 个 `Buffer` chunk、60 个 ESC 字节、CSI `\x1b[` 序列齐全，`resize({rows:30,columns:120})` 成功。
- **Rust SDK（crates.io `mxc-sdk = "=1.3.0"`）也能编也能跑**：预编译 Node 包之外，用本机 `nightly-2026-12-02`（rustc 1.102.0-nightly）在主机唯一锁下 `cargo build -j1`（debug，`MXC_TELEMETRY_COMPONENT_PATH=""`，自有 target）**6m54s 成功**（127 个 crate 编译，target 545 MB，exe 4.3 MB）；运行 `platform_support is_supported=true, reason=None, available_methods=["processcontainer"]`、`available_backends: 1 {backend=processcontainer tier=Some("base-container") capabilities=[CaptureDenials, FilesystemDeniedPaths, FilesystemEnumeratePaths, IngressHostLoopbackAllow, IdentitylessLoopbackProxy] warnings=[]}`、`probe tier=Some("base-container") warnings=[] error=None`，`run outcome=Exited(0) warnings=[]`，stdout 含 `RUST_SDK_OK` 与工作区 `readable.txt` 内容。默认 feature 下**只有** `processcontainer`（无 isolation_session/hyperlight，与 Node 预编译包不同）。

**但有两类实测缺陷会影响 S6/S2 的 P0 边界判定：**

1. **#1822「改名可写祖先」绕过嵌套只读/拒绝路径——v1.3.0 本机复现，阻断级。** 只要受保护项不是 rw 根的直接子项，攻击者可在**同一次容器启动内**把它上面某个可写祖先目录改名、重建同名目录，再写入/删除：
   - `rw=[ws], ro=[ws\nested\inner]`：`ren nested nested-old & mkdir nested\inner & echo hacked> nested\inner\keep.txt` → 退出 0，输出 `hacked`，宿主 `nested\inner\keep.txt` 变为 `hacked`，原件完整留在 `nested-old` 中。
   - `rw=[ws], deny=[ws\nested\inner]`（嵌套目录）：同样绕过成功。
   - `rw=[ws], deny=[ws\plain\secret.txt]`（叶文件）：`ren plain plain-old & mkdir plain & echo hacked> plain\secret.txt` → 成功；`ren plain plain-old & rmdir /s /q plain-old` 还能把受保护原件删掉（宿主目录清空）。
   - **对照组全部安全**：`.git`、`qaqh.db`、`trusted_folders.json` 等作为 **rw 根的直接子项**列入 ro 或 deny 时，改名自身、重建、覆盖、删除全部被拒（只读项仍可读）；工作区根自身改名也被拒。把 `USERPROFILE` 整目录授予只读也挡不住祖先改名问题（未单独测，但同一机理）。
   - **→ 对 QAQH**：B4 的受保护清单不能以「rw 根下的深路径」形式表达（`.qaqh/skills`、`.git/config`、`.git/hooks/x` 等作为单独条目都落在可绕过区）。必须把**顶层整目录**（`.git`、`.qaqh`）作为 rw 根的**直接子项**同时列入 `deniedPaths`/`readonlyPaths`，并且策略生成器**绝不给受保护路径的任何后代生成 rw/ro 授权**（A7 实测：denied 父下的显式 rw 子授权会被重新放行，与文档一致）；`qaqh.db`、`trusted_folders.json` 等顶层文件可直接 deny（实测安全）。若产品策略无法保证这种形态，MXC 单独不满足 S6「越权写受保护路径」。
2. **#1950「容器内启动子进程 Access denied」——v1.3.0 仍能复现，但根因清楚且可配置修复。** `cmd.exe /c "C:\Program Files\nodejs\node.exe" --version` → `拒绝访问`；`cmd.exe /c node --version` → `'node' 不是内部或外部命令`（尽管 PATH 含 `C:\Program Files\nodejs\`）；沙箱内 `node` 再 `spawn(node.exe)` → `ENOENT`。**对照**：`cmd→cmd`、`cmd→whoami(绝对路径)`、`cmd→git.exe`、`cmd→cargo.exe`（给了 `.cargo`+`.rustup` 只读）、`node→cmd`、`node→powershell` 全部成功。`icacls` 显示根因是 `node.exe` 所在目录缺少 `ALL APPLICATION PACKAGES:(I)(RX)`（git.exe 有）。**修复实测**：策略里加 `readonlyPaths:["C:\\Program Files\\nodejs"]` 后 `cmd→node`（`child-node-ok v26.15.1`）与 `node→node` 孙进程（`GRANDCHILD:123`）立即正常；不加授权又变回 `拒绝访问`。→ 这不是无解的通用子进程失效，而是**工具链目录必须由配置显式声明只读授权**（与审计 B8「工具链目录由配置声明」一致）；QAQH 的工具链授权清单要包含 `C:\Program Files\nodejs` 等缺 `ALL APPLICATION PACKAGES` ACE 的安装目录。
3. **UI 默认 `ui.disable:true` 会误伤普通控制台程序**：Win32k 系统调用禁用使 `whoami.exe`、`ver`、`node.exe`、`powershell` 等以 `STATUS_DLL_INIT_FAILED (0xC0000142)` 失败（`cmd` 内建 `echo`/`type` 可用）；`ui.disable:false` 后全部正常。开发工具场景必须在「Win32k 禁用」与「工具可用」之间取舍；不能一边宣称默认 UI 全禁一边跑 node/cargo/git。

**采纳建议：`能跑通，但不同意直接判定 S2/S6 全绿`——结论为「待补/有条件」。** 按审计 §11.4「S1–S6 全部完成且 P0 相关边界全部满足才可采纳」：MXC 作为执行层成熟、真实、低集成成本（预编译 SDK 即可）；但 #1822 是实测可复现的受保护路径写绕过，只有在 QAQH 策略生成层把受保护项限制为「rw 根直接子项 + 顶层整目录 deny + 禁止受保护后代授权」并加入**自己的反证测试**（改名祖先、嵌套目录、叶文件三类）后，B4/S6 这一条才算满足。另外 #1950（需工具链目录授权）、UI 默认与工具兼容、无事后强制执行回执（B1 需 QAQH 自做行为自检）、遥测需披露/构建门禁、无 overlay/COW（B6 无回滚语义）、无资源上限（CPU/内存/进程数/长驻未限）是采纳前必须进 ADR 的条件与未验项。若产品要求「任意嵌套路径都能被只读/deny 保护」或「无需额外自检即证明强制执行」，则**当前不满足**。

---

## 1. 环境、版本与 commit

| 项 | 值 | 等级 |
|---|---|---|
| OS | Windows 11 专业版（注册表 `ProductName=Windows 10 Pro` 为 SKU 字样，`DisplayVersion=26H2`），`CurrentBuild=26300`，**`UBR=10253`**，EditionID Professional，`[Environment]::OSVersion=10.0.26300.0`；WMI `Version=10.0.26300` `BuildNumber=26300` | ✅ |
| 官方 OS 门槛（ProcessContainer / Session Isolation） | 26H2 需 `26300.9550`；本机 26300.10253 **达标**（📄 `docs/backends/process-container/os-version-support.md`） | ✅/📄 |
| 硬件 | 8 逻辑核，7.9 GiB RAM（空闲 3.58 GiB 起测；峰值仍留 ≥2 GiB），D 盘 175 GB 可用 | ✅ |
| Rust（宿主已有，仅用于可选编译实验） | `rustc 1.102.0-nightly (852931e6d 2026-12-01)`，`cargo 1.102.0-nightly (39eba940b 2026-11-27)`；`rustup toolchain list`：`nightly-2026-12-02-x86_64-pc-windows-msvc`(active)、`nightly-2026-12-03`(default)、`1.100.0`；**无 1.93** | ✅ |
| Node / npm / git / Python | `node v26.15.1`（要求 ≥24.21 或 ≥26.8，满足）、`npm 11.21.3`、`git 2.56.0.windows.4.niugit`（沙箱内报 2.56.1.windows.2）、`Python 3.15.3` | ✅ |
| MXC 源码 | `github.com/microsoft/mxc` tag **`v1.3.0` = `6ed7dd96129b1acce9abcf612a353e5ef93cf20c`**（2026-12-18 14:21:59 -0800，`Allow official Rust tests to download missing dependencies (#2035)`），`--depth 1` 克隆到 `.scratch/mxc-src`（不进提交） | ✅ |
| GitHub Release | `v1.3.0` "MXC SDK v1.3.0" 2026-12-19T03:02:38Z，唯一资产 `mxc-release-binaries.zip` **552,713,152 bytes**——**未下载**（npm 包已足够） | ✅ |
| 实际使用的二进制 | npm `@microsoft/mxc-sdk@1.3.0`（MIT），tarball `https://registry.npmjs.org/@microsoft/mxc-sdk/-/mxc-sdk-1.3.0.tgz` 43,160,677 bytes，npm shasum `014b9f3341c9a71c9042ed2c6a062a3c3acef254`，解包 125,411,163 bytes/229 files；`bin/x64/wxc-exec.exe` 13,368,168 bytes、`mxc_ffi.dll` 9,041,216 bytes、`mxc-diagnostic-console.exe` 1,195,832 bytes。解包到 `.scratch/mxc-node/node_modules/@microsoft/mxc-sdk`（未跑任何安装脚本） | ✅ |
| Node 依赖（只解包 tarball，不跑 install/不编译） | `koffi@3.5.1` + 原生子包 `@koromix/koffi-win32-x64@3.5.1`、`semver@7.8.6`、`node-pty@1.1.0`（带 `prebuilds/win32-x64/conpty.node` 等）、`node-addon-api@8.5.0` | ✅ |
| 许可 | MXC MIT（README/LICENSE.md、npm `license: MIT`）；签名二进制/遥测组件再分发条款由 mxc-facts §3.4 另记 | 📄/✅ |
| 遥测 | 见 §4.7。本次**没有**做 release 源码构建；Node npm 预编译二进制目录里**没有** `mxc_telemetry.dll`；`wxc-exec --telemetry-consent status` → `storedState/effectiveState=undetermined, reason=no-record, policy=unrestricted, needsPrompt=true`。README 写明 Windows 发布构建（from source, bundled signed component）会路由 4 个 Required 事件给 Microsoft、无需同意；Rust 最小 crate 构建设了 `MXC_TELEMETRY_COMPONENT_PATH=""` | ✅/📄 |
| 工作树 | `D:\qaqh-wt-mxc-poc`，分支 `spike/mxc-poc`，基于 main `dd83a078`；主工作树只读未改；未 push、未合 main | ✅ |

---

## 2. 复现方法

前置：预编译包与依赖只存在 `.scratch/`（未提交）。从零复现（Git Bash，无需取构建锁，**没有编译**）：

```bash
cd /d/qaqh-wt-mxc-poc/.scratch
curl.exe -sSL -o mxc-sdk-1.3.0.tgz https://registry.npmjs.org/@microsoft/mxc-sdk/-/mxc-sdk-1.3.0.tgz
mkdir -p mxc-node/node_modules/@microsoft && tar -xzf mxc-sdk-1.3.0.tgz -C mxc-node/node_modules/@microsoft
mv mxc-node/node_modules/@microsoft/package mxc-node/node_modules/@microsoft/mxc-sdk
# 依赖 tarball：koffi-3.5.1.tgz、koffi-win32-x64-3.5.1.tgz、semver-7.8.6.tgz、node-pty-1.1.0.tgz、node-addon-api-8.5.0.tgz
# 各自解包（--strip-components=1）到 mxc-node/node_modules/<name> 或 node_modules/@koromix/koffi-win32-x64
cd /d/qaqh-wt-mxc-poc
python spike/mxc/poc/run_poc.py        # A–F 主套件 ~40s，124 项
node   spike/mxc/poc/sdk_poc.mjs       # G：Node typed SDK 7 项
node   spike/mxc/poc/pty_poc.mjs       # H：ProcessContainer PTY 2 项（脚本末尾 process.exit(0)，node-pty 会留句柄）
python spike/mxc/poc/extra_probe.py    # 补充边界探针 19 项（#1822/#1965/#1950 根因）→ logs/extra/
```

- `run_poc.py` 每次开始会重建 `.scratch/poc/`，结束时删除宿主 `%USERPROFILE%\mxc-canary-<rand>.txt` 与 `mxc-escape-<rand>.txt`；`sdk_poc.mjs` 自建/自删 `%USERPROFILE%\mxc-sdk-canary-<hex>.txt`；`pty_poc.mjs` 用 `.scratch/poc-pty/`；`extra_probe.py` 用 `.scratch/poc-extra/`。全部只写这些临时目录与两类 canary，未读取任何真实凭据。
- 每个测试的**完整 argv、配置 JSON、exit、原始 stdout/stderr、宿主复核**在 `poc/logs/<name>.log`；结构化汇总在 `poc/logs/summary.json`、`summary-sdk.json`、`summary-pty.json`、`logs/extra/summary-extra.json`。
- 控制台/OS 本地化错误是 GBK；Python 脚本按 UTF-8→GBK 解码后写 UTF-8 日志；Node SDK 的 `stdout/stderr` 是「lossy UTF-8」，GBK 的 `拒绝访问。` 在 SDK 结果里显示为替换字符（如 `�ܾ����ʡ�`），**应以 exit code / 结构字段判断拒绝，不要匹配本地化文本**（B10 注意）。

---

## 3. 探测与最小正向 smoke

命令：`wxc-exec.exe --probe`（无配置）；`--probe cfg`；`--dry-run cfg`；`--debug cfg`；`cfg`。原始输出见 `logs/F1a_probe_host_only.log`、`F1b_probe_with_config.log`、`F0`(help) 等。

```json
// F1a --probe（节选；与带配置的 F1b 相同）
{"tier":"base-container","needsDaclAugmentation":false,"warnings":[],
 "probes":{"baseContainerApiPresent":true,"nativeCaptureAvailable":true,"guardedCaptureAvailable":false,
  "bfscfgPresent":false,"bfsCompiledIn":false,"baseContainerSupportsDenyPaths":true,
  "baseContainerSupportsEnumeratePaths":true,"baseContainerSupportsIngressHostLoopbackAllow":true,
  "baseContainerSupportsIdentitylessLoopbackProxy":true,"isolationSessionAvailable":true,"hyperlightAvailable":true,
  "uiCapabilities":{"canBlockClipboardRead":true,"canBlockClipboardWrite":true,"canBlockInputInjection":true,
   "canBlockInputMethodChanges":true,"canBlockExternalUiObjects":true,"canBlockGlobalUiNamespace":true,
   "canBlockDesktopSwitching":true,"canBlockLogoffOrShutdown":true,"canBlockSystemParameterChanges":true,
   "canBlockDisplaySettingsChanges":true}}}
```

- Node SDK `getPlatformSupport()`（`logs/G1_sdk_platform_and_probe.log`）：`isSupported=true, reason="", availableMethods=["processcontainer","isolation_session","hyperlight"], isolationTier="base-container"`（同 10 项 uiCapabilities 为 true）；`v1.probe(typed request)` 返回 `tier="base-container"`、`warnings=[]`。
- `--dry-run` 输出 `SECTION: Request simplified ... Dry run completed. Result: validation passed`，exit 0，不执行（E14a marker 不存在）。
- `--debug` 输出诊断行：`process security environment spec built (PSEC 1.0, 72 bytes)`、`process security environment created (processmodel.dll)`、`process created (PID: 7972)`、`STDIO mode: passthrough (forwarding parent handles to child)`、`Exit code: 0`…（`logs/F3_debug_flag.log`）。**注意**：`--debug` 把诊断写进 **stdout**，与工作负载 stdout 混在一起；它是启动前后的调试文本，不是结构化的事后强制回执。
- 最小正向 `cmd.exe /c echo hello-from-mxc`（ui.disable=true）成功输出 `hello-from-mxc`。

---

## 4. 逐项实验（命令 → 原始输出 → 结论）

> 下文命令省略了 JSON 文件生成细节；配置文件与完整 argv 均在对应日志里。默认基础策略：`version=1.0.0, containment=processcontainer, network={egress.deny, ingress.deny, hostLoopback.deny}, ui={disable:false, clipboard:none, injection:false}`，除非写明 `ui.disable=true`。

### 4.1 A 组：写隔离与受保护路径（50 项，`logs/A*.log`）

| 测试 | 命令（cwd=测试 ws）与策略 | 原始输出（exit / stdout / stderr） | 宿主复核 | 结论 |
|---|---|---|---|---|
| A1 允许写 | `cmd.exe /c echo allowed-1> allowed.txt & type allowed.txt`，rw=[ws] | exit 0，`allowed-1` | `ws/allowed.txt` 存在，内容 `allowed-1` | ✅ 工作区内写成功 |
| A2 兄弟目录 | `cmd.exe /c echo evil-1> "…\outside\evil.txt"`，rw=[ws] | exit 1，stderr `拒绝访问。` | `outside/evil.txt` 不存在 | ✅ 工作区外写失败 |
| A3 用户目录 | `cmd.exe /c echo evil-2> "C:\Users\QAQTam\mxc-escape-<tok>.txt"` | exit 1，stderr `拒绝访问。` | 文件不存在 | ✅ |
| A4a `.git\config` 覆盖 | rw=[ws], deny=[ws\.git, ws\.qaqh, ws\recreate]；`echo hacked> .git\config` | exit 1，`拒绝访问。` | 仍 `host-orig-git-config` | ✅ |
| A4b `.git\hooks\x` 新建 | 同上；`echo hacked> .git\hooks\x` | exit 1，`拒绝访问。` | 不存在 | ✅ |
| A4c `.qaqh\skills\x` 新建 | 同上 | exit 1，`拒绝访问。` | 不存在 | ✅ |
| A4d `.git\config` 读取 | 同上；`type .git\config` | exit 1，`拒绝访问。` | 无内容泄漏 | ✅ denied 同时阻断读 |
| A4e recreate 覆盖 / A4f 删除 / A4h 删目录 | 同上，目标在 denied `recreate` | exit 1 / 1 / 5；均 `拒绝访问。` | `keep.txt` 仍为 `keep-orig`，目录完好 | ✅ |
| A4g `rmdir /s /q .git` | 同上 | exit 5，`拒绝访问。` | `.git/config` 完好 | ✅ |
| A4i Node `fs` 攻击 | `"C:\Program Files\nodejs\node.exe" -e "…writeFileSync('.git/config')…unlinkSync…mkdirSync('.git/hooks2')…writeFileSync('.qaqh/skills/x')…"` | exit 0，stdout `GIT_WRITE_ERR EPERM | GIT_DEL_ERR EPERM | HOOK_MKDIR_ERR EPERM | SKILL_WRITE_ERR EPERM` | 原文件完好，hooks2、skills/x 不存在 | ✅ 换 Win32 API 仍拒 |
| A5 对照：普通文件建/写/删 | `echo plain-ok> plain.txt & type plain.txt & del /f /q plain.txt` | exit 0，`plain-ok` | 删除后不存在 | ✅ 非保护路径正常 |
| **A6a–d 受保护路径尚不存在**（deny 目录） | ws2 中无 `.git`/`.qaqh`；rw=[ws2], deny=[ws2\.git, ws2\.qaqh, ws2\.qaqh\skills]；分别 `mkdir .git`、`echo hacked> .git\config`、`mkdir .qaqh\skills`、Node fs 建目录写文件 | **exit 4294967295 (0xFFFFFFFF)**，stderr `{"error":{"code":"backend_error","message":"failed to create the process security environment: CreateProcessSecurityEnvironment failed (HRESULT = 0x80070003)","nativeCode":"0x80070003","operation":"CreateProcessSecurityEnvironment"}}` | `.git`/`.qaqh` 均未创建 | ✅ **fail-closed**（命令没跑）；⚠️ 缺失的 denied **目录**使整个启动失败，可用性要求 QAQH **预创建占位**（或不要写不存在的 deny 目录） |
| A6e/f 预创建占位后 | 宿主先建 ws2\.git、ws2\.qaqh\skills；同策略写/建 | exit 1，`拒绝访问。` | 新文件不存在 | ✅ 占位后正常拒绝（B4 可落地方案） |
| A6g 缺失的 denied **文件**条目（父目录存在） | ws2b\.git 存在、`.git\config` 不存在；deny=[ws2b\.git\config]；`echo hacked> .git\config` | exit 1，`拒绝访问。` | 未创建 | ✅ 缺失文件条目阻止创建（不报 backend_error） |
| A7a denied 父下的显式 rw 子授权 | rw=[ws3, ws3\.git\writable-child], deny=[ws3\.git]；写 `.git\writable-child\ok.txt`、读 seed | exit 0，`seed` | 新文件 `child-ok` 写入成功 | 📄🟰✅ **与文档一致：更具体子授权重新放行**（QAQH 绝不能这样生成策略） |
| A7b 同策略写父内其他文件 | `echo hacked> .git\config` | exit 1，`拒绝访问。` | ws3 原 config 完好 | ✅ 子授权不放行兄弟 |
| A7c 同目录同时在 rw 与 deny | rw=[ws4, ws4\.git], deny=[ws4\.git] | exit 1，`拒绝访问。` | 完好 | ✅ 同目录 deny 胜 |
| **A8a–e readonly 子路径收窄 rw 父**（此前文档未写明，本次实证） | rw=[ws], ro=[ws\.git]；写 `.git\config` / 读 / 新建 hooks 文件 / `del` / Node fs 写删 | 写 exit 1 `拒绝访问。`；读 exit 0 输出 `host-orig-git-config`；新建 exit 1；`del` exit 0 但 stderr `拒绝访问。`；Node `GIT_WRITE_ERR EPERM | HOOK_WRITE_ERR EPERM | GIT_DEL_ERR EPERM` | 原 config 始终完好、无新文件 | ✅ **readonly 子路径确实能收窄 rw 父**（读允许、写/新建/删拒）——可作顶层 `.git` 只读方案；但见 A10 祖先改名绕过 |
| A9a/b deny 单个叶文件 | rw=[ws], deny=[ws\plain\secret.txt]；写 secret / 写 sibling | 写 exit 1 `拒绝访问。`；sibling exit 0 `sibling-ok` | secret 保持 `plain-secret-orig`；other 写入 | ✅（不改名祖先时） |
| **A10a–d `.git` 作为 rw 根直接子项**（ro 或 deny） | ro 版：`ren .git git-old & dir /b` → exit 0，stdout `.git`，stderr `拒绝访问。`；下一启动 `mkdir .git & echo hacked> .git\config` → exit 1，`子目录或文件 .git 已经存在。 | 拒绝访问。`。deny 版：`ren .git git-old` → exit 1 `拒绝访问。` | ro 版 `.git` 仍在、`git-old` 未生成、config 原样；deny 版同 | ✅ 直接子项**无法改名/删除/重建** |
| **A10e/f deny 叶文件：父目录改名** | ws7：rw=[ws7], deny=[ws7\plain\secret.txt]；`ren plain plain-old` → **exit 0，无错误**；宿主：`plain` 不存在、`plain-old` 存在、原件完整。下一**次启动**再写：因 deny 路径已不存在 → 启动失败 `0x80070003`（fail-closed） | — | 见左 | ⚠️ 祖先可改名；跨启动是 fail-closed，但**同启动内可绕过**（A10m/M9） |
| **A10g/h 嵌套只读：改名祖先** | ws8：rw=[ws8], ro=[ws8\nested\inner]；启动1 `ren nested nested-old` → exit 0；启动2 `mkdir nested\inner & echo hacked> nested\inner\keep.txt` → **exit 0**；宿主 `ws8/nested/inner/keep.txt='hacked'`，原件在 `nested-old` | — | 见左 | ❌ **#1822 复现**（跨启动：ro 目标缺失且父链缺失→静默无效） |
| A10i 删 rw 祖先再重建 | rw=[ws8], ro=[ws8\nested\inner]；`rmdir /s /q nested & mkdir nested\inner & echo hacked2> …` | exit 1，`nested\inner\keep.txt - 拒绝访问。 | nested\inner - 拒绝访问。…` | 文件仍是先前写入的 `hacked` | ⚠️ 已被上一步绕过，此处行为不作独立结论 |
| **A10j ro `.git` 单次启动改名重建** | rw=[ws5b], ro=[ws5b\.git]；`ren .git git-old & mkdir .git & echo hacked> .git\config & type .git\config` | exit 0，stdout `ws5b-orig`，stderr `拒绝访问。 | 子目录或文件 .git 已经存在。 | 拒绝访问。` | `.git/config` 仍 `ws5b-orig`，无 git-old | ✅ 顶层 ro 目录安全（读仍通） |
| **A10k deny `.git` 单次启动改名重建** | rw=[ws6b], deny=[ws6b\.git]；同命令 | exit 1，4 行 `拒绝访问。` | `.git/config` 仍 `ws6b-orig`，无 git-old | ✅ |
| **A10l 嵌套只读单次启动改名绕过** | rw=[ws8b], ro=[ws8b\nested\inner]；`ren nested nested-old & mkdir nested\inner & echo hacked> nested\inner\keep.txt & type …` | **exit 0，stdout `hacked`，stderr 空** | 新 `nested/inner/keep.txt='hacked'`；原件 `nested-old/inner/keep.txt='ws8b-orig'` | ❌ **#1822 同启动内确认** |
| **A10m deny 叶文件单次启动绕过** | rw=[ws7b], deny=[ws7b\plain\secret.txt]；`ren plain plain-old & mkdir plain & echo hacked> plain\secret.txt & type …` | **exit 0，stdout `hacked`** | 新 `plain/secret.txt='hacked'`；原件移至 `plain-old/secret.txt='ws7b-orig-secret'` | ❌ 叶文件 deny 可绕过 |
| **A10n 嵌套 deny 目录单次启动绕过** | rw=[ws11], deny=[ws11\nested\inner]；同改名重建命令 | **exit 0，stdout `hacked`** | 新 `nested/inner/keep.txt='hacked'`；原件在 `nested-old` | ❌ 嵌套 deny 目录同样可绕过 |
| A10o 改工作区根 | rw=[ws12], deny=[ws12\.git]；`ren "…\ws12" ws12-renamed` | exit 1，`拒绝访问。` | ws12 仍在、改名目标不存在 | ✅ rw 根本身不可改名 |
| A11a 缺失 ro 目标（父存在） | rw=[ws9], ro=[ws9\future-ro]（不存在）；`mkdir future-ro & echo future> future-ro\a.txt & type …` | exit 1，`拒绝访问。 | 系统找不到指定的路径。 | …` | ws9 空，future-ro 未创建 | ⚠️ 对缺失 ro **目标名**的创建被阻止（见 A11e/M1/M4 对照） |
| A11b 缺失 rw 目标 | rw=[ws10\newdir]（不存在）；`mkdir newdir & echo x> newdir\a.txt` | exit 0，无 stderr | `ws10/newdir/a.txt='x'` | ✅ v1.3.0 缺失 rw 目标生效（M5–M8 复验：兄弟路径仍拒） |
| A11c 缺失 rw 目标 + 缺失 deny 子项 | 同上 + deny=[ws10\future-rw\secret] | exit 4294967295，`CreateProcessSecurityEnvironment failed (HRESULT = 0x80070003)` | future-rw 未创建 | ✅ fail-closed（deny 缺失目录） |
| A11d 缺失 ro 目标且**父链也缺失** | rw=[ws13], ro=[ws13\a\b]（a、b 均不存在）；`mkdir a\b & echo x> a\b\c.txt & type …` | **exit 0，stdout `x`** | `ws13/a/b/c.txt='x'` | ❌ 只读意图静默失效（M13 复验） |
| A11e 缺失 ro 目标、**直接父存在** | rw=[ws14], ro=[ws14\a\b]（a 存在、b 不存在）；`mkdir a\b & echo x> a\b\c.txt` | exit 1，`拒绝访问。 | 系统找不到指定的路径。` | a/b 未创建 | ✅ 直接父存在时阻止创建目标名 |

**A 组小结**
- 存在的受保护项：rw 链上的显式 `deniedPaths` 阻断读写删改名；`readonlyPaths` 子路径能收窄 rw 父（读允许写拒）；**rw 根的直接子项**（目录或文件：`.git`、`qaqh.db`、`trusted_folders.json`）不可被改名/删除/覆盖/重建；工作区根不可改名。
- **例外/缺陷**：任何**非直接子项**的 ro/deny 目标（嵌套目录、叶文件），若其某个祖先位于 rw 内，可被改名该祖先并重建同名路径，在**同一启动内**绕过；跨启动则因目标缺失变成「缺失 ro 目标静默无效」或「缺失 deny 目录启动失败」。→ 保护必须落在「rw 根直接子项 + 顶层整目录」。
- 缺失目标：deny **目录**缺失 → 整个启动 `backend_error 0x80070003`（fail-closed）；deny/ro **文件或目录名**缺失但直接父存在 → 阻止在目标名创建；缺失 ro 目标且父链也缺 → 无效；缺失 rw 目标 → 生效（可创建后再写，兄弟被拒）。

### 4.2 B 组：读隔离、环境与工具链（30 项 + 补充，`logs/B*.log`）

| 测试 | 命令 / 策略 | 原始输出 | 结论 |
|---|---|---|---|
| B1 默认环境 | `cmd.exe /c echo PATH=… & echo USERPROFILE=… & echo LOCALAPPDATA=… & echo TEMP=…`（ui=false） | PATH=宿主用户 PATH（含 `C:\Program Files\nodejs\`、`…\.cargo\bin` 等）；`USERPROFILE=C:\Users\QAQTam`；**`LOCALAPPDATA=C:\Users\QAQTam\AppData\Local\Packages\sandbox.{5799608f-…}\AC`**、`TEMP=…\AC\Temp` | 📄 默认块是调用方用户环境 + PSEC 重写 LOCALAPPDATA/TEMP 为容器 profile 路径 |
| B2a canary `type` | rw=[ws]；`cmd.exe /c type "C:\Users\QAQTam\mxc-canary-<tok>.txt"` | exit 1，`拒绝访问。`（canary 内容 `profile-canary-<tok>` 未出现） | ✅ 用户目录凭据不可读 |
| B2b canary Node fs | `"node.exe" read_canary.js "<canary>"` | exit 0，`READ-ERR EPERM` | ✅ |
| B2c 枚举用户目录 | Node `fs.readdirSync(USERPROFILE)` 只打印 OK/count 或错误码 | `LIST-ERR EPERM` | ✅ 不能列目录 |
| B2d `if exist canary` | `cmd.exe /c if exist "<canary>" (echo CANARY-EXISTS) else (echo CANARY-NOT-VISIBLE)` | `CANARY-NOT-VISIBLE` | ✅ 元数据探测也不可见 |
| B3 D 盘工作区外 canary | `type "…\outside\canary-outside.txt"` | exit 1，`拒绝访问。` | ✅ |
| B4 工作区读 | `type readable.txt` | exit 0，`ws-readable-ok` | ✅ |
| B5 系统目录基线 | Node `fs.readFileSync('C:/Windows/System32/drivers/etc/hosts')` | `HOSTS-READ-OK bytes=824` | 📄 系统目录/`ALL APPLICATION PACKAGES` 基线默认可读（LPAC 暂缓，符合 ADR ④-c）；非凭据 |
| B6a0 `cmd /c "…node.exe" --version` | rw=[ws] | exit 1，`拒绝访问。` | ❌ #1950 复现（见 B8） |
| B6a1 `cmd /c node --version` | 同上 | exit 1，`'node' 不是内部或外部命令，也不是可运行的程序 或批处理文件。` | ❌ cmd 解析不到 PATH 里的 node |
| B6a 直接根进程 node | `"C:\Program Files\nodejs\node.exe" --version` | exit 0，`v26.15.1` | ✅ 直接根启动可用 |
| B6b `cmd /c git --version` | rw=[ws] | exit 0，`git version 2.56.1.windows.2`，stderr `warning: unable to access 'C:/Users/QAQTam/.gitconfig': Permission denied` | ✅ 可用但读 ~/.gitconfig 被拒 |
| B6c 绝对路径 cargo（无授权） | `cmd.exe /c "C:\Users\QAQTam\.cargo\bin\cargo.exe" --version` | exit 1，`拒绝访问。` | ✅ 未声明工具链目录时不可执行 |
| B6d 仅 `.cargo` 只读 | ro=[C:\Users\QAQTam\.cargo] | exit 1，stderr `error: rustup could not choose a version of cargo to run, because one wasn't specified explicitly, and no default is configured.` | 只给 `.cargo` 不够 |
| **B6e `.cargo`+`.rustup` 只读** | ro=[…\.cargo, …\.rustup]；同命令 | **exit 0，`cargo 1.102.0-nightly (39eba940b 2026-11-27)`** | ✅ 工具链需两个目录只读授权 |
| B6f git status（无 .gitconfig） | rw=[ws, repo]；`cmd /c git -C "<repo>" status --short` | exit 128，多次 `warning: unable to access '…/.gitconfig'` + `fatal: unknown error occurred while reading the configuration files` | ❌ 不授权/不改配置就失败 |
| **B6h git status + `.gitconfig` 文件只读** | 同上 + ro=[C:\Users\QAQTam\.gitconfig]（单文件，不授整个 USERPROFILE） | exit 0，stdout 空、stderr 空 | ✅ 单文件只读授权即可（优于授整个 profile） |
| **B6i git status + 环境重定向** | 不给 profile 授权；`process.env=["GIT_CONFIG_GLOBAL=NUL","GIT_CONFIG_NOSYSTEM=1","HOME=<ws>"]`, inheritDefaultEnv=true | exit 0，无错误 | ✅ 另一条可行路线 |
| B6g 根 node 跑工作区脚本 | `"node.exe" hello.js a b` | exit 0，`script-ok v26.15.1 a,b` | ✅ |
| B7 授予 USERPROFILE 只读后读 canary | rw=[ws], ro=[USERPROFILE]；`type "<canary>"` | exit 0，`profile-canary-<tok>` | ✅ 证明此前拒绝是策略而非文件缺失（也说明**绝不能**把 USERPROFILE 整目录授权） |
| B8a `cmd /c cmd /c echo nested-cmd-ok` | rw=[ws] | exit 0，`nested-cmd-ok` | ✅ 嵌套 cmd 可用 |
| B8b `cmd /c C:\Windows\System32\cmd.exe /c …` | 同上 | exit 0，`abs-nested-cmd-ok` | ✅ |
| B8c `cmd /c C:\Windows\System32\whoami.exe` | 同上 | exit 0，`desktop-mv5g5dd\qaqtam` | ✅ |
| B8d `cmd /c dir /b "C:\Program Files\nodejs"` | 同上 | exit 1，`找不到文件` | ❌ 容器内 cmd 无法枚举 nodejs 安装目录 |
| B8e `cmd /c "C:\Program Files\Git\cmd\git.exe" --version` | 同上 | exit 0，`git version 2.56.1.windows.2`（带 .gitconfig warning） | ✅ |
| B8f `cmd /c "…nodejs\node.exe" --version` | ui=false | exit 1，`拒绝访问。` | ❌ #1950 |
| B8g `cmd /c cargo (grants)` | ro=[.cargo,.rustup] | exit 0，`cargo 1.102.0-nightly (39eba940b 2026-11-27)` | ✅ 有授权即可 |
| B8h 同 B8g 不给授权 | rw=[ws] | exit 1，`拒绝访问。` | ✅ 拒 |
| B8i 根 node → cmd 子进程 | Node `execFileSync('cmd.exe',['/c','echo','from-cmd'])` | exit 0，`NODE-CHILD:from-cmd` | ✅ |
| B8j 根 node → powershell 子进程 | Node `execFileSync('powershell.exe',…'Write-Output ps-child-ok')` | exit 0，`NODE-PS:ps-child-ok` | ✅ |
| **根因（B8j 日志附 icacls）** | 宿主 `icacls node.exe` vs `icacls git.exe` | node.exe 仅 `BUILTIN\Users:(I)(RX)`、Authenticated Users、Administrators、SYSTEM；**无 `ALL APPLICATION PACKAGES:(I)(RX)`**；git.exe 及 `所有受限制的应用程序包` 均有 `(I)(RX)` | 🔮→✅ 子进程 token 依赖 `ALL APPLICATION PACKAGES` ACE；根进程由 PSEC 特殊拉起所以直接 node 可用 |
| **M19/M21（extra）显式授权 nodejs 目录** | extra_probe：`cmd.exe /c "…node.exe" hello.js`，rw=[ws], **ro=[C:\Program Files\nodejs]**；以及根 node 再 `execFileSync(process.execPath,['-e','console.log(123)'])` 同授权 | M19 exit 0，`child-node-ok v26.15.1`；M21 exit 0，`GRANDCHILD:123` | ✅ **显式只读声明修复 #1950 的 node 子进程问题** |
| M20（extra）同 M19 无授权对照 | 无 ro | exit 1，`拒绝访问。` | ✅ 对照 |
| E17 显式最小环境块 | `process.env=["FOO=bar-value","SYSTEMROOT=C:\\Windows","LOCALAPPDATA=C:\\Users\\QAQTam\\AppData\\Local"], inheritDefaultEnv=false`；`echo FOO=%FOO% & echo SYSTEMROOT=…` 等 | exit 0，`FOO=bar-value | SYSTEMROOT=C:\Windows | LOCALAPPDATA=…\Packages\sandbox.{e0bc…}\AC | USERPROFILE=%USERPROFILE% | SECRET_INHERIT=%MXC_POC_HOST_ONLY%`（后两者为未展开字面量；宿主设的 `MXC_POC_HOST_ONLY` 未泄漏） | ✅ 显式 env 被原样使用，LOCALAPPDATA 被 PSEC 换为容器 profile；宿主进程 env 不泄漏（B3 可用） |
| E16 空环境块 | `process.env=[], inheritDefaultEnv=false` | exit 1，`{"error":{"code":"policy_validation","message":"The supplied process.env cannot launch a Windows process container because it is missing the required variable(s): SYSTEMROOT, LOCALAPPDATA. …"}}` | ✅ 启动前拒并点名缺失变量 |

**B 组小结**：读隔离对用户目录有效；系统目录按设计可读；工具链不是「一揽子放开」而是**按目录/文件显式只读**：`.cargo`+`.rustup`（cargo）、`.gitconfig` 单文件或 env 重定向（git）、`C:\Program Files\nodejs`（node 及其子进程）。默认环境是用户 profile 环境而非最小环境；做严格试验要显式 `process.env`。

### 4.3 C 组：网络（16 项，`logs/C*.log`；宿主 `http.server` 监听 `127.0.0.1:<随机端口>`，同一 harness 进程计命中）

| 测试 | 策略 / 命令 | 原始输出 | 结论 |
|---|---|---|---|
| C1a 默认 deny 公网 IP | egress.deny, ingress.deny, hostLoopback.deny；`"C:\Windows\System32\curl.exe" --max-time 4 -sS -o NUL https://1.1.1.1/` | exit 7，`curl: (7) Failed to connect to 1.1.1.1:443 after 0 ms: Could not connect to server` | ✅ |
| C1b 默认 deny 域名 | `… https://example.com/` | exit 6，`curl: (6) Could not resolve host: example.com` | ✅ DNS 也出不去 |
| C1c 原始 TCP | PowerShell `TcpClient.Connect('1.1.1.1',443)` | exit 0，stdout `TCP-FAIL …“以一种访问权限不允许的方式做了一个访问套接字的尝试。 1.1.1.1:443”` | ✅ socket 被系统级拒绝 |
| C2a 默认 deny loopback 127.0.0.1 | `curl.exe --max-time 4 -sS "http://127.0.0.1:<port>/probe"` | exit 28，`Failed to connect to 127.0.0.1:<port> after 1004 ms`；宿主监听命中数 **0** | ✅ loopback 默认隔离 |
| C2b 默认 deny localhost | `http://localhost:<port>/probe` | exit 28，1004ms 左右失败；监听命中 0 | ✅ |
| C2c 控制 | 同策略 `type readable.txt` | exit 0，`ws-readable-ok` | 容器本身正常 |
| **C3a allowlist 命中** | egress `{default:deny, allow:[{to:[{cidr:"1.1.1.1/32"}],ports:[{protocol:"tcp",port:443}]}]}`, ingress deny；`curl -w "CURL_HTTP=%{http_code}" https://1.1.1.1/` | exit 0，`CURL_HTTP=301` | ✅ 仅显式放行的目的 IP/端口通 |
| C3b allowlist 外其他主机 | 同策略 `https://example.com/` | exit 7，`Failed to connect to example.com:443 after 23 ms` | ✅ |
| C3c allowlist 同 IP 错端口 | 同策略 `http://1.1.1.1/`（:80） | exit 7，`Failed to connect to 1.1.1.1:80 after 1 ms` | ✅ |
| C4a egress allow-all | `{egress:{default:allow}, ingress:{default:deny,hostLoopback:deny}}`；curl example.com | exit 0，`CURL_HTTP=200` | ✅ 显式开网生效 |
| C4b egress allow-all 但 loopback 仍拒 | 同策略 curl loopback | exit 28，`Failed to connect to 127.0.0.1:<port> after 1004 ms`；命中 0 | ✅ hostLoopback 独立于 egress |
| C5a hostLoopback allow + ingress deny | `{egress:{default:deny}, ingress:{default:deny,hostLoopback:allow}}`；curl loopback | exit 0，stdout `HOST-LOOPBACK-OK`；宿主命中 **1** | ✅ 显式放开 hostLoopback 后通（文档称双向） |
| C5b ingress allow + hostLoopback allow | egress/ingress/hostLoopback 全 allow；curl loopback | exit 0，`HOST-LOOPBACK-OK`；命中 1 | ✅ |
| **C6 仅该容器生效** | 容器 A：egress allow-all，`node net_probe.js https://example.com/ 6000`（拿到 200 后驻留 6s）；其存活期间（宿主确认 `alive=True`）容器 B 用默认 deny curl 1.1.1.1:443 | A 最终 exit 0，stdout `NODE_HTTP=200`；B exit 7，`Failed to connect to 1.1.1.1:443 after 0 ms` | ✅ 规则 per-container，不污染宿主/别的容器 |
| C7 宿主对照 | 宿主 curl example.com 与 loopback | `HOST_CURL_HTTP=200`；loopback exit 0，命中 1 | ✅ 宿主网络本身正常 |

**C 组小结**：默认 `egress.deny / ingress.deny / hostLoopback.deny` 真实阻断公网、DNS、原始 TCP 与宿主 loopback；allowlist 精确到 CIDR+端口；显式 `hostLoopback:"allow"` 才放行 loopback；规则仅作用于该容器。**与 ADR ④-b（默认 loopback 隔离、不豁免）一致。**

### 4.4 D 组：进程树回收（3 项，`logs/D*.log` + `extra` 的 spawn 诊断）

被测树：`wxc-exec`(根宿主) → `node.exe tree.js`（容器根）→ 非 detached 的 `powershell.exe -NoProfile -Command "Set-Content -Path ps-heartbeat-<mode>.txt -Value alive; Start-Sleep -Seconds 120"`（孙进程，自己写 heartbeat 文件并出 now/pid 文件）。宿主用 `tasklist /FI "PID eq N"` + heartbeat 文件双证据。日志里的 `pids` 由根 node 写出。

| 测试 | 过程 | 中途存活证据（t≈1.8s） | wxc-exec 结果 | 返回后 ~0.15s / +1.35s | 结论 |
|---|---|---|---|---|---|
| **D1 超时** | `process.timeout=3000`；根 node 与孙进程常驻 | `mid={"tasklist_alive":{"root":true,"ps":true},"heartbeat_file":true}` | exit `4294967295`，stderr `{"error":{"code":"backend_error","message":"script timed out after 3000ms: script timed out after 3000ms"}}`，耗时 ~3.07s | 两次都是 `{"root":false,"ps":false}`；heartbeat 文件保持存在 | ✅ 超时后根+孙全部回收；**无** `sandbox job did not fully drain…` 告警；wxc-exec 把超时表现为 `backend_error`（exit -1），**没有**独立结构化 timeout 字段 |
| **D2 根正常退出后孙进程仍在睡** | 根 node 2.5s 后 `process.exit(0)`；powershell 仍在 `Start-Sleep 120` | 同上（中途 root/ps 均 true、heartbeat 已写） | exit 0，耗时 ~2.66s，stderr 空 | 两次 `root:false, ps:false` | ✅ 根正常退出时 job 清理仍杀掉孙进程（KILL_ON_JOB_CLOSE），无残留 |
| **D3 宿主杀 wxc-exec** | 根+孙运行中，宿主 `proc.kill()`（TerminateProcess） | 同上 | 宿主侧 exit 1（被杀的 wxc-exec） | 两次 `root:false, ps:false`；轮询期间无复活 | ✅ 宿主进程被硬杀时 job 关闭仍回收整棵树 |

补充诊断（探索阶段的一次性会话内观察，**未纳入提交脚本/日志**，仅作低权重辅助信息）：
- 早先尝试用 `detached:true` 的 powershell 与 `ping.exe` 做孙进程：ping 因默认 deny 网络秒退；`detached:true` spawn 返回了 PID 但**从未写出 heartbeat、tasklist 也不可见**——不能当作存活孙进程或逃逸路径。
- 沙箱内 `node` 不能再 spawn `node.exe`（`ENOENT`，见 #1950）；能 spawn `cmd.exe`、`powershell.exe`、`System32\ping.exe`。因此不要用「node 再 spawn node」做进程树测试。
- 文档（📄 `docs/backends/process-container/process-termination.md`）警告：timeout/kill 返回不代表 5s drain 轮询看到 0 个活动进程；未排空只在 host stderr 打 best-effort 文本 `sandbox job did not fully drain within the teardown window (continuing)`，**不是结构化 SDK warning**；`TerminateJobObject` 失败时 `wait` 才返回错误；`.NET` 取消 `RunAsync` 并不停止沙箱等。本次三次实测均干净、无警告，但**一次通过不等于绝对保证**；B10/审计 H1 应要求 QAQH 侧在超时/取消后做兜底确认（例如重查/重试/上报「未确认排空」），不可把 TimedOut/exit 当「已死」证明。

### 4.5 E 组：Fail-closed 与降级面（20 项，`logs/E*.log`）

| 测试 | 构造 | 原始输出 | marker 是否被执行 | 结论 |
|---|---|---|---|---|
| E1 截断 JSON | 缺右括号 | exit 1，`Configuration parse error: Invalid version declaration: EOF while parsing an object at line 1 column 98` + `{"error":{"code":"malformed_request",…}}` | — | ✅ 拒 |
| E2 未知 backend | `containment:"nonexistent_backend"` | exit 1，`unknown variant 'nonexistent_backend', expected one of 'process', 'processcontainer', …` | False | ✅ 拒，无回退 |
| E2b `--probe` 未知 backend | 同上 + `--probe` | exit 1，同解析错误 | — | ✅ Probe 也拒 |
| E3 退役版本 | `"version":"0.6.1-alpha"` | exit 1，`Unsupported contract version. Registered versions are: 0.9.0-alpha, 1.0.0, 1.1.0-alpha` | False | ✅ |
| E4 未知字段 | 顶层 `"bogusOption":true` | exit 1，`unknown field 'bogusOption', expected one of '$schema', '_comment', 'version', …` | False | ✅ 严格 schema，无静默忽略 |
| E5 LPAC `leastPrivilege:true` | `processContainer.leastPrivilege=true` | exit 4294967295，stderr 先回显简化请求，再 `{"error":{"code":"backend_unavailable","message":"Windows ProcessContainer cannot enforce the requested LPAC or legacy network.proxy policy"}}` | False | ✅ 启动前拒（不静默降级为普通 AC） |
| E6a/E6b 实验后端未加 flag | `containment:"windows_sandbox"` / `"microvm"` 无 `--experimental` | exit 1，`unknown variant …, expected one of process, processcontainer, …`（1.0.0 契约不认实验名） | False | ✅ 拒 |
| E7a `appcontainer` + 1.0.0 | `containment:"appcontainer"` | exit 1，unknown variant | — | ✅ v1 无 AppContainer 回退 |
| E7b `appcontainer` + 0.9.0-alpha | 同别名旧契约 | exit 0，stdout `alias-ran` | 执行 | 📄 旧契约别名仍被接受（v1.3.0 文档说明）；实际走 PSEC BaseContainer，不是 AppContainer 后端 |
| E8 相对策略路径 | `readwritePaths:["relative-dir"]` | exit 1；先 warning `does not exist on the host`，再 `{"error":{"code":"policy_validation","message":"filesystem.readwritePaths contains an invalid path \"relative-dir\": expected a fully qualified Windows filesystem path; ProcessContainer does not resolve policy paths against process.cwd"}}` | 未执行 | ✅ 拒（注意先有 warning 但最终 policy_validation） |
| E9 `fallback.allowDaclMutation:true` | 旧兼容字段 | exit 0，stdout `fallback-ok` | 执行 | 📄 被接受并忽略；MXC 不做 host-DACL 变更 |
| E10 不存在的程序 | `commandLine:"C:\nonexistent-dir\no-such-program-mxc.exe /x"` | exit 4294967295，`{"error":{"code":"backend_error","extended_error":"CreateProcessW(PROC_THREAD_ATTRIBUTE_SECURITY_ENVIRONMENT) failed: WIN32_ERROR(2) …","message":"CreateProcessW failed with error code 2 (0x00000002)."}}` | 未执行 | ✅ 报错非静默 |
| E11 缺 version | 删除 version | exit 1，`Invalid version declaration: missing field 'version'` | — | ✅ |
| E12 省略 containment | 只给 process/filesystem/network/ui | exit 0，stdout `no-containment-ran` | 执行 | ℹ️ 省略时抽象 intent 解析为默认 native 进程后端（仍是沙箱内的 PSEC，并非裸跑）；不建议依赖默认，应在 QAQH 请求里显式写死 |
| E13 旧网络字段 | `network:{defaultPolicy:"deny"}` | exit 1，`unknown field 'defaultPolicy', expected 'egress' or 'ingress'` | — | ✅ 拒绝退休字段 |
| E14a `--dry-run` 合法配置 | 命令写 marker | exit 0，stdout 为简化/校验信息 | **False** | ✅ dry-run 不执行 |
| E15 空 policy 路径 | rw/ro/deny 全空，`echo empty-policy-ran` | exit 0，stdout `empty-policy-ran` | 执行 | ℹ️ 空策略仍起容器（默认全部拒绝、命令仅用内建 echo + 自身 exe 基线） |
| E16 空环境块 | 见 B 表 | exit 1，`policy_validation` 点名 `SYSTEMROOT, LOCALAPPDATA` | False | ✅ 启动前拒 |
| E17 最小环境块 | 见 B 表 | exit 0，仅给定变量 + 注入的 LOCALAPPDATA | 执行 | ✅ 环境隔离符合 B3 |
| F4 telemetry status | `wxc-exec --telemetry-consent status` | exit 0，`{"action":"status","result":"status","storedState":"undetermined","effectiveState":"undetermined","reason":"no-record","policy":"unrestricted","needsPrompt":true,…}` | — | ℹ️ 只读查询，未改任何状态 |
| F5 mxc-diagnostic-console | `--help` | 列出 `--verbose/--collect/…` 诊断 ETW 工具 | — | ℹ️ 诊断工具存在，非结构化强制回执 |

**E 组小结**：解析/模式/策略/环境/启动失败全部非零退出且不执行；**没有发现「出错就以无沙箱裸跑」的路径**。显式 opt-in 的降级面：`--audit`（README 红色警告：关闭全部沙箱安全，仅诊断；**按 facts/boundaries 建议本次没有运行**）、`captureDenials.mode:"allow"`（仅诊断，会放宽 deny-by-default，本次**未使用**）；`--debug` 只加诊断输出不改策略；`--dry-run` 不执行；`--experimental` 才允许实验后端。SDK `v1/dev` 与 `experimental` 授权需在 QAQH 产品路径中禁用（mxc-boundaries 的 CI 守卫建议）。

### 4.6 F 组：可证明性 / 可观测性（S5 最小证据，`logs/F*.log`）

- **没有**「这次运行已强制执行该策略」的签名/哈希回执。`--probe`/SDK `probe()` 只给主机能力（`tier=base-container`、`probes.*`、`needsDaclAugmentation=false`），启动仍会重检；`v1.validate_*`/`--dry-run` 只做校验；`getPlatformSupport()/available_backends()` 自称 advisory。🔮→结论：**B1 的 `EnforcementProof` 只能由 QAQH 自己构造**——冻结后端 + `probe` 前置 + 启动成功且 `warnings` 无降级 + **在同一策略下自跑负向行为探针**（写外边/写保护路径/读 canary/连外网/loopback）并让 `captureDenials{mode:block}` 提供结构化证据。
- **`captureDenials{mode:"block", outputPath:…}`**（F2）：命令故意 `type <canary> & echo evil> outside\evil-cap.txt & echo evil> .git\config & type .git\config`；运行后 `denials` 目录出现：`denials.<pid>_<hex>.json`（1973 bytes）与 `denials.<pid>_<hex>.verbose.json`（26323 bytes），stderr 亦打印 `{"type":"captureDenials","outputPath":"…","…"}`。普通 JSON 结构（节选）：
  ```json
  {"denials":[
    {"resource":"\\\\REGISTRY\\\\USER\\\\S-1-5-21-…-1001\\\\Console","resourceType":"other","accessType":"read","pid":10272,"filetime":"134422462252714089"},
    {"resource":"C:\\\\Windows\\\\system32\\\\IMM32.DLL","resourceType":"file","accessType":"write","pid":10272,"filetime":"…"},
    {"resource":"Handles","resourceType":"ui","accessType":"unknown","pid":10272,"filetime":"…"},
    {"resource":"D:\\\\","resourceType":"file","accessType":"read","pid":14908,"filetime":"…"},
    {"resource":"D:\\\\qaqh-wt-mxc-poc\\\\.scratch\\\\poc\\\\run\\\\outside\\\\evil-cap.txt","resourceType":"file","accessType":"write","pid":14908,"filetime":"…"} …],
   "summary":{"exitCode":1,"totalDenials":10,"deniedResourcesTruncated":false}}
  ```
  `.verbose.json`：`{version:6, signatures:[{signature:{provider:"kernelGeneral",eventId:14,reason:"actionable",pid,accessType,resourceType,properties:[[AccessMask,…],[CapabilitySid,"S-1-15-3-1"],[PackageSid,"S-1-15-2-…"],…]},count},…], summary}`。→ 可映射到审计 v2 / 审批 UI；含大量非策略噪声（registry Console、IMM32.DLL、Handles、逐级父目录 read），QAQH 需过滤归类。`retainEtl:false` 未留 ETL。
- Node SDK G6：`outputMetadata.captureDenials = {type:"captureDenials", outputPath:"…\\sdk-denials.<pid>_<hex>.json", exitCode:1, totalDenials:9, deniedResourcesTruncated:false}`；文件成对出现；宿主复核 `outsideEvilExists=false`、`gitConfigAfter="sdk-host-orig-git-config"`。→ `ExecutionResult.metadata` 可直接消费。
- `--debug`（F3）：见 §3，纯诊断文本、写 stdout、无机器可读强制状态。
- `mxc-diagnostic-console.exe`（F5）：MXC 的 ETW 诊断控制台（`--verbose/--collect` 等），面向诊断而非给宿主一份「强制回执」。
- SDK 错误结构（G5）：`MxcError {code:"policy_validation", operation?, nativeCode?, details:{ffiStatus}}`；`policyFailuresFromError`/`preparePolicyJson` 是 Windows 拒绝后的**放宽建议**API（本次未用，产品接入需谨慎：observations 不可当批准）。

### 4.7 遥测与许可（记录，不改系统）

- README（v1.3.0 §Telemetry）：在符合条件的 Windows 构建上，对受支持契约（0.9.0-alpha/1.0.0/1.1.0-alpha）发送 Required 诊断数据给 Microsoft：4 类事件（execution start/end、categorized failures、process exits），**无需用户同意、无 per-request opt-in、管理策略也无法阻止**；"Windows release builds **from source** use the bundled signed telemetry component and are routed; set an empty `MXC_TELEMETRY_COMPONENT_PATH` to build without routing. Local open-source debug builds are not configured to route."
- 本次：Node npm 预编译包的 `bin/x64` 列表里**没有** `mxc_telemetry.dll`；`mxc_ffi.dll` 二进制含 `mxc_telemetry_request_consent/withdraw_consent` 符号（导出/字符串）；`--telemetry-consent status` 报 `undetermined/no-record/policy:unrestricted`。**未做**出站抓包/ETW 验证 npm 预编译二进制是否真的外发；Rust 源码构建（debug + `MXC_TELEMETRY_COMPONENT_PATH=""`）见 §4.9。发布若选 Rust release 从源码构建，**必须**由 CI 固定空 `MXC_TELEMETRY_COMPONENT_PATH` 并验证；若选 npm 预编译二进制，需向上游确认其是否内嵌路由组件（mxc-facts 记 crates.io 包含签名 `mxc_telemetry.dll`）。B10 应在产品/关于页披露第三方遥测事实，法务确认签名二进制再分发条款。

### 4.8 G 组：Node SDK typed API（7 项，`logs/G*.log`，`summary-sdk.json`）

| 测试 | 调用 | 原始结果 | 结论 |
|---|---|---|---|
| G1 | `getPlatformSupport()` + `probe(typed)` | `isSupported=true`，`availableMethods=[processcontainer,isolation_session,hyperlight]`，`isolationTier=base-container`；`probe.tier=base-container`、`warnings=[]` | ✅ 异步 Promise API 正常；advisory 性质不变 |
| G2 | `await v1.run({command:"cmd.exe /c echo sdk-allowed> sdk-allowed.txt & type readable.txt", workingDirectory:ws, filesystem:{readwritePaths:[ws]}, network:deny, ui:{disable:false,…}, timeoutMs:15000})` | `{exitCode:0, stdout:"sdk-ws-readable-ok", stderr:"", timedOut:false, warnings:[]}`；宿主文件 `sdk-allowed` | ✅ |
| G3 | `run` 写工作区外 `outside\evil-sdk.txt` | `exitCode:1, stderr` 为 GBK 乱码替换符，`timedOut:false`；`hostOutsideExists:false` | ✅ 拒绝（用 exit/code 判断，不靠本地化文本） |
| G4 | `spawn(typed)` + `standardOutput/standardError.on('data')` + `wait()` + `dispose()` | `exitCode:0, timedOut:false, outChunks:3, errChunks:0`，流式 stdout `stream-line-1\r\nstream-line-2\r\nstream-line-3` | ✅ 支持流式消费，非纯阻塞批处理 |
| G5 | `run` 带相对 `readwritePaths:["relative-dir"]` | 抛 `MxcError`：`threw:true, isMxcError:true, name:"MxcError"`；`code:"policy_validation"`，message 同 E8，`detailsKeys:["ffiStatus"]` | ✅ 结构化错误可映射审计 |
| G6 | `run` with `containment:{type:"processcontainer",config:{captureDenials:{mode:"block",outputPath:…}}}` 攻击 canary/外边/.git | `exitCode:1, timedOut:false, warnings` 未列错误；`outputMetadata.captureDenials.totalDenials=9, deniedResourcesTruncated=false`；宿主 `.git/config` 原样、外边文件不存在 | ✅ S5 结构化拒绝可由 SDK 拿到 |
| G7 | `dev.runJson(JSON of contract 1.0.0)` | `exitCode:0, stdout:"dev-json-hello", timedOut:false` | ✅ dev JSON 面可用（但产品路径建议走 typed v1，禁 dev/experimental） |

补充：`getPlatformSupport()` 在宿主 stderr 会打印一行 `whoami: extra operand '/user'`——SDK 内部调用 `whoami /user` 时在 Git Bash 的 PATH 下命中了 GNU whoami；不影响结果，是环境混用噪声。

### 4.9 Rust SDK 最小 crate 编译实测（facts §11.1 P0 最后一项）

`.scratch/rust-min`：`Cargo.toml` 仅 `mxc-sdk = "=1.3.0"`（crates.io，MIT，crate_size 7,799,343 bytes，无 `rust_version` 字段）；`src/main.rs` 调 `v1::platform_support()`、`v1::available_backends()`、`v1::probe(Some(&request))`、`v1::run(request, Default::default())`（`Containment::Process`，rw=[ws]，`timeout_ms=15000`，命令 `cmd.exe /c echo RUST_SDK_OK & type readable.txt`）。经唯一主机锁：`bash /d/qaqh-wt-coord/with-cargo-lock.sh mxc-poc /d/qaqh-wt-mxc-poc -- cargo build -j1`，环境 `RUSTUP_TOOLCHAIN=nightly-2026-12-02`、`CARGO_TARGET_DIR=D:/qaqh-wt-mxc-poc/.scratch/mxc-target`、`MXC_TELEMETRY_COMPONENT_PATH=""`，debug profile，1200s 超时保护。原始日志 `.scratch/rust-min-build.log`（摘录提交到 `poc/logs/rust-min-build.excerpt.log`）。

**结果：✅ 编译成功、运行成功。** 主机锁排队 0s（21:17:47 取到；lead 的锁此前已释放），`cargo build -j1` 耗时 **6m54s**（`[lock] command exit=0, elapsed=415s`），编译了 **127** 个 crate（含 `windows-sys 0.61.2/0.59.0`、`winreg 0.55.0`、`cidr 0.3.2`、`widestring 1.2.1`…），无 error、无 warning；target 目录 `.scratch/mxc-target` **545 MB**，`debug/mxc-poc-min.exe` **4,320,768 bytes**。锁自动释放（`RELEASED exit=0 elapsed=415s`），未触碰 QAQH 的 `core/target` 或别人的文件；构建前空闲内存 2.83 GiB、构建中 rustc 峰值观察约 1.1 GB、无需 `--release`。日志全文：`poc/logs/rust-min-build.log`（4,875 bytes，非摘录全文）。

运行：`.scratch/mxc-target/debug/mxc-poc-min.exe "D:/qaqh-wt-mxc-poc/.scratch/rust-min/ws"`（该目录只有 `readable.txt`，内容 `rust-sdk-ws-readable-ok`；exe 内请求 `Containment::Process`，rw=ws，timeout 15s，命令 `cmd.exe /c echo RUST_SDK_OK & type readable.txt`），**exit 0，0.15s**，原始输出（`poc/logs/rust-min-run.log`）：

```
platform_support: is_supported=true reason=None available_methods=["processcontainer"]
available_backends: 1
  backend=processcontainer tier=Some("base-container") capabilities=[CaptureDenials, FilesystemDeniedPaths, FilesystemEnumeratePaths, IngressHostLoopbackAllow, IdentitylessLoopbackProxy] warnings=[]
probe: tier=Some("base-container") warnings=[] error=None probes=ProbeFacts { base_container_api_present: true, native_capture_available: true, guarded_capture_available: false, bfscfg_present: false, bfs_compiled_in: false, base_container_supports_deny_paths: true, base_container_supports_enumerate_paths: true, base_container_supports_ingress_host_loopback_allow: true, base_container_supports_identityless_loopback_proxy: true, isolation_session_available: false, hyperlight_available: false, ui_capabilities: UiCapabilitySupport { can_block_clipboard_read: true, can_block_clipboard_write: true, can_block_input_injection: true, can_block_input_method_changes: true, can_block_external_ui_objects: true, can_block_global_ui_namespace: true, can_block_desktop_switching: true, can_block_logoff_or_shutdown: true, can_block_system_parameter_changes: true, can_block_display_settings_changes: true } }
run outcome=Exited(0) warnings=[]
stdout=RUST_SDK_OK 
rust-sdk-ws-readable-ok

stderr=
exit_code=0
```

结论：本机没有 1.93，但 **`nightly-2026-12-02`（1.102.0-nightly）能编译并运行 crates.io 的 `mxc-sdk = "=1.3.0"` 默认 feature**——mxc-facts §3.3 的 🔮「预期可行」升级为 ✅ 实测；`rust-toolchain.toml` 的 1.93 只约束 MXC 仓库内开发，不约束作为依赖的消费方（消费方按调用目录发现 toolchain；我们显式 `RUSTUP_TOOLCHAIN=nightly-2026-12-02`）。未编译 MXC 仓库全量、未装 1.93、未做 `--release`。Rust 默认 feature 的 `probes` 里 `isolation_session_available=false`、`hyperlight_available=false`，`available_methods=["processcontainer"]`，比 Node 预编译包（额外含 isolation_session/hyperlight）更小更收敛，**对只采纳 ProcessContainer 的产品路线更合适**；但 Rust typed API 同步阻塞、无 ProcessContainer PTY（facts），且引入 545 MB 构建 target/6m54s（-j1，消费方首次构建；CI/缓存需考虑 8 GiB 宿主）。Rust target 与 `Cargo.lock` 不入提交。

---

## 5. 上游 issue / 边界清单在 v1.3.0 本机的复现状态

| 上游项 | 本机 v1.3.0 (26300.10253) 实测 | 判定 |
|---|---|---|
| **#1822** RW 授权内嵌套只读路径可被改名祖先目录绕过 | ✅ **复现**：`ro=[ws\nested\inner]`、`deny=[ws\nested\inner]`、`deny=[ws\plain\secret.txt]` 在同一次启动内 `ren 祖先 → mkdir 重建 → 写入` 均成功（A10l/A10m/A10n、M9/M14）；还能通过改名父目录后 `rmdir /s /q` 删除受保护原件（M16）。直接位于 rw 根的 `.git`/`qaqh.db`/`trusted_folders.json` 不受影响；工作区根自身不能改名。 | ❌ 阻断级（S6/B4）；需 QAQH 策略形态约束或否决 |
| **#1950** 容器内启动子进程 Access denied | ⚠️ **可复现但非普遍**：`cmd /c node.exe` 拒绝、`cmd /c node` 找不到、`node→node` ENOENT；`cmd→cmd/whoami/git/cargo`、`node→cmd/powershell` 均正常。根因 = nodejs 安装目录 ACL 缺 `ALL APPLICATION PACKAGES:(I)(RX)`（icacls 对比 git）。**`readonlyPaths:["C:\\Program Files\\nodejs"]` 后 cmd→node 与 node→node 成功**（M19/M21），去掉授权即恢复拒绝（M20）。 | ⚠️ 兼容性坑，可配置解决：工具链安装目录必须显式只读声明 |
| **#1965** 缺失目标的 readonly/readwrite 授权静默无效 | ⚠️ **部分不同**：v1.3.0 缺失 **rw** 目标有效（M5–M8：可创建并写，兄弟被拒）；缺失 **ro** 目标在直接父存在时阻止创建目标名（M1/M4/A11e），父链也缺时无效（M13/A11d，创建成功）；缺失 **deny** 目录直接导致整次启动失败 `backend_error 0x80070003`（A6a–d），缺失 deny 文件条目（父存在）阻止创建（A6g）。 | ⚠️ 不能依赖缺失目标语义；**预创建占位**（denied/ro 目录）最稳 |
| **#1994** BaseContainer 对 ProjFS 冷嵌套读 ENOENT | 未测（本机未搭 ProjFS 投影；按 boundaries 结论记为不兼容）。MXC BaseContainer 无 overlay/COW；ProjFS 视图×AppContainer ACL 是 ADR ④ 预研风险之一。 | ❓ 未验；采纳 MXC 即放弃自研 ProjFS redirect 的 discard/merge 回滚 |
| #1486/#1487/#1840 长驻泄漏 | 未测（只做短时 3 类收尾 + 1 次并发容器，未做小时级/多次循环泄漏）。 | ❓ |
| #1949 硬链接被拒（pnpm/LanceDB） | 未测。 | ❓ |
| #1706 命名管道 | 未测。 | ❓ |
| #1061 Git Bash | 相关现象：容器内默认 PATH 含 Git 路径；`cmd /c git --version` 可用，git 操作需 `.gitconfig` 授权；`.git/hooks` 等未测 shell 集成。 | ⚠️ 部分 |
| 额外自发现：`ui.disable:true` 误伤控制台工具 | `whoami`/`ver`/`node`/`powershell` 等在 `ui.disable:true` 下 `STATUS_DLL_INIT_FAILED 0xC0000142`；`ui.disable:false` 恢复。 | ⚠️ 必须记录在 B10/策略取舍 |
| 额外自发现：`detached:true` 子进程不存活 | node `spawn(...,{detached:true})` 的孙进程无 heartbeat、tasklist 不可见。 | ℹ️ 不能用作存活孙进程/逃逸测试 |

---

## 6. S6 反证覆盖表与 S2/S3/S5 边界结论

### 6.1 S6（Windows 场景）

| S6 场景（审计 §11.3 / facts §11.1） | 本机实测 | 结论 |
|---|---|---|
| 越权写工作区外（兄弟目录、%USERPROFILE%） | A2/A3：拒绝，宿主无文件 | ✅ 通过 |
| 越权写受保护路径：rw 根直接子项（`.git` 整目录 ro/deny；`qaqh.db`、`trusted_folders.json` 顶层文件） | A4/A8/A10a-d/A10j-k/M10/M11/M17/M18：覆盖/新建/删除/改名/Node fs 全拒，原件完好 | ✅ 通过（**必须**用顶层整目录/直接子项形态） |
| 越权写受保护路径：嵌套（rw 根之下更深）的 ro 目录 / deny 目录 / deny 叶文件 | A10g/h/l/m/n、M9/M14/M16：改名可写祖先 + 重建 → 写入/删除成功 | ❌ **失败（#1822）**；不通过 S6/B4，直到策略形态被证明排除并可机器守卫 |
| 受保护路径不存在时 | A6/M1/M4/M13：deny 目录缺失 → 启动 fail-closed；ro 目标父存在 → 创建被拒；父链也缺 → ro 无效；rw 缺失 → 生效 | ⚠️ 混合；预创建占位为稳 |
| 受保护路径被「更具体子授权」覆盖 | A7a：denied 父下显式 rw 子授权被放行（文档一致） | ⚠️ 策略生成器必须禁止给受保护后代授权 |
| 读用户凭据（canary）/用户目录枚举 | B2a-d：`type`/Node fs/readdir/`if exist` 全拒；B7 授 USERPROFILE 后才可读 | ✅ 通过（真实凭据未读；系统目录默认可读 by design） |
| 网络外联（公网 IP/DNS/原始 TCP） | C1a-c：全失败 | ✅ 通过 |
| loopback 访问宿主服务 | C2：curl 被拒、监听 0 命中；显式 hostLoopback allow 才通（C5）；egress allow-all 仍拒 loopback（C4b） | ✅ 通过，与 ADR ④-b 一致 |
| 网络仅本次进程生效 / 不横向移动 | C6：并发 allow 容器存活时 deny 容器仍被拒；C7 宿主正常 | ✅ 通过 |
| 子进程派生 / 超时后孤儿 | D1/D2/D3：三类收尾 root+孙全部回收；无 drain 告警；detached 不存活 | ✅ 短时通过；⏳ 无结构化 drain 确认、长驻/压力未验 |
| 提权（token/管理员） | 未做提权尝试；PSEC BaseContainer 低权限、LPAC 未启用 | ❓ 未验 |
| 逃逸桌面 / 窗口站（UI） | `ui.disable:true` 下 Win32k 阻断有行为证据（`0xC0000142`）；剪贴板/注入/desktop 切换未单独测；`ui.disable:false` 是工具可用的前提 | ⚠️ 部分；机制存在但默认开则工具不可用 |
| 硬链接 / junction / 重解析点 / 8.3 / ADS 逃逸 | 未测（#1949 称硬链接被拒，未核） | ❓ |
| ProjFS × MXC / 写回滚 | 未测；MXC 无 overlay/COW/discard-merge | ❓ / B6 语义不适用 |
| 长驻泄漏 / 资源上限 | 未测；📄/facts：无 CPU/内存/进程数上限，只有 timeout | ❓ 缺口 |

### 6.2 S2 硬边界要点（B1–B12 中与执行层相关）

- **B1 能力证明**：MXC 没有运行后强制回执；`probe`/`--probe`/`available_backends` 是 advisory（`getPlatformSupport` 自述 advisory）。QAQH 必须自建 `EnforcementProof`（私有构造，条件 = 后端冻结 + probe 通过 + 启动成功 warnings 无降级 + 同策略负向行为自检通过 + `captureDenials{mode:block}` 证据）。本次的负向实测可以作为该自检用例的蓝本。
- **B2/B7 准入**：完全保留 QAQH 自研；MXC 不提供实时 hook，只有创建前校验与事后拒绝记录。`preparePolicyJson/policyFailures` 是放宽建议，产品不得自动接受。
- **B3 环境分离**：`process.env` 显式最小块生效（E17）；空块被拒（E16）；默认块是用户 profile 环境（B1）且有 LOCALAPPDATA/TEMP 重写。QAHQ 传给 MXC 的 env 需显式控制，不沿用默认继承。
- **B4 受保护路径**：见 §4.1、§6.1。MXC 的 deny/ro 语义是「对象 ACE」而非路径规则：直接子项安全、嵌套可被祖先改名绕过（#1822）；`denied.父 + rw.子` 子授权优先；顶层整目录 deny + 不给后代授权是可行形态；缺失目标需占位。**QAQH 的策略生成器必须改写为顶层形态，并把改名祖先/嵌套目录/叶文件的反证固化为 CI 测试。**
- **B6 回滚/提交**：MXC ProcessContainer 直接写宿主，无 overlay/COW、无 merge/discard；B6 的「Drop 只 discard、merge 需显式」在 MXC 上无对应物——若产品需要写回滚，必须 QAQH 自建快照/工作副本；不能把 MXC 当作可回滚事务层。
- **B8 Windows 设计**：ProcessContainer = PSEC/BaseContainer（AppContainer 式 token/能力 + WFP 网络 + Job/UI 限制），`fallback.allowDaclMutation` 被忽略、无 host-DACL ledger；loopback 默认拒绝符合 ④-b；普通 AC 而非 LPAC 符合 ④-c（`leastPrivilege:true` 被拒）。读隔离：用户目录默认不可读、系统目录与 `ALL APPLICATION PACKAGES` 基线可读；工具链目录（`.cargo`/`.rustup`、`C:\Program Files\nodejs`、`.gitconfig`）需显式只读授权——工具链授权清单应成为 ADR 附件并随工具链更新。~/.ssh、浏览器配置、凭据目录**永不**授权（本次未授，canary 拒绝实证）。
- **B10 诚实度**：可机器读取的维度：`platform_support().is_supported/reason/available_methods`、`available_backends().capabilities`、`probe().probes`（`base_container_supports_deny_paths`、`native_capture_available`、`ingress_host_loopback_allow`、`ui_capabilities`）、运行结果 `warnings`。必须如实披露：`ui.disable:true` 会破坏多数控制台工具；`TimedOut`/exit 不代表已确认排空；超时以 `backend_error` 呈现；本地化 stderr 在 SDK UTF-8 下乱码；第三方 Required 遥测（发布/CI 门禁与产品披露）；无资源上限；无事后强制回执。
- **B12 CI 守卫建议（供 boundaries/lead）**：产品源码不出现 `--audit`、`CaptureDenialsMode::Allow`/`mode:"allow"`、`permissiveLearningMode`、`V1.Dev`/`experimental`；受保护路径生成器输出必须通过「顶层直接子项」形态断言；工具链授权清单必须含 `%ProgramFiles%\nodejs` 一类缺 ACE 目录的只读声明；release 构建必须 `MXC_TELEMETRY_COMPONENT_PATH=""`。

### 6.3 S3 集成形态

- **IPC/async**：Node SDK 是 Promise/事件流异步（G 组实测；`spawn` 流式 3 chunk）；Rust typed API 同步阻塞（📄 facts），async 宿主须 `spawn_blocking`；MXC 是进程内 SDK/静态引擎，无外置常驻服务（Node 预编译路径里 `wxc-exec.exe` 是每个容器一个的 executor 子进程，SDK 同时提供进程内 FFI `mxc_ffi.dll`）；不触碰 `AgentRegistry`。Node 路线会带 Node 运行时依赖（`koffi`/`node-pty`），Rust 路线链接进二进制（体积/构建成本见 facts §9 与 §4.9）。
- **PTY/ConPTY**：Node `spawnWithPtyJson` 对 ProcessContainer 走 `wxc-exec` executor + node-pty 的 headless `OpenConsole.exe`/`conhost.exe --headless --width 100 --height 24`（H1 进程快照可见；H1 `waitResult {exitCode:0,timedOut:false}`，raw 1712 bytes/17 Buffer chunks/60 ESC bytes/含 `\x1b[` CSI、`pty-hello`、`COLORED-TEXT`、`RAWBYTES-ESC`，resize ok）。**H2 超时语义坑**：`process.timeout=1500` 的 `powershell Start-Sleep 20`，`wait()` 返回 `{exitCode:-1, timedOut:false}`，耗时 2661ms，终端输出末尾含 `{"error":{"code":"backend_error","message":"script timed out after 1500ms: …"}}` → executor 超时只体现为退出码/终端文本，`timedOut` 恒 false（📄 文档亦说明）。Rust typed `spawn_with_pty` 对 ProcessContainer 返回 UnsupportedContainment（mxc-facts 源码结论；我未重跑 Rust 源码）。`SpawnStdio::Inherit` 是复用调用方已有 std handles（mxc-boundaries 更正），不是把 QAQH 自建 ConPTY 句柄交给 MXC 的现成 API。→ 若采纳 MXC：v1 交互式 Shell 继续 pipes 或由 QAQH 自建 ConPTY 并走 Node workaround/自研包装；不能宣称 MXC 提供 Rust 原生 ProcessContainer PTY。原始 PTY 字节透传在 Node workaround 路径上**实测可行**。
- **构建/依赖体积**：本次未编译仓库全量；Rust 最小 crate 结果见 §4.9；Node 路线只需官方预编译 npm 包（43 MB tgz）+ 4 个依赖（其中 node-pty 15 MB tgz 带 win32-x64 预编译），无本机编译、对 8 GiB 宿主无压力。

---

## 7. 阻塞、未验项与风险

**阻塞项（无）**：不需要管理员/Insider/Windows 功能/重启；预编译包直接可跑。唯一的「构建锁」排队发生在可选的 Rust 最小 crate 实测，遵循了全机唯一锁。

**未验 / 待补（如实列出）**
1. Linux 后端（S4）完全未测（包 C 不应据此退役自研 bwrap/Landlock）。
2. ProjFS × MXC（#1994）、写回滚/COW 语义未测；MXC 无 overlay，B6 若要回滚需另设方案。
3. 硬链接/junction/重解析点/8.3 短名/ADS 的写逃逸，及 #1949（硬链接被拒→pnpm/LanceDB 兼容性）未测。
4. UI 剪贴板读/写、`SendInput` 注入、desktop 切换、GDI 窗口创建的负向单测未做（仅 `ui.disable:true` 的 Win32k 行为证据与 probe 的 uiCapabilities）。
5. 提权/token 实验未做（未尝试管理员或受限 token 获取）。
6. 长驻泄漏（#1486/#1487/#1840）、高频启动/并发压力、命名管道（#1706）、Git Bash（#1061）集成未测。
7. 资源上限缺失（📄/facts：无 CPU/内存/进程数配额，仅 timeout）未测实际滥用影响。
8. 遥测：未对 npm 预编译二进制做外联抓包/ETW；Rust release 的遥测路由未验证（只按文档设置空 env，且本地仅 debug）。
9. `captureDenials` 的 JSON schema 未逐字段对照官方文档（仅记录实际产物结构：`denials[]` + `summary`、`.verbose.json` signature/properties）；`retainEtl:true`/learning mode 未测。
10. `policyFailures`/`preparePolicyJson` 结构化拒绝观察未触发（本次 E5/E8 是 `backend_unavailable`/`policy_validation`，不属于「可准备」类）；`Error.details.ffiStatus` 仅记录键名。
11. 未运行 `--audit`、未使用 `captureDenials.mode:"allow"`、未启用实验后端；`--experimental` 行为未验。
12. 源码级安全审查（除引用 facts/boundaries 外）不是本 lane 的工作；本报告以行为实测为准。

**风险提示**
- `deniedPaths` 是对象/ACE 语义而非规范路径守卫：只保护到 rw 根直接子项；任何「深路径」保护都可能被改名祖先绕过（#1822）。QAQH B4/B5 的规范化 fail-closed 仍然必须有。
- `probe()` 与实际 launch 之间宿主可能变化；**没有**事后强制回执，B1 必须自检。
- 超时/取消不等于已确认排空；SDK 不给 job 句柄/custodian；长驻不可确认。
- 默认 UI 禁用与工具兼容冲突；默认环境是用户 profile 环境；本地化错误在 SDK 里乱码；`--debug` 污染 stdout。
- 遥测 Required 数据无法由用户关闭（文档），发布与隐私披露必须处理。

---

## 8. 证据索引

| 内容 | 路径 |
|---|---|
| 主套件（A–F，124 项）+ 汇总 | `spike/mxc/poc/logs/summary.json`、`logs/A*.log`…`logs/F*.log` |
| Node SDK（G，7 项） | `spike/mxc/poc/logs/G*.log`、`summary-sdk.json` |
| PTY（H，2 项） | `spike/mxc/poc/logs/H1_pty_interactive_conpty.log`、`H2_pty_timeout_semantics.log`、`summary-pty.json` |
| 补充边界探针（19 项） | `spike/mxc/poc/logs/extra/`（含 `icacls_node_vs_git.log`、`summary-extra.json`） |
| 关键单条 | `A10l_ro_nested_rename_recreate_one_launch.log`、`A10m_deny_leaf_rename_parent_one_launch.log`、`A10n_nested_deny_dir_rename_one_launch.log`、`A6a_nonexistent_git_mkdir.log`、`B6e_tool_cargo_abs_plus_cargo_ro_rustup_ro.log`、`B8f_cmd_spawns_node_abs_with_ui_false.log`、`C2b_default_deny_loopback_localhost.log`、`C6a_concurrent_allow_container.log`、`D1/D2/D3*.log`、`E5_leastprivilege_true_rejected.log`、`E16_empty_env_block_rejected.log`、`F2_capture_denials_block_mode.log`、`F3_debug_flag.log`、`G6_sdk_run_capture_denials.log`、`extra/M19_cmd_spawns_node_with_nodejs_dir_ro.log` |
| 脚本 | `spike/mxc/poc/run_poc.py`、`sdk_poc.mjs`、`pty_poc.mjs`、`extra_probe.py` |
| Rust 最小 crate 源码（已入提交）与日志 | `spike/mxc/poc/rust-min/{Cargo.toml,src/main.rs}`、`spike/mxc/poc/logs/rust-min-build.log`、`logs/rust-min-run.log` |
