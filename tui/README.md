# qaqh-tui

QAQ-Harness 的终端前端（`ratatui` + `tokio`），位于本仓 `tui/` Workspace，基于 **RingingV3**（强类型 `postcard` 帧 + 本地 IPC 多路复用，经同仓 `../core/crates/qaqh-client` 与 `qaqh-protocol`）直连本地 `qaqh serve` 守护进程。

当前唯一 UI 是 **V2 Fullscreen**；旧 TUI v1、V2 inline 与 RingingV2 HTTP/SSE 适配层已全部删除。

## 构建与运行

推荐在仓库根目录通过 `just` 构建与测试（`tui/` 为独立 Workspace）：

```bash
# 检查与单测
just check-tui
just test-tui

# 构建并打包（含 qaqh / qaqh-gpui / qaqh-tui）
just build-tui release
just release
```

也可直接在 `tui/` 下运行（若 daemon 未运行，`qaqh-client` 会自动发现或拉起 `qaqh serve`）：

```bash
cargo build --release --locked
./target/release/qaqh-tui

# 自检：发现 → 拉起/握手 → 控制面 Health
./target/release/qaqh-tui doctor

# 浏览当前 cwd 下的会话
./target/release/qaqh-tui resume
```

环境变量：`QAQH_DATA_DIR`（数据目录覆盖，默认 `%USERPROFILE%\.qaqh` 或 `$XDG_CONFIG_HOME/qaqh`）、
`QAQH_CHANNEL`（频道覆盖，debug 默认 `dev`，release 默认 `stable`）、
`QAQH_THEME`（`night` / `day` / `terminal` / `auto`）、
`QAQH_TUI_LOG`（诊断日志落盘路径，见下「排障」）。
`NO_COLOR` 存在时不输出颜色，只保留 glyph 与修饰符。

### 排障：抓客户端诊断日志

```bash
QAQH_TUI_LOG=/tmp/qaqh-tui.log cargo run
tail -f /tmp/qaqh-tui.log
```

TUI 自身默认不落日志。设了 `QAQH_TUI_LOG=<path>` 后才安装一个极简文件 logger，
把 `qaqh-client` 的诊断（timeline 重连原因、快照恢复失败、非法 cursor 告警……）
按 `[LEVEL] msg` **追加**写入该文件；不设置时 `log` 门面是空操作，行为与之前一致。
真机排查「timeline 断开 / 重连」「会话恢复为空」这类问题**先开它**——UI 上只剩
一句「断开，1000ms 后重连」，具体原因只在日志里（`ReconnectReason` 只覆盖服务端
主动终止流，普通 HTTP 错误如 401 不带 reason）。

### TUI 本地性能模式

`F10`（或 `/settings`、`Ctrl+,`）打开设置，在 **TUI 本地（不发送 daemon）→ 渲染**
选择 **动效模式 / 性能模式**，
用 `Enter` / `←→` 切换，按 `s` 保存并立即生效；`Esc` 丢弃未保存草稿。
默认关闭，不自动改变现有动画风格。

开启后，工作提示参考 Claude Code 的 reduced-motion：固定 `●` 每秒切换
正常/暗色（两秒一周期）；关闭文字扫光、首页入场扫光、选中渐显和平滑滚动。
装饰动画不再维持 60ms 快速 tick；正文、键盘、鼠标仍按事件及时更新，不限制内容流。
`QAQH_TUI_ANIM=0` 仍优先关闭圆点闪动，保留静态工作提示。

配置由 **TUI 独立管理**，与 daemon 的配置、远端连接目标无关：

- Linux/macOS：`${XDG_CONFIG_HOME:-$HOME/.config}/qaqh-tui/config.toml`
- Windows：`%APPDATA%\qaqh-tui\config.toml`

```toml
performance_mode = true
```

只保存此项不会调用 daemon 的 `config.save` / `config.load`，也不进入协议
`ConfigPatch`。该文件不是 daemon 的 `config.toml`，不要把服务端凭据放在这里。
保存采用同目录临时文件替换，拒绝未知字段、错误格式、文件符号链接和超大文件；
读取失败会显示提示，不会静默覆盖。手工修改后重启 TUI 读取。

### 启动全屏界面

```bash
cargo run
```

连接 daemon，复用 Runtime/App 状态。全屏 shell 在 alternate screen 中自持 transcript
视口、滚动位置与渲染缓存；composer、slash 菜单、thinking、status、shortcuts 固定在底部。
Workspace/Modal、会话选择器、设置、权限/ask/plan 共用 v2 路由层。

