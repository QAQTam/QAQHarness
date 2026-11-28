# Code Mode v2（`oxc + rquickjs`）细化设计与最小 PoC（`P4-C`）

> 状态：`设计定案 + 最小 PoC 实测通过` · 2026-11-28 · 执行：小模型（QAQ P4-C 专题）  
> 依据：[ADR-0049](../adr/0049-v4-9-tool-architecture-and-codemode-v2.md) §决策六（`已采纳（未实施）`）· [V4_9_EXECUTION_PLAN §四](V4_9_EXECUTION_PLAN.md)（`P4-C` 任务卡）· `P4-1` 已冻结契约 `crates/qaqh-tool-core/src/v2/`  
> 交付物：本文档 + 独立实验 crate `crates/qaqh-ptc-qjs`（worktree `feat/v4.9-p4-c-codemode-v2`，基线 `fcbbc345`）  
> 硬约束遵守情况：**未修改** `session_loop.rs` / `manager.rs` / `qaqh-ringing-v3` / `qaqh-tool-core` / 任何现有生产接线；新 crate 自带独立 `[workspace]` 表，根 `Cargo.toml` 零改动（见 §8 挂载形态）。

---

## 0. 结论速览（TL;DR）

| 决策点 | 定案 | PoC 验证状态 |
|---|---|---|
| TS 剥除 | `oxc 0.160.0` 全管线：Parser → Semantic(`with_enum_eval(true)`) → Transformer → Codegen | ✅ 12 测全绿（注解剥除 + enum 降级实测） |
| 语法错行号 | 包装头偏移还原（`WRAPPER_HEAD_LINES = 1`），映射 `ToolFailure{ ArgsDecode, field_violation }` | ✅ 红→绿实测（`syntax_error_restores_user_line_and_maps_to_argsdecode`） |
| 沙箱引擎 | `rquickjs 0.15.0`（quickjs-ng），**默认 features = `["std"]` + opt-in `futures`**，**禁开 `rust-alloc`** | ✅ `set_memory_limit` 实测真生效 |
| 硬闸① 内存 | 32 MiB 硬顶；超限 `InternalError("out of memory")`，quickjs-ng 对 InternalError 打 `is_uncatchable_error`（C 源 L8805/L8749），JS `try/catch` **不可捕获** | ✅ 实测（64 MiB 分配被硬终止，`caught` 哨兵未返回） |
| 硬闸② 中断 | `set_interrupt_handler` 返回 `true` → `JS_ThrowInterrupted` = InternalError("interrupted") + 显式 `JS_SetUncatchableError`（C 源 L8893-L8897）；死循环 `try/catch` **不可捕获** | ✅ 实测（400ms 看门狗硬终止，`caught` 哨兵未返回） |
| 硬闸③ 零环境 | 全局只注入 `tools` / `state` / `console`；`process`/`require`/`fetch`/`Bun`/`Deno` 均未定义 | ✅ 实测（8 项探针全 `undefined`） |
| 错误契约 | JS `ToolCallError` 只读字段 `name/tool/stage/code/retryable/detail/hint`，直接投影自 v2 `ToolFailure` 模型面（`project_model_failure`，物理剔除 `internal_cause_chain`） | ✅ 实测（allSettled if 线 + 未捕获中止强类型视图） |
| 程序形态 | `FunctionBody` + 显式跨轮 `state` 槽（不用裸 REPL） | ✅ 实测（持久 / `reset: true` / handoff / 异常自动清空 + `state_reset` 提示） |
| 子调用 | `<parent_call_id>:ptc:<seq>`，提交顺序编号，账面含成败与失败码 | ✅ 实测（`t4:ptc:1..3`） |

**红→绿口径**：每条反证测试的注释标注「红场景」＝对应守卫缺失时观察到的失败形态（行号 +1 / 64MiB 分配成功返回 / 死循环挂死整个 runtime / `err.code` 读不到导致 if 线失效）；当前实现全部绿。

---

## 1. TS 前置解析与擦除流水线（`oxc`）

### 1.1 流水线与实测 API 形态（oxc 0.160.0，当前 crates.io 稳定版）

