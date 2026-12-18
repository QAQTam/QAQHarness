<!-- CODEGRAPH_START -->
## CodeGraph

In repositories indexed by CodeGraph (a `.codegraph/` directory exists at the repo root), reach for it BEFORE grep/find or reading files when you need to understand or locate code:

- **MCP tool** (when available): `codegraph_explore` answers most code questions in one call — the relevant symbols' verbatim source plus the call paths between them, including dynamic-dispatch hops grep can't follow. Name a file or symbol in the query to read its current line-numbered source. If it's listed but deferred, load it by name via tool search.
- **Shell** (always works): `codegraph explore "<symbol names or question>"` prints the same output.

If there is no `.codegraph/` directory, skip CodeGraph entirely — indexing is the user's decision.
<!-- CODEGRAPH_END -->

# Desktop (`qaqh-gpui`) 协作准则

`desktop/` 是 `QAQHarness` Monorepo 的桌面端 Workspace。全局工程哲学、RingingV3 协议铁律、千行文件管制、反证测试、宿主机资源保护与安全 Git 纪律**一律以根目录 [`AGENTS.md`](../AGENTS.md)（《项目宪法 v2》）为准**；以下为 `desktop/` 专属补充细则：

1. **RingingV3 纯消费端纪律**：`desktop/` 仅通过同仓 `../core/crates/{qaqh-client,qaqh-protocol,qaqh-transport,qaqh-config}` 消费强类型协议与连接发现，严禁自建 V2/HTTP 转换层、手抄协议视图或绕过 `qaqh-client` 直连 IPC。
2. **前端视觉立法（`docs/DESIGN-LAW.md`）**：`qaqh-gpui` 一切外观/UI 改动必须遵守 [docs/DESIGN-LAW.md](docs/DESIGN-LAW.md)（词汇表 + 布局预算 + 验收清单），验收按清单逐条执行。硬规则四条：
   - ① **icon-first**：持久控件（侧栏入口 / 列表动作 / 状态指示 / composer 工具条）一律用内嵌 Lucide（`gpui_kit_assets::IconName`）+ tooltip，新增文字 chip 即违规，文字只许做表单标签 / tooltip 正文 / 二级 meta；
   - ② **字阶五档封顶**（页标题 / 行标题 / meta / 微注 / 数据），raw id 与 ULID 禁止作为展示标题，只许进 tooltip 或 meta 行；
   - ③ **密度预算**：侧栏顶部功能区固定 8 行高度、会话行高 ≤28px、首屏无滚动可见 ≥10 行会话、每屏 accent ≤2 处；
   - ④ **Token 约束**：间距走 4px 网格、圆角只用 kit 三个 `RADIUS` token、颜色只走 `Palette` 语义槽，裸 hex/rgb 一律打回。
3. **验证口径**：在仓库根目录使用 `just check-desktop`、`just test-desktop`、`just hs05`；能力声明校验在 `desktop/` 下跑 `python3 scripts/check-capabilities.py`。
