# QAQHarness GPUI (`desktop/`)

QAQHarness 的原生 GPUI 桌面前端（`qaqh-gpui`），位于本仓 `desktop/` Workspace，通过 **RingingV3**（强类型 `postcard` 帧 + 本地 IPC 多路复用，经同仓 `../core/crates/qaqh-client`）连接 `qaqh` 核心。

支持 Linux（Wayland / X11）与 Windows。业务状态直接使用 `qaqh-protocol` 共享契约，连接、租约与四类流订阅由 `qaqh-client` 管理。

## Workspace 结构

- `crates/qaqh-gpui` — 主应用入口、窗口宿主、托盘与验收测试驱动
- `crates/qaqh-gpui-wire` — RingingV3 客户端桥接（直接消费 `qaqh-client` / `qaqh-protocol` / `qaqh-config`）
- `crates/qaqh-gpui-kit` — 主题、Palette token、Lucide 图标集与基础 UI 组件
- `crates/qaqh-gpui-render` — 代码高亮与轻量文本渲染底座
- `crates/qaqh-gpui-session` — 会话状态、流式增量节拍器（`stream_pacer`）、时间线与 Markdown 渲染
- `crates/qaqh-gpui-shell` — 多会话工作台、侧栏、团队面板、设置与账号交互壳层

## 安装候选包

在仓库根目录执行 `just release` 或 `just install-local` 即可生成/安装完整包（包含 `qaqh`、`qaqh-gpui`、`qaqh-tui`）。解压发布包后运行：

```sh
bash install.sh                     # 默认 ~/.local，无需管理员权限
# 或 bash install.sh /absolute/prefix
```

安装包包含 `qaqh`、`qaqh-gpui` 和 `qaqh-tui`。首次打开时会自动发现或拉起 `qaqh serve`；在「设置 → 服务商与模型」添加服务商、模型和密钥，再新建会话。「设置 → 账号」支持经系统浏览器登录 ChatGPT 套餐（SIWC）与 DeepSeek 账号，凭据保存在本机管理器。
Linux 运行需要 Wayland/X11、Vulkan 驱动，以及 fontconfig、freetype、xkbcommon、ALSA、EGL 等系统库。安装器会校验二进制摘要和缺失的动态库。
卸载使用包内 `bash uninstall.sh`，会话、配置和草稿会保留。

托盘「退出」确认框走系统原生对话框：KDE 需要 `kdialog`（Arch：`sudo pacman -S kdialog`），
GNOME 需要 `zenity`，其他桌面可用 `yad`。三者都缺失时主窗会弹出「缺少原生对话框组件」提示。

## 日常使用

- `Ctrl+N` 新建会话，`Ctrl+K` 搜索会话，`Ctrl+F` 搜索消息，`Ctrl+,` 打开设置。
- Enter 发送，Shift+Enter 换行；支持中文 IME、复制/剪切/粘贴。
- 图片与 UTF-8 文本附件支持上传为 Blob 引用；图片可在输入区和历史中预览。
- 发送失败保留草稿与原命令身份；结果待确认时可查回执或重试原请求。
- 会话重命名/归档/删除收进侧栏右键菜单，重载配置在设置页；均使用 RingingV3 原生控制面命令。
- 草稿、最近会话、窗口大小、侧栏宽度、折叠状态和本地源码目录映射保存在本地工作台持久化文件。
- 只订阅当前会话，非活跃会话按预算裁剪渲染缓存；后台会话通过全局事件提示状态变化。

```sh
qaqh-gpui --version
qaqh-gpui --probe
qaqh-gpui --diagnostics > diagnostics.txt
```

诊断仅包含版本、协议代际、epoch、水位及会话/命令身份，不导出正文、密钥或配置。日志保留轮转上限。

## 构建与检查

`desktop/` 是 `QAQHarness` Monorepo 的成员 Workspace，直接依赖同仓 `../core/crates/{qaqh-client,qaqh-protocol,qaqh-transport,qaqh-config}`。推荐在**仓库根目录**使用 `just` 构建与检查：

```sh
# 零告警编译检查与桌面端单测
just check-desktop
just test-desktop

# 跨端契约与桥接联动门禁（HS-05）
just hs05

# 编译桌面端二进制（release / debug）
just build-desktop release

# 一键三端构建并打包到根 package/
just release
```

## 能力门禁与原生验收

在 `desktop/` 目录下运行能力静态校验与本地无头验收（验收仅连接临时目录里的 daemon 和回环模型，不消耗模型额度）：

```sh
python3 scripts/check-capabilities.py
cargo build --release --locked --features acceptance -j1
python3 scripts/acceptance.py --client target/release/qaqh-gpui --daemon ../core/target/release/qaqh
```

`acceptance` 特性不进入默认发布构建，打包脚本拒绝带有该特性的二进制。
能力声明见 [capabilities.json](docs/capabilities.json)，视觉规范见 [DESIGN-LAW.md](docs/DESIGN-LAW.md)。

## 许可证

本项目自有代码可按 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 使用。
第三方高亮查询沿用 [nvim-treesitter 的 Apache-2.0 许可证](assets/queries/README.md)。
内嵌字体 Google Sans 与 Google Sans Code 遵循 [SIL Open Font License 1.1](assets/fonts/README.md)（完整授权正文见 [OFL-GoogleSans.txt](assets/fonts/OFL-GoogleSans.txt) 与 [OFL-GoogleSansCode.txt](assets/fonts/OFL-GoogleSansCode.txt)）。