```
模型 code（FunctionBody，可擦除 TS）
  → wrap：async function __qaq_main__(tools, state, console) { <code> }
  → oxc_parser::Parser::new(&Allocator, text, SourceType::default().with_typescript(true)).parse()
  → 诊断检查（diagnostics.has_errors() → 行号还原 → TsSyntaxFailure）
  → oxc_semantic::SemanticBuilder::new()
        .with_check_syntax_error(true)
        .with_enum_eval(true)          // ← 0.160 真实 API：enum 降级强制要求，否则 transformer panic
        .build(&program) → semantic.into_scoping()
  → oxc_transformer::Transformer::new(&allocator, path, &TransformOptions::default())
        .build_with_scoping(scoping, &mut program)   // TS 类型剥除 + enum → 运行期对象
  → 单函数体守卫（AST：body.len() == 1 && Statement::FunctionDeclaration）
  → oxc_codegen::Codegen::new().build(&program).code  // 纯 JS 文本
```

实测要点（全部来自 registry 源码核对 + 编译期/运行期验证，非编造）：

1. `Parser::new(allocator, source_text, source_type)` 三参形态；`ParserReturn { program, diagnostics, fatal_error, .. }`（0.160 已从 `errors: Vec<ParseError>` 换成 `Diagnostics` 包 `OxcDiagnostic`，span 在 `labels[i].span()`）。
2. **`with_enum_eval(true)` 是 enum 降级的强制前置**：不开启则 transformer 在 `typescript/enum.rs:179` panic（实测踩中）。ADR 要求的「评估开启 enum 降级」结论：**开启**，enum/namespace 均可安全降级（`strip_erases_annotations_and_downlevels_enum` 实测通过）。
3. **行号还原契约**：包装头 1 行（`WRAPPER_HEAD_LINES = 1`），`user_line = wrapper_line − 1`；列号不换算（包装头单行、行首对齐，列不变）。错误 span 落在包装头/尾上时不再还原（`checked_sub` + `max(1)` 夹紧）。**红场景**：不减偏移 → 模型看到的行号系统性 +1，自纠循环每轮改错行。
4. **单函数体守卫（纵深防御）**：剥除后顶层 AST 必须恰好是 1 个函数声明。实测证实：用户代码 `};` 早闭合后夹带顶层语句必然因包装尾括号失衡先产生语法错（`guard_rejects_top_level_statements_after_early_close`），AST 守卫作为第二道防线保留（防未来包装形态变化或解析恢复产生的畸形程序）。
5. `deny(missing_docs)` + `unsafe_code = "forbid"`（crate 级）——oxc 调用全链零 `unsafe`。

### 1.2 失败映射（冻结）

```
TsSyntaxFailure → ToolFailure {
    stage: ArgsDecode,
    code: field_violation,
    detail: FieldViolation { field: "code", reason: "typescript syntax error at line L, column C: <msg>" },
    recovery_hint: "Fix the TypeScript at user line L and resend run_code.",
    internal_cause_chain: [wrapper_line、help 等审计面信息]   // 模型面投影时物理剔除
}
```

---

## 2. `rquickjs`（quickjs-ng）异步沙箱与三道硬闸

### 2.1 架构

- `AsyncRuntime` + `AsyncContext` 跑在**专用单线程**上（生产形态：专用 OS 线程 + current-thread Tokio runtime + `LocalSet`；PoC 测试用 `#[tokio::test]` current-thread runtime）。
- 宿主工具经 `ToolHost` trait（生产实现 = `P4-3` `ToolDispatcher`）执行：PoC 的 trait 签名即 `call(call_id, tool, args) -> Pin<Box<dyn Future + Send>>`——**Send future** 形态保证工具可以在主 Tokio 池执行，VM 线程 job 队列只驱动 promise。生产接线时在 `ToolHost` 实现内做 channel hop（mpsc 请求 + oneshot 回执），工具零 VM 线程执行。
- 参数/返回值以 JSON 字符串经 `Ctx::json_stringify` / `json_parse` 穿越 VM 边界（零自定义 `FromJs` 面，防止半解码值进入 VM）。
- 全链路零 `unsafe`（crate 级 `unsafe_code = "forbid"`；quickjs 的 unsafe 全部封装在 rquickjs 内部）。

### 2.2 版本与 feature 纪律（实测核实）

