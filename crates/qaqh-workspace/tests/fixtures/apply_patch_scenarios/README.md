# Overview
This directory is a collection of end to end tests for the apply-patch specification, meant to be easily portable to other languages or platforms.


# Specification
Each test case is one directory, composed of input state (input/), the patch operation (patch.txt), and the expected final state (expected/). This structure is designed to keep tests simple (i.e. test exactly one patch at a time) while still providing enough flexibility to test any given operation across files.

Here's what this would look like for a simple test apply-patch test case to create a new file:

```
001_add/
  input/
    foo.md
  expected/
    foo.md
    bar.md
  patch.txt
```

# QAQH Fail-Closed divergence

Upstream（Codex apply-patch 规格测试集）个别场景假设「预检通过、落盘中途失败 → 部分成功残留」。
QAQH 引擎采用 **全量预检（prepare_hunks）先于任何落盘** 的 Fail-Closed 语义：任何 `no_match`
等失败保证 **0 副作用**，残留状态对模型/用户呈现"补丁半途而废"的不一致文件系统视图且重试不可
幂等，严格劣于零副作用拒绝（宪法 #3）。差异场景登记：

- `015_fails_before_partial_success_zero_side_effects`（上游原名
  `015_failure_after_partial_success_leaves_changes`）：Update 失败发生在预检期 →
  零副作用，`expected/` 置空；runner 以名字含 `fails` 断言 `is_err`（决断归档于
  `docs/adr/0050-v4-10-session-loop-effect-sm-sqlite-and-per-root-actor.md` 附录，
  v4.11 D1-1 spec §5）。
