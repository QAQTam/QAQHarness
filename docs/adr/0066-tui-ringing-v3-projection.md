# ADR-0066：独立 `tui/` 全量投影 RingingV3（零 V2 残留与三方二进制打包）

- **状态**：`已采纳并完成实施（M0–M5 已实测收口 · 2026-12-06）`
- **适用版本**：`27.0.0-alpha.2`（开发分支 `feat/tui-ringing-v3-m0`，worktree `../qaqh-wt-tui-v3`）
- **上游依据**：[AGENTS.md](../../AGENTS.md)《项目宪法 v2》第 1/2/5/6/8/12/13 条、[ADR-0042](0042-ringing-v3-rust-native-ipc-and-quic.md)（RingingV3 零 V2 残余）、[ADR-0046](0046-native-structured-visualization-no-webview.md)（`ToolArtifactView` 取代前端文本解析）、[V27_0_TUI_RINGING_V3_PLAN.md](../v27.0/V27_0_TUI_RINGING_V3_PLAN.md)

## 1. 背景（只写已被代码验证的事实）

1. 根目录 **`tui/`** 是**独立 workspace**（有自己的 `Cargo.lock` 与 `[profile]`），与 `core/`、`desktop/` 并列，承载 `qaqh-tui(.exe)` 独立分发形态；它不受核心 workspace 的 crate 数上限与注释铁闸约束，因此保留了 53k 行的鼠标引擎、命中图、富 Markdown 与动画体系。
2. 该树历史链路依赖 `../qaqh-backend/crates/{qaqh-client,qaqh-ringing,qaqh-ringing-contract,qaqh-types,qaqh-config-api,qaqh-profile}`——这条相对路径在本仓**不存在**，`cargo check` 直接失败（`no matching package named qaqh-client found`）。
3. `core/crates/qaqh-tui` 是 `alpha.1` 的「内嵌极简 TUI」实现（`port::CoreLink` 进程内直连），与独立 `tui/` 是**两个不同产物**；蓝图裁决保留独立二进制形态，该 crate 的去留延后讨论，本次未动。
4. 独立 `tui/` 内部另有三处代际残留：`src/genui/`（A2UI 编译链，11 文件 3.4k 行，未接线）、`app/ringing_v2.rs`（V2 会话状态机）、`app/timeline_compat.rs`（离线 timeline wire 视图）+ `app/v2_fixtures.rs`（手抄信封 fixture）。

## 2. 决策

1. **依赖切到同仓权威实现**：`qaqh-client`（`V3Client`/channels）、`qaqh-protocol`（唯一强类型契约）、`qaqh-config`（`default-features = false`，只吃 `profile::dto` 的 DTO 面）；**不引入**任何 V2 crate，不做 V2-over-V3 翻译层。
2. **`src/protocol/mod.rs` 只做整 crate 转出**：`pub use qaqh_protocol::*;` + 配置三型 + 无版本前缀。手挑清单会制造「清单漏项 → 下游自行 import」的第二条路径，接缝必须落在 crate 边界。
3. **TUI 自有投影词汇独立成模块**（`app/transcript_view.rs`）：它由 V3 的 `BlockView`/`ToolCallView`/`ToolArtifactView` **单向派生**，绝不回传、绝不参与协商。视图层（`ui/v2/*`）零协议依赖。
4. **清理 `genui/`**：`ToolArtifactView` 已是结构化产出的权威（ADR-0046），`ui/v2/adapter.rs` 直接按变体投影成富卡片（`artifact_header`/`artifact_body`），删除 A2UI 编译链与 `regex` 依赖。
5. **注册表条目直接吃协议类型**：`App::workspaces` / `ActionResult::Workspaces` /
   `WorkspacePickTarget::Move` 全是 `crate::protocol::{WorkspaceEntry, WorkspaceId}`，
   `session::WorkspaceEntry`（String 镜像）与唯一的投影函数一并删除——镜像层的存在
   本身就是「两处字段各自漂移」的入场券。