- `rquickjs 0.15.0`（crates.io 当前稳定；meta crate `default = ["std"]`）。
- **`rust-alloc` 是 opt-in feature，本 crate 未启用** → quickjs 内建分配器 + 其分配记账，`set_memory_limit` 真实生效（反证②为证：64 MiB 分配在 32 MiB 顶上被拒）。
- opt-in `futures` 已启用：`AsyncRuntime` / `AsyncContext` / `function::Async` 包装 / promise future 驱动。

### 2.3 三道硬闸的引擎级证据（rquickjs-sys 0.15.0 vendored quickjs-ng C 源）

| 硬闸 | C 源证据 | JS 侧可见行为 |
|---|---|---|
| ① 内存硬顶 | `JS_ThrowOutOfMemory`（`quickjs.c` L8805）→ `JS_ThrowInternalError(ctx, "out of memory")`；`JS_ThrowError` 宏对 `JS_INTERNAL_ERROR` 一律 `js_set_uncatchable_error(val, true)`（L8735/L8749） | `InternalError: out of memory`，`try/catch` 不可捕获 |
| ② 中断 | `JS_ThrowInterrupted`（L8893-L8897）= `JS_ThrowInternalError("interrupted")` + 显式 `JS_SetUncatchableError` | `InternalError: interrupted`，`try/catch` 不可捕获 |
| ③ 零环境 | quickjs-ng 标准内建不含 `process`/`require`/`fetch`/`Bun`；宿主侧仅注入 `tools`/`state`/`console` | 探针全 `undefined` |

rquickjs 0.15.0 官方文档注释（`runtime/async.rs` L166-168）同样明示：interrupt handler 返回 `true` → "raise and **uncatchable** exception"。

### 2.4 看门狗的关键设计约束（实测踩坑记录）

**CPU 死循环会阻塞 VM 线程的 executor**：`while(true){}` 在单次 poll 内永不返回，同线程的 Tokio 定时器永远无法被 poll → `tokio::time::timeout` 形同虚设。因此中断旗标必须由**独立 OS 线程**置位：

```text
run_function_body:
  spawn OS 线程：recv_timeout(timeout) 超时 → interrupt_flag.store(true)
  await execute_in_vm(...)            // VM 线程
  cancel_tx.send(())                  // 正常结束 → 看门狗提前退出（不等满预算）
  watchdog.join()
```

该设计同时服务超时与用户取消（取消 = 置同一旗标；`RunFailureKind::Timeout` 与 `Cancelled` 语义在生产接线时由置位来源区分）。`recv_timeout` 通道形态避免每轮白等满预算。

### 2.5 红→绿反证结果（实测原文摘要）

| 测试 | 断言 | 结果 |
|---|---|---|
| `memory_hard_cap_terminates_uncatchably` | `try { "x".repeat(64Mi) } catch { caught }` 必须以 `RunFailureKind::OutOfMemory` 终态收场（`caught` 哨兵不得返回）；state 自动清空；< 3s | ✅ |
| `infinite_loop_is_interrupted_uncatchably` | `try { while(true){} } catch { caught }` 在 400ms 看门狗下以 `RunFailureKind::Timeout` + "interrupted" 收场；总耗时 < 5s | ✅ |
| `sandbox_zero_environment_permissions` | `typeof process/require/fetch/Bun/Deno/globalThis.process/globalThis.require/globalThis.importScripts` 全 `"undefined"` | ✅ |

**红场景声明**：②若未设 interrupt handler，死循环会挂死整个 current-thread runtime（本测试将永久挂起而非变红）——这正是必须由独立线程看门狗 + 引擎级 uncatchable 语义双保险的原因，无法用常规单测演示红色态，已在测试注释中如实标注。

---

## 3. 面向 `if` 线自主规划的强类型 `ToolCallError` 契约

### 3.1 JS 侧冻结字段（只读）

`await tools.xxx(args)` 失败时 promise reject 的对象：

