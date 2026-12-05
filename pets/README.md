# qaqh-pets (`qaqh-pet`)

QAQ-Harness 的纯原生 Windows Rust 桌宠（零 Electron、零 WebView2、零 Node 进程、零 .NET 运行时）。

## 核心特性

- **原生 Win32 分层透明窗**：基于 `qaq-winui-reactor` (`windows-sys 0.100.0`) 的 `WS_EX_LAYERED` + 复用 `DIBSection` + `UpdateLayeredWindow`，透明像素原生穿透，无 GPU 驱动黑底问题，闲置自动降频省电。
- **纯 CPU 软光栅 + 中文排版**：`tiny-skia`（原生 Premultiplied Alpha）+ `cosmic-text` 自动调用 Windows 系统字体渲染中文气泡与余额徽章。
- **直连 RingingV2 (`qaqh-client`)**：自动读取本机 `qaqh-daemon` discovery，零密钥暴露地查询 `dsaccount.balance` 并订阅活跃会话 SSE 事件：
  - 用户主动派活（`TurnStarted { input_id: Some(_) }`）→ 正在玩掌机时触发「被抓包暂停 + 惊吓」演出后切回干活；
  - `WaitingUser` → 感叹号跳动 + 敲玻璃气泡提醒审批；
  - `HandoffSealed` → 封箱交接专属姿态与播报；
  - 彻底退出 `qaqh-electron` 后，只要 `qaqh-daemon` 在跑，桌宠依然常驻工作。
- **内置 120×80 像素游戏屏**：像素砍树（含苦力怕彩蛋）+ 自动贪吃蛇，点击屏幕可切换游戏，双击屏幕召唤苦力怕。
- **内置回环 Streamable-HTTP MCP (`http://127.0.0.1:47832/mcp`)**：暴露 `pet_balance` / `pet_control`，可直接配进 `qaqh-daemon` 的 `config.toml` 让 Agent 控制桌宠说话、切姿态、开关游戏屏。
- **热换皮肤包**：自动检索 `~/.qaqh/pet-packs/<id>/pack.json` 与 `./packs/<id>/pack.json`，支持自定义透明 PNG 立绘和中文台词。

## 运行与验收

```powershell
# 编译并运行（开发版带控制台日志）
cargo run

# 发布版（无控制台窗口，体积极小）
cargo build --release
```

命令行快速联调（无需等真实回合即可测演出）：
```powershell
curl "http://127.0.0.1:47832/health"
curl "http://127.0.0.1:47832/state"
curl "http://127.0.0.1:47832/say?text=你好主人"
curl "http://127.0.0.1:47832/dev/event?kind=work-start"
curl "http://127.0.0.1:47832/dev/event?kind=waiting-user"
curl "http://127.0.0.1:47832/dev/event?kind=handoff"
curl "http://127.0.0.1:47832/dev/event?kind=creeper"
```

在 `qaqh-daemon` 的 `config.toml` 中接入 MCP（可选）：
```toml
[mcp.servers.qaqh-pet]
url = "http://127.0.0.1:47832/mcp"
default_timeout_secs = 15
```

## 许可证

- **源代码**：按 [MIT](LICENSE-MIT) 或 [Apache-2.0](LICENSE-APACHE) 双许可提供（任选其一）。
- **默认角色包美术资产**（`packs/default/sprites/*.png`）：按 [CC-BY-4.0](LICENSE-CC-BY-4.0) 许可提供，详见 [ASSETS.md](ASSETS.md)。