6. **`/remote` 改为设备配对**：删除「拼 `https://` 地址 + Bearer + 证书指纹 + `daemon.json`」的 V2 直连路径；页面只剩 `PairingRequest::{CreateInvite,ListDevices,RevokeDevice}` + 邀请码二维码 + 两段确认吊销。跨机通路归 27.0.0 的 `iroh` 切片。
7. **事件摄入单入口 + 游标闸**：`app/session.rs::EventCursor` 承担单调 `seq` 去重与 `ResyncRequired` 关闸；收到 resync 时**两条腿一起走**（重取 `SessionSnapshot` + `restart_stream(0)` 全量回放），只重取快照会漏掉缺口与重连之间的可靠帧。
8. **Ask 多选按协议回传**：`AskQuestion.multiple` 为真时，`AskPanel` 的多选集合回传**多条**标签（`AskAnswer.answers: Vec<String>`），不退化成单选；单选与多选在存储上分开（`selections` / `multi`），渲染分别用 `◉/○` 与 `☑/☐`。
9. **三方二进制打包**：`scripts/package.py` 新增 `--tui-target-dir`，把 `qaqh-tui(.exe)` 与 `qaqh`/`qaqh-gpui` 并列装配，安装脚本软链 `$BIN_DIR/qaqh-tui`，卸载同步清理；版本号三方（`core`/`desktop`/`tui`）**Fail-Closed** 比对，任一不一致直接 `FAIL`。`justfile` 新增 `check-tui`/`test-tui`/`test-tui-e2e`/`build-tui` 并纳入 `check`/`release`/`package`/`package-debug`。

## 3. 被否选项

| 选项 | 为什么不做 |
|---|---|
| **在 `tui/` 里保留 V2 客户端 + 一层 V3 适配壳** | 宪法第 2/5/6 条明令禁止 V2-over-V3 转换层。保留旧客户端意味着两套凭据/两套发现/两套重连逻辑同时活着，且协议演进时壳层会静默漂移（手抄字段漏了不报错）。 |
| **用 `core/crates/qaqh-tui`（alpha.1 内嵌极简 TUI）取代独立二进制** | 已验证它会砍掉 11k 行纯 UI（鼠标命中、命中图、滚动条拖拽、富 Markdown、动画）；蓝图裁决保留独立分发形态。且内嵌形态绑死 `CoreLink` 进程内直连，等价于给前端造第二条协议路径。 |
| **把 V2 的 `TimelineToolDisplay`（header/body/outcome）第二层投影留下来** | 它就是 ADR-0046 判定要退役的那一层：`ToolArtifactView` 已是结构化产出，再投影一次 = 两层投影各自漂移。删除后 `adapter` 的 `artifact_header`/`artifact_body` 是唯一投影点。 |
| **保留 `ReasoningKind`（摘要/加密/抹除标签）** | V3 的块事件**没有这个字段**：协议不下发就没有可信依据，继续画标签等于编事实。渲染层改为不标注，`/summary` 标记一并退役。 |
| **`AskQuestionView.multiple` 问题按单选回传** | 用户勾了两条、后端只收到一条 = 静默丢答案。协议 `answers: Vec<String>` 本就支持多条，前端不得压缩。 |
| **`/remote` 继续保留 HTTPS+Bearer 直连，另加配对页** | 两条远端路径会让「这台设备到底怎么连上的」有两个答案；V3 的远端身份是 `iroh` 公钥，直连 Bearer 与之不可调和。 |
| **让 `tui/` 加入根 workspace 以复用 `Cargo.lock`** | 它有自己的 `[profile]`（`debug = 1`、`lto = thin`）与独立的 `ratatui` 锁定意图；并入根 workspace 会把核心 workspace 的成员语义、crate 数上限与 lints 铁闸套上去，等于砍掉独立形态的核心价值。 |

## 4. 后果