| 字段 | 类型 | 来源（v2 契约） | 说明 |
|---|---|---|---|
| `name` | `"ToolCallError"` | — | 判别标识（跨 realm 用名字，不用 `instanceof`） |
| `tool` | `string` | 调用的工具名 | |
| `stage` | `ErrorStage` | `ErrorStage` serde wire 名 | 10 阶段闭集：`"Registry"|"Policy"|"ArgsDecode"|"Permission"|"Sandbox"|"Scheduler"|"Execution"|"Timeout"|"Cancelled"|"Transport"` |
| `code` | `string` | `ToolErrorCode` | 稳定 snake_case 机器码（`text_mismatch` 等 14 内置码） |
| `retryable` | `boolean` | `retryable` | 决策输入，宿主不做自动重试 |
| `detail` | `Record<string, JsonValue>` | `ErrorDetail` **扁平化投影** | `{ kind: <snake_case 判别名>, ...平铺字段 }`；`McpFault.kind` → `mcp_kind` 防撞名 |
| `hint?` | `string \| undefined` | `recovery_hint` | 面向恢复 |
| `message` | `string` | 派生 | `tool \`x\` failed: stage=.. code=..` |

**投影路径**：`ToolFailure` → `project_model_failure()`（`internal_cause_chain` 物理剔除）→ 手工映射为 JS `Object` → `Ctx::throw()` → rquickjs 把当前异常对象作为 promise rejection 值传播（`PromiseFuture::poll` 实测语义：rejection 值经 `ctx.throw` 回注当前异常，`ctx.catch()` 可取回）。**审计面**记录 Rust 侧 `ToolFailure` 原件（含 cause chain），JS 对象仅是模型面镜像，不回流审计。

### 3.2 三组编排范式与提示词微示例（落 `qaqh-ptc-sdk` 的文案草稿）

**范式 ①（依赖前置失败 → 不 `catch` 立即中止）**

```ts
// 前置读取是后续编辑的锚点来源：失败则整段作废，让宿主看到明确失败点。
const file = await tools.read({ path: "src/config.rs" });
const next = file.content.replace("old", "new");
await tools.edit({ path: "src/config.rs", old_string: "old", new_string: next });
return { done: true };
```

> 实测：未捕获 `ToolCallError` 冒出顶层 → `RunOutcome::Failed { kind: ToolErrorUnhandled, tool_error: { tool, stage, code, retryable, hint } }`，state 槽自动清空并提示 `state_reset`（`uncaught_tool_call_error_aborts_with_typed_view`）。

**范式 ②（批量改独立文件 → `try/catch` 按 `code` 放行无关落盘）**

```ts
const results: Array<{ path: string; ok: boolean; code?: string }> = [];
for (const path of ["a.txt", "b.txt", "c.txt"]) {
  try {
    await tools.edit({ path, old_string: anchors[path], new_string: nexts[path] });
    results.push({ path, ok: true });
  } catch (error) {
    // 仅内容锚失配可继续（无关文件照常落盘）；其余失败立即上抛中止。
    if (error.name === "ToolCallError" && error.code === "text_mismatch" && error.retryable === false) {
      results.push({ path, ok: false, code: error.code });
      continue;
    }
    throw error;
  }
}
return results;
```

**范式 ③（并发读/搜 → `Promise.allSettled` 过滤成功项并聚合裁剪）**

```ts
const settled = await Promise.allSettled([
  tools.read({ path: "a.txt" }),
  tools.read({ path: "b.txt" }),
  tools.edit({ path: "c.txt", old_string: "x", new_string: "y" }),
]);
const failed = settled.filter(r => r.status === "rejected");
const ok = settled.filter(r => r.status === "fulfilled").map(r => r.value.path);
if (failed.length === 1 && failed[0].reason.code === "text_mismatch") {
  return { ok, failed: failed.map(f => f.reason.detail.path) };   // 失败项记账，无关项继续
}
throw failed[0]?.reason ?? new Error("unexpected settlement");
```

> 实测：`all_settled_tool_call_error_if_line_branch` 断言 `err.name === "ToolCallError"`、`err.stage === "Execution"`、`err.retryable === false`、`err.detail.path === "c.txt"`、`err.hint` 携带宿主恢复提示，if 分支聚合 `{ok:["a.txt","b.txt"], failed:["c.txt"]}` 返回。

---

## 4. 跨轮 `state` 槽生命周期与审计闭环

### 4.1 生命周期状态机

```mermaid
stateDiagram-v2
    [*] --> Empty: 会话创建（Sandbox::new）
    Empty --> Live: 首轮 run（懒初始化空对象，注入 __qaq_state）
    Live --> Live: 后续轮（局部变量每轮独立；state 对象跨轮持久）
    Live --> Empty: `reset: true`（RunOptions.reset_state）
    Live --> Empty: handoff（宿主显式 Sandbox::clear_state()）
    Live --> Empty: OOM / 中断 / JS 异常（runner 自动 clear + outcome.state_reset = true）
    Empty --> Live: 下一轮 run 重新懒初始化
```

