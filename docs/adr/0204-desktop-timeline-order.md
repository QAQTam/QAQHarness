# ADR-0204：Desktop 只按权威位置渲染流式和历史内容

状态：`提议中（未实施）` · 2027-01-01 · 前置：[0203](0203-live-order-contract.md) · [实施索引](0200-core-refactor-roadmap.md)

## 现状与边界

`desktop/crates/qaqh-gpui-session/src/reducer.rs:287–420` 分别更新 `streaming`、`arg_stream`、`tools` 和 `entries`。`timeline.rs:1694–1745` 的展开 Trace 先遍历正式块，再放非 Answer 流、参数流、未引用工具；正文还有独立展示路径。即使每个容器内部有序，拼接后也不保证交错顺序。此证据限于已检查路径，不代表所有 GUI 异常都源于这里。

## 决策

1. reducer 维护唯一逻辑行序列，正式部分按 epoch 与 ord，活动部分按服务端的锚点和相对顺序。临时与正式使用同一稳定行身份。缓存可以分开，但只负责按 ID 取内容；不得通过遍历缓存补造位置。
2. 参数预览、工具正式视图、工具输出、审批和终态在原位置更新。视图先于位置到达时按有界规则暂存或重同步，不在末尾补卡。正式块到达时原位替换，重复帧不多一行。撤销清理预览、游标和缓存。
3. Trace 折叠只合并连续且允许折叠的范围，正文是分隔点。展开恢复完整原序。Thinking 隐藏、Markdown、逐帧游标只改变可见内容，不改变行身份。禁止把所有正文一律提到工具前或挪到末尾。
4. 审查 `timeline_cache.rs` 的失效键：同长度下换身份、绑定、定稿也必须更新。`window_budget` 淘汰、分页、工具跳转和滚动锚点按稳定身份验证。不在每个 token 上全量排序或复制长文本。

保留 `ToolCallView` 和 StreamPacer；不通过调快刷新来掩盖错序。关联 [0098](0098-tool-call-view-single-source-and-search-contract.md)（已采纳、未实施）、[0108](0108-desktop-smooth-stream-cursor.md)（Proposed，A 已实现、B 未实现）。

## 验收脚本

- [ ] 用合成 V3 帧依次打开 `R,A,X,B,Y`，让 Y 先完成。逐帧记录逻辑行 ID；一旦可见，后续内容不得越过既有行。展开应为 `R,A,X,B,Y`，隐藏 R 后为 `A,X,B,Y`。X/Y 各一张卡。
- [ ] 逐一暂停在参数未全、首张工具卡、正文定稿及部分提交时，比较断连重订、完成后刷新、数据库重开、向上分页。旧 attempt、截断回合不能留下临时行。
- [ ] 在窄窗、分栏和长会话真机检查折叠、选中、滚动、跟随底部、工具跳转和游标；记录 GUI 实测与未验项。无头 reducer 测试不替代 GUI。
- [ ] 仓库根 `just check-desktop`、`just test-desktop`、`just hs05`；`desktop/` 下 `python3 scripts/check-capabilities.py`。遵守 [0200](0200-core-refactor-roadmap.md) 的 Cargo guard 要求。