鼠标能力已覆盖：

- 滚轮滚动、回到底部、滚动条轨道点击与 thumb 拖动
- 助手消息菜单：复制 Markdown、撤销
- permission / ask / plan 按钮 hover / 按下 / 点击
- Settings 行点击
- 账号卡片：登录 / 取消 / 登出 / 刷新 / 授权页 / 复制链接 / 用量按钮、账户行选择与返回；
  DeepSeek 另有余额 / 校验 / 充值按钮，统一 hover / 按下 / 禁用反馈

账号入口在设置页的「账号登录」行（凭据来源选 `chatgpt_plan` 或
`deepseek_account`），`/account` 保留为快捷入口。卡片可滚轮浏览，小终端按钮自动换行。
复制授权链接使用 OSC 52，需要终端允许剪贴板写入；授权仍在系统浏览器完成。

Fullscreen 会启用鼠标捕获；需要终端原生选择/复制时按住 `Shift` 拖选（tmux
中同样用 `Shift` 绕过应用的 mouse tracking，或使用 `prefix + [` 的 copy-mode）。

`--no-spawn` 只连接已有 daemon，不自动拉起。旧的 `--v1` 与
`--v2-inline` 入口会明确报错退出。

ask_user 采用阻塞式单题分页：`←/→` 切题，`↑/↓` 移动选项，`Enter`
选择并前进，`Space` 只选择，`1-9/a-f` 直接选择，`e`/`z` 输入自定义答案，
`Esc` 跳过。快捷键与屏幕编号统一为 1-based。

## 界面与按键

| 区域 | 说明 |
|---|---|
| transcript | timeline 权威投影：回合 → 块（text / reasoning 可展开 / 工具卡）；顶部“加载更早消息”或 PgUp 分页，`Alt+T` 展开最近历史思考，`Alt+E` 切换最近工具卡 |
| Workspace | F4 打开 todo / 最近改动 / 会话 / 设置 / 帮助工作区 |
| composer | Enter 发送 · Ctrl+P 模式 · Ctrl+A 附件 · Ctrl+Y 撤销回合 · Ctrl+E 压缩 |
| 状态栏 | 连接相位 + epoch · toast · token 用量与上下文占比 · 活动 · 时钟 |

全局：Ctrl+T 思考回放（当前回合）· Ctrl+N 新建会话 · Alt+W 关闭标签（会话保留）·
Alt+T 展开/收起最近历史思考 · Alt+E 展开/收起最近工具卡 ·
Ctrl+L 会话列表（恢复/归档/删除，D 删除需确认）· Ctrl+, 配置面板 · F1 帮助 ·
Ctrl+C×2 / Ctrl+Q 退出。
思考回放浮层：↑↓/PgUp/PgDn 滚动 · `e` 交给 `$PAGER` 全文浏览（默认 `less -R`）· Esc 关闭。

Slash：`/new [cwd]` 新建 · `/help` 帮助 · `/clear` 清空输入 ·
`/export [path]` 导出当前会话为 Markdown（默认写入当前目录，含回合头/工具卡/思考聚合；
更早回合的折叠/归档状态如实标注）。

### 同伴与子代理实时观测（Ctrl+↑/↓）

团队成员与子代理状态来自后端 RingingV3 `TeamOverview` / `TeammateView` 与全局团队事件；
以稳定 `member_id` 与当前 `head_session_id` 为键（支持 teammate 触发 `handoff` 后链头迁移自动切流）。

- `Ctrl+↑`：深入最近拉起的子代理/队友；再次按下在队友间循环切换
- `Ctrl+↓` / `Esc`：返回父会话
- `/subagents`：查看团队成员与状态，并打开对应会话 transcript
- 观测中支持查看队友实时 transcript（任务/思考/工具/作答），以及通过 `PgUp/PgDn/Ctrl+Home/End` 滚动
- 终态结果自动路由回接收者会话；会话关闭后本地保留最后快照，卸载不等于删除

交互弹窗（优先级 permission > ask > plan）：工具权限 `a` 批准 / `d` 拒绝 /
`t` 信任目录（高风险+路径时）；ask `1-9` 选项、`e` 自定义输入、`Esc` 跳过；
plan review `a` 批准 / `g` 批准+自主 / `r` 拒绝（输入理由）。

## 架构