- **程序形态**：每轮独立编译 `async function __qaq_main__(tools, state, console)` 的 FunctionBody——局部变量零跨轮污染，跨轮记忆只能走 `state`（显式、可审计、可重置），这正是 ADR 否决裸 REPL（被否选项 8）的结构性原因。
- **`state_reset: true` 显式提示**：终态报告携带该标志，模型据此知道上一轮的中间态已不可复用、需重建。
- **内存水位**：`state` 对象与脚本共用 32 MiB runtime 硬顶（PoC 不单独设水位；生产可在 handoff/OOM 之外增加「水位超限主动 reset」，列为未验扩展项 §9）。

### 4.2 终态报告与副作用口径（冻结）

- 每次子调用分配 `<parent_call_id>:ptc:<seq>`（seq 从 1 起按提交顺序），经 `ToolDispatcher` 落 `audit v2`（含 `parent_call_id` 血缘；PoC 以 `SubCallRecord { call_id, tool, ok, failure_code }` 账面呈现，实测 `t4:ptc:1..3`）。
- **程序内部分写入已提交后中途异常/超时**：终态报告必须列出**已成功子调用清单 + 失败点**（账面如实呈现），**绝不自动重放已提交副作用**（与 `qaqh-ptc-tools` 既有契约一致：「程序永远不会被自动重放」）；重试与否由模型基于 `state_reset` 提示 + 账面自行决策。
- 参数隐私：PoC 账面不含参数明文；生产接线时仅记 `args_sha256`（对齐 `audit v2` 红线）。

---

## 5. 脚本内并发与人工审批挂起时序

场景：`Promise.all([tools.read(...), tools.edit(...)])`，其中 `edit` 触发前端人工审批卡。

```mermaid
sequenceDiagram
    participant JS as VM 线程（quickjs job 队列）
    participant Bridge as tools 桥（ToolHost）
    participant Pool as 主 Tokio 池（ToolDispatcher）
    participant UI as 前端审批卡
    participant WD as 看门狗（OS 线程）

    JS->>Bridge: tools.read(args)　　（promise A）
    Bridge->>Pool: 子调用 #1（read，只读直行）
    JS->>Bridge: tools.edit(args)　　（promise B）
    Bridge->>Pool: 子调用 #2（edit → Permission 闸）
    Pool->>UI: 审批请求（Intent 屏障已落账）
    Pool-->>JS: promise A 先行完成（read 与审批互不阻塞）
    UI-->>Pool: 批准 / 拒绝（user decision）
    Note over WD: timeout_ms 预算独立计时（OS 线程），
    不因审批挂起而暂停
    alt 审批在预算内回执
        Pool-->>JS: promise B 完成（批准→产物 / 拒绝→ToolCallError{stage: Permission}）
        JS->>JS: all() settle → 程序继续
    else 预算耗尽仍未回执
        WD->>JS: interrupt_flag 置位
        JS->>JS: 整程序不可捕获终止（Timeout 终态）
        Note over Pool: 子调用 #2 的处理：生产接线时
        ToolDispatcher 以 CancellationToken 发起取消宽限；
        宽限内回执仍可落账（Succeeded/Failed），
        宽限耗尽落账 Indeterminate（副作用未知）
    end
```

**超时口径（冻结）**：
1. `timeout_ms` 是**整个程序**的墙钟预算（看门狗计时），不因审批挂起而暂停；PoC 默认 10s，生产由 `ToolSpec.default_timeout` 与运行参数共同决定。
2. 审批挂起中的子调用在程序被硬终止时：已越过 Intent 屏障 → 审计终态按 `audit v2` 口径为 `Indeterminate`（宽限耗尽）或随回执落终态；**未越过 Intent 屏障** → `Rejected`/`Skipped`。
3. 只读 `Promise` 与审批挂起互不阻塞（波次调度器中只读可先行完成）；`allSettled` 语义下部分失败不阻断其他分支，`all` 语义下首个 rejection 即整体 reject——两种语义的取舍由模型在脚本内自主选择，宿主不干预。
4. 用户主动取消：置位同一中断旗标 → 程序不可捕获终止 → 终态 `RunFailureKind::Timeout`（生产接线时按置位来源区分为 `Cancelled`）+ 已提交子调用如实列账。