- **收益**：`tui/` 的协议面从「V2 客户端 + 5 个契约 crate 手抄」收敿到 3 个同仓 crate；`genui/`（3.4k 行）+ `ringing_v2.rs` + `timeline_compat.rs` + `v2_fixtures.rs` 物理消失；工具富卡片有了唯一投影点；`qaqh-tui` 进了安装包与 CI 门禁。
- **代价（诚实台账）**：
  1. `ReasoningKind` 的「摘要/加密」区分**不可恢复**（协议无字段）；
  2. 手动压缩（`Ctrl+K`）在 V3 没有 RPC，键位保留但显式提示「当前 daemon 不支持」，模型层 `in_flight_compact` 能力保留待接线；
  3. 会话累计用量由客户端按 `TurnFinished.usage` 累加（V3 `SessionSummary` 不带聚合），口径是「本会话内已观测累计」；
  4. 真机 GUI/TUI 操作验收、Windows/macOS 打包实测、跨机配对兑换**未跑**（详见蓝图 §六「未覆盖清单」）；
  5. **通用账号切换不可用**：`AccountRequest::Select` 在后端 `v3_bridge` 返回
     `Unavailable`（"generic account manager does not exist"），V3 只有 per-provider
     账号动作。TUI 保留键位与命中区但**不伪造成功**，按 Enter 给出可见说明并指向
     「重新走该 provider 的登录授权」——要恢复真正的切换能力必须由后端补协议。
- **失败模式**：`EventCursor` 的 resync 闸若被绕过，旧代际增量会拼进新时间线（错位的假历史）——因此 `accept` 在闸关闭时**无条件拒绝**，不存在「尽量应用」的分支。
- **闸门冲击**：新增 `just check-tui`/`test-tui`/`test-tui-e2e`，`package-debug` 由两二进制变三二进制；HS-01 静态铁闸**零变化**（实测仍 ALL GREEN）。
- **并发写入者撞车留痕**（宪法第 15 条）：本切片施工期（2026-12-06 夜间）主检出树
  `/home/qaqtam/项目/QAQHarness` 上有另一写入者正在把 `qaqharness-core` 改名为
  `qaqh-core`（未提交，涉及 `core/Cargo.toml`、`justfile`、`scripts/hard-standard-*.sh`、
  `.github/workflows/*.yml` 等 18 个文件）。该改名**不触及** `tui/` 与
  `qaqh-client`/`qaqh-protocol`/`qaqh-config`，本切片因此不受影响；但 `justfile` 双方
  同名改动（对方改 crate 名、本方加 `*-tui` 目标）在合并时需**逐行复核**，
  `build-core`/`test-core` 的 `-p qaqharness-core` 需按合并时的新 crate 名重解析。

## 5. 落地清单

- [x] `tui/Cargo.toml` 三方依赖切换 + 版本对齐 `27.0.0-alpha.2`
- [x] 物理删除 `src/genui/`、`app/ringing_v2.rs`、`app/timeline_compat.rs`、`app/v2_fixtures.rs`
- [x] 新 `src/protocol/mod.rs`（整 crate 转出）+ 新 `src/runtime.rs`（V3 连接/流泵/重连）
- [x] transcript reducer 改吃 `SessionSnapshot`/`SessionEvent`（`timeline_model::apply_event`）
- [x] 工具富卡片改吃 `ToolArtifactView`（`adapter::artifact_header/artifact_body`）
- [x] 审批/Ask 改吃结构化 `InteractionView`：`PermissionPanel` 自带 `interaction_id`（应答不再反查快照/不多发一次 RPC）、三作用域键盘 `1/2/3` 与鼠标三按钮同一语义、多题 + 多选
- [x] 工作区注册表条目直吃协议强类型（删 `session::WorkspaceEntry` String 镜像）
- [x] `/settings` `/account` `/remote` `/subagents` `/workspace` `doctor`/`resume` 切 V3
- [x] `justfile` + `scripts/package.py` + `arch_package.py` + `nsis-package.ps1` 三方二进制口径
- [x] 单测复活（362 passed / 0 failed）+ V3 端到端联调（真 `qaqh serve`）
- [ ] 真机 GUI/TUI 操作验收（需有终端的人）
- [ ] Windows/macOS 打包实测
- [ ] 跨机配对兑换联调（依赖 27.0.0 `iroh` 远端切片）
- [ ] 手动压缩 RPC（等后端补事件）
