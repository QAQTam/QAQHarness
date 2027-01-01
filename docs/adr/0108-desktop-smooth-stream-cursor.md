# ADR-0108: 桌面流式输出改为逐帧匀速游标（取代段落批量放行）

- **状态**: `Proposed`（A 已实现并有红→绿测试；B「流式气泡独立 Entity」未实现，见下；真机 GUI 体感、CPU 实测未执行）
- **日期**: 2027-01-01
- **关联**: ADR-0042（RingingV3）；`desktop/crates/qaqh-gpui-session/src/{stream_pacer,reducer,markdown_stream}.rs`

## 背景
SSE 切片仅 1–3 个词/字，但桌面端视觉是「一批一批」出现。根因在 `stream_pacer.rs`：UI 只渲染到 `committed_len`，该游标仅在语义边界（空行、列表/标题行、句末标点、围栏闭合）或 180ms 兜底定时器到点时推进，导致积压数十到上百字符一次放出。

该门控当初用于避免逐 token `cx.notify()` 造成的 Markdown 行尾抖动、行内胶囊闪烁。

## 事实核对
- `impl Render for SessionStore`：整个 store 是根视图。
- 本仓锁定的 gpui 中，`AnyView` 仅在设置 `cached_style` 时才跳过子视图 `render`；未 `cached` 时，任一重绘都会重新执行其 `render`。会话窗口内无 `.cached(` 调用。流式期间「组织答复」活体点与 shimmer 动画本就持续请求帧。
- 因此，把流式气泡拆成独立 `Entity` **本身不会**减少父级 `render` 次数；要有收益必须同时给父级时间线加 `cached` 边界，属于独立的较大改动，且缺少 CPU 实测依据。
- 流式 Markdown 已有前缀稳定分块（`markdown_stream.rs`）：已闭合块复用 `TextView` 排版缓存，只重解析末尾活跃块。

## 决定
**A（本 ADR 实施）**：用逐帧匀速游标取代批量放行。
1. 游标推进由 16ms 帧定时器驱动，仅在存在未显缓冲时运行，空载自退出。
2. 每帧步长（按字符）`ceil(backlog × dt / τ)`，`dt` 截断到 τ，τ = 120ms，至少 1 字符：积压小则近似按到达速度逐字，积压大则指数追赶，延迟上界约 τ。
3. 切点保护（仅 Answer，Markdown）：不把下列未成形前缀放出，回退到行首或反引号之前；若回退后无进展且距上次提交 ≥ 360ms（`STALL_RELEASE`）则放行，避免卡死：
   - 未终结行仅为 1–2 个围栏字符或围栏开行（info string 未完）；
   - 未终结行仅为 `#` `-` `*` `>` `|` `+` 或有序列表序号等行首标记；
   - 围栏外当前行存在未配对的行内反引号。
4. `BlockFinal` / `TimelineAppended` / `TurnFinished` 仍整段瞬时放行，零丢字。
5. 折叠态思考流保持 320ms 低频刷新；展开态思考流为纯文本，走匀速游标但不做 Markdown 切点保护。
6. 删除旧的 `find_answer_commit_boundary`、`find_reasoning_commit_boundary` 及其辅助函数与批量测试，无兼容层。

**B（未做，需单独决策）**：流式气泡独立 `Entity`。依据见「事实核对」：无 `cached` 边界则无收益。若 A 落地后实测整窗重绘仍是 CPU 瓶颈，再单开 ADR 评估 `cached` 时间线边界。

## 验证
- `cargo test -p qaqh-gpui-session --lib stream_pacer`：新增 7 个单测（另保留 1 个折叠思考节流测试）。旧实现下 3 个红（整批跳跃、半截围栏标记、裸列表标记被放出），其余 4 个在旧实现下已绿；新实现 8/8 绿。
- 未验证：真机 GUI 观感、长会话 CPU、Windows 之外平台。

## 被拒绝的方案
- 仅调小 `FALLBACK_FLUSH_INTERVAL` 等常量：仍是小批量跳动，且重绘频率上升。
- 每条 delta 直接 `notify` 并全量显示：Markdown 未成形前缀会闪烁，正是门控当初要解决的问题。