---

## 6. 实测数据（环境：Linux x86_64，rustc 1.100.0，cargo 1.100.0，-j2，共享 `CARGO_TARGET_DIR`）

### 6.1 编译耗时

| 阶段 | 耗时 | 说明 |
|---|---|---|
| 首次 `cargo check -j2`（全新编译 oxc + rquickjs 全依赖树） | **143s** | 含 quickjs-ng C 编译单元 |
| 首次 `cargo test -j2 -p qaqh-ptc-qjs`（test profile + 链接） | **84s** | 在 check 缓存之上 |
| 增量重编（touch lib.rs） | **~1s** | 指纹全 Fresh |
| 测试执行（12 条） | **0.42s** | 含 OOM/中断硬闸测试 |

### 6.2 体积增量（debug profile，含 debuginfo；cargo 1.100 分片布局 `build/<pkg>/<hash>/out/`）

| 产物 | 体积 |
|---|---|
| `libqaqh_ptc_qjs-*.rlib`（本 crate） | **8.1 MiB** |
| 测试二进制 `qaqh_ptc_qjs-*` | **153 MiB**（debuginfo 占大头；非发布形态） |
| `liboxc_transformer-*.rlib` | 59 MiB |
| `liboxc_parser-*.rlib` | 48 MiB |
| `librquickjs_core-*.rlib`（含 C 对象） | 8.3 MiB |

> **未验**：`--release` + strip 后的发布二进制增量。按宿主机资源纪律（8 GiB RAM、严禁全仓 release）本轮刻意不跑；按上述 debug 数据外推，release strip 后增量预计在 **oxc ≈ 20-35 MiB + quickjs ≈ 1-2 MiB** 量级（外推值，非实测，诚实登记）。

### 6.3 测试结果原文摘要

```text
test result: ok. 12 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.42s

strip::tests::syntax_error_restores_user_line_and_maps_to_argsdecode ... ok
strip::tests::strip_erases_annotations_and_downlevels_enum ... ok
strip::tests::guard_rejects_top_level_statements_after_early_close ... ok
contract::tests::projection_strips_internal_cause_chain ... ok
tests::syntax_error_maps_to_argsdecode_with_user_line ... ok          ← 反证① 行号还原
tests::memory_hard_cap_terminates_uncatchably ... ok                  ← 反证② OOM 不可捕获
tests::infinite_loop_is_interrupted_uncatchably ... ok                ← 反证③ 死循环不可捕获
tests::all_settled_tool_call_error_if_line_branch ... ok              ← 反证④ allSettled + if 线
tests::uncaught_tool_call_error_aborts_with_typed_view ... ok         ← 范式① 立即中止
tests::state_slot_persistence_and_reset ... ok                        ← state 槽（持久/reset/handoff）
tests::sandbox_zero_environment_permissions ... ok                    ← 硬闸③ 零环境
tests::subcall_ledger_and_console_shim ... ok                         ← 子调用账面 + console
```

验证命令（在本 crate 目录内执行，crate 为独立 workspace，见 §8）：

```bash
cd crates/qaqh-ptc-qjs
CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target cargo test -j2 -p qaqh-ptc-qjs
```

---

## 7. 生产接线清单（`P4-3` 收编时的最小工作量）

1. **`ToolHost` 实现**：`P4-3` 的 `ToolDispatcher` 实现 `qaqh_ptc_qjs::ToolHost`（`tool_names` 取自 `FrozenToolSurface`；`call` 内走波次调度 + 审批 + `audit v2` Intent/终态落账），并把 `run_code`/`code` 工具注册为 `AsyncTool`（`ResourceScope::Opaque(ProgrammaticSubcalls)` → 强制独占波次）。
2. **VM 线程宿主**：专用 OS 线程跑 current-thread runtime；`Sandbox` 每 session 一个（state 槽存活期 = 会话存活期）；handoff 时显式 `clear_state()`。
3. **SDK 文案**：把 §3.2 三范式微示例并入 `qaqh-ptc-sdk` 的 `render_tools_sdk`（`ToolCallError` 类型声明同步升级为 `stage/code/retryable/detail/hint` 全字段版本——现声明仅 `toolName`，为 P0-4 冻结的旧形态）。
4. **审计**：`SubCallRecord` → `audit v2` 子调用事件（含 `parent_call_id`、`args_sha256`）；审批挂起按 §5 口径落 `Indeterminate`。
5. **提示词路由**：`run_code` 的 `routing_hint` 一行话进 Layer 2 路由表（P4-0 产物）。