本仓**不含任何传输层与自建协议镜像**：端点发现、拉起 `qaqh serve`、握手校验（ALPN + 协议指纹）、四类逻辑流多路复用全部由 `qaqh-client` 承担；强类型协议视图直接来自 `qaqh-protocol` 与 `qaqh-config`。本仓只写「状态机 + 视图」。

```text
src/
  main.rs                    CLI（doctor / resume / 默认全屏）+ QAQH_TUI_LOG 文件 logger
  local_config.rs            TUI 本地渲染/性能配置（独立于 daemon config）
  runtime.rs                 qaqh-client V3 适配：SessionEvents 流管理、since_seq 续订与 ControlRequest RPC
  protocol/                  直接重导出 qaqh-protocol / qaqh-config 权威类型，禁止手抄协议视图
  app/                       App 状态机 + 投影消费 + 渲染 IR
    conversation_transcript.rs  SessionEvent → TimelineModel 增量适配
    timeline_model.rs        timeline reducer（幂等可重放）+ 压缩分隔锚 + 权威墙钟
    session.rs               单会话 UI 状态（transcript/滚动/composer/挂起交互/EventCursor）
    team.rs                  团队成员投影（以稳定 member_id 为主键，跟随 MemberSessionAdvanced）
    subagent.rs              子代理/队友视图栈导航（Ctrl+↑/↓）
    export.rs                Markdown 导出
    v3_fixtures.rs           基于 qaqh-protocol 的测试夹具
  ui/v2/                     v2 视图模型与渲染：adapter / transcript / markdown / a2ui / hit / modal / workspace / sidebar / chrome
  terminal/                  fullscreen shell、指针事件、命中区域登记
```

## RingingV3 协议面（全部经 `qaqh-client` + `qaqh-protocol`）

1. **连接与握手**：`V3Client::connect_local` 负责发现 `daemon.endpoint`、按需拉起 `qaqh serve`、校验发布渠道与协议指纹（`PROTOCOL_REV` + `PROTOCOL_FINGERPRINT`）；
2. **控制面一问一答**：统一走 `ControlRequest` → `ControlResponse`（System / Session / Command / Config / Provider / Account / Mcp / Marketplace / Pairing / Gitx / Fs）；
3. **每会话事件流**：`StreamKind::SessionEvents { session_id, since_seq }` 按单调 `seq` 增量投递（含 `TimelineAppended`、`AnswerDelta`、`ReasoningDelta`、`BlockFinal`、`ToolCallUpdated`、`TurnStarted` / `TurnFinished`、`HandoffSealed`、`MemberSessionAdvanced` 等）；遇 `CursorGap` / `ResyncRequired` 时停止流、拉取权威快照对齐 `snapshot.seq` 后重订；
4. **全局与 Blob 流**：`DaemonEvents` 推送会话/配置/工作区/MCP 全局变化；附件与大输出通过独立 `Blob` 流上传/下载。

## 多会话内存与渲染管理

- **渲染缓存 LRU**：保留 active + 最近切走的 3 个会话（共 4 个），切回命中；
  逐出的是渲染结果，不是 `SessionState` 的 timeline 模型；
- **块行共享与窗口输出**：块渲染行由 `Arc` 共享，不另存深拷贝的整份历史数组；
  只复制可见窗口，命中登记跳过屏外块；
- **按需适配**：版本变化只扫描轻量借用源，命中块不复制正文/工具输出，不重跑
  adapter 归一化；变化块才物化和渲染；
- **会话隔离**：transcript / 滚动 / composer / 挂起交互 / todo / team 全部按 `session_id`
  持有（`SessionState`），全局仅连接级身份与 toast 共享；每会话一条 `SessionEvents`
  单流互不串扰。

普通用量/团队/压缩进度/面板更新只请求 ratatui 差分绘制，不再清屏重画；
真正的终端重建（例如退出外部分页器）仍保留生命周期恢复。

## 历史演进备注

早期（2026-09-30）TUI 曾从 `qaqh-tui-app` 独立仓与 RingingV2 协议起步，经历过淘汰手抄协议镜像、对齐 V2 单流以及迁入 Monorepo 并全量切换 RingingV3（见 [V27_0_TUI_RINGING_V3_PLAN.md](../docs/v27.0/archive/V27_0_TUI_RINGING_V3_PLAN.md)）。现行测试夹具统一直接反序列化/构造 `qaqh-protocol` 权威类型（`src/app/v3_fixtures.rs`）。

## 已知边界

- Windows IME 组合输入依赖终端自身行为（crossterm 无合成事件）。
