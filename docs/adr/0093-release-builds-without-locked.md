# ADR-0093 发布编译不再传 `--locked`

- **状态**: 已实施（`justfile` 的 `build-core` / `build-desktop` / `build-tui` / `build-pet` 已去掉 `--locked`；`check` / `test` / CI 未改）
- **决策日期**: 2026-12-27
- **关联**: 收窄 [ADR-0081](0081-unified-release-packaging-and-ci.md) 发布链路上的锁文件闸门。不改 CI 的 `--locked`。

## 背景

`just release` 在 Windows 上走 `build-*` → `nsis`。四条编译配方都带 `--locked`。`core` / `desktop` / `tui` / `pets` 是四个 workspace，协议 crate（`qaqh-protocol` / `qaqh-client` / `qaqh-transport`）的版本随发版上跳。卫星仓的 `Cargo.lock` 只记了 path 依赖的旧版本号时，`--locked` 直接拒绝更新锁文件，发布在编译前失败。发版节奏快于手改四份 lock。

## 决策

1. `build-core`、`build-desktop`、`build-tui`、`build-pet`（Unix 与 Windows，release 与 debug）不再传 `--locked`。Cargo 按当前 manifest 就地对齐 lock：已锁定的第三方版本保持不动，只补 path 依赖版本或锁文件缺失。
2. `check-*`、`test-*`、`nextest-*`、`pgo-core` 与 `.github/workflows/ci.yml` 继续 `--locked`。第三方漂移仍然不能靠一次发布编译混进去。
3. 不改目标目录、`--manifest-path`、按 bin 选择，以及 Windows release 的 `link.exe` 覆盖。那些不是锁文件问题。

## 被否决

- **继续 `--locked`，每次发版手改四份 lock**：发布被版本戳卡住，正是本次要去掉的成本。
- **连 CI / `just check` 一起去掉 `--locked`**：本地发布可以改写 lock，但 CI 仍要拒绝未提交的依赖漂移。
- **发版前单独跑 `cargo update`**：多一步，而且会把兼容范围内的第三方版本一起抬高。普通 `cargo build` 只在 lock 与 manifest 不一致时改写。

## 后果

- `just release` 可能改写 `core/Cargo.lock`、`desktop/Cargo.lock`、`tui/Cargo.lock`、`pets/Cargo.lock`。这些 diff 仍要提交，否则下一次 `--locked` 的 `just check` 或 CI 会红。
- 锁文件缺失或索引过期时，发布编译会访问 crates.io。`--locked` 时期这一步被直接拒绝。