## 8. 挂载形态（重要：对主代理收编的说明）

`crates/qaqh-ptc-qjs/Cargo.toml` 自带独立 `[workspace]` 表，**刻意不进主 workspace members**：

- 零触碰根 `Cargo.toml` 与任何现有文件（P4-C 硬约束）；
- 实测证明被 `exclude` 的 crate 在本仓无法独立构建（workspace 继承解析失败）——故采用完全独立形态，版本/edition/lints 显式自持（edition 2024、`unsafe_code=forbid`、镜像主仓 clippy lints）；
- rquickjs 引入 C 编译单元，独立形态保证它不陪葬主仓任何 `--workspace` 构建；
- **收编步骤**（主代理执行）：删除 crate 内 `[workspace]` 表 → 加入主 workspace members → 版本改 `version.workspace = true` → lints 改继承。依赖树（oxc 0.160.0 × 6 + rquickjs 0.15.0）已在共享 target 目录实测可编译。

## 9. 未验清单（诚实登记）

| 项 | 状态 | 说明 |
|---|---|---|
| `--release` + strip 发布体积增量 | ❌ 未验 | 刻意不跑全量 release（宿主纪律）；§6.2 仅 debug 实测 + release 外推 |
| Windows MSVC 下 rquickjs/oxc 编译 | ❌ 未验 | 本轮仅 Linux 实测；ADR 后果节已列桌面三端 CI 验证义务 |
| 审批挂起全链路（真实前端回执 + CancellationToken 宽限 + `Indeterminate` 落账） | ❌ 未验（设计定案） | §5 为时序设计；依赖 P4-2 audit 升级与 P4-3 调度器真实落地 |
| `state` 槽独立内存水位与超限主动 reset | ❌ 未验（扩展项） | PoC 沿用 runtime 全局 32 MiB 硬顶 |
| 波次调度器下的 PTC 子调用真并发压测（>`Promise.all` 4 路并行工具） | ❌ 未验 | PoC 工具桩为即时 future；allSettled 测试验证了编排语义而非并发度 |
| 多上下文/多 VM 同进程隔离 | ❌ 未验 | 单 session 单 Sandbox 形态已覆盖 P4-C 范围 |
| `qaqh-ptc-sdk` 旧 `ToolCallError`（仅 `toolName`）声明的升级 | ⏳ 文案已定稿（§3.1），落库留给收编 | 该 crate 当前在主仓 exclude 名单，不触碰 |
| rquickjs 0.15 `MaybePromise` 未公开导出 | ✅ 已实测规避 | 改用 `Value::try_into_promise()`（公开 API） |
| OOM 后 runtime 复用健康度 | ✅ 部分实测 | OOM 轮结束后 state 探针/下一轮运行正常（`memory_hard_cap_...` 内含后续断言）；长会话多轮 OOM 后的累积健康度未压测 |

---

## 附：PoC 代码地图

```
crates/qaqh-ptc-qjs/            （独立 workspace，零外部文件改动）
├── Cargo.toml                  版本/edition/lints 自持；禁 rust-alloc 注释
└── src/
    ├── lib.rs                  模块图 + re-exports（deny missing_docs）
    ├── strip.rs                oxc 流水线 + 行号还原 + 单函数体守卫（含 3 单测）
    ├── contract.rs             ToolCallError 投影 + detail 扁平化 + console shim（含 1 单测）
    ├── sandbox.rs              AsyncRuntime/Context 三硬闸 + state 槽生命周期
    ├── bridge.rs               ToolHost trait + tools 对象注入 + <parent>:ptc:<seq> 账面
    ├── runner.rs               run_function_body：看门狗 / 终态分类 / state 收尾
    └── tests.rs                9 条端到端反证（StubHost 工具桩）
```

版本事实源：`Cargo.toml`（oxc 系 0.160.0、rquickjs 0.15.0，`cargo search` 实证 + registry 源码逐 API 核对）。
