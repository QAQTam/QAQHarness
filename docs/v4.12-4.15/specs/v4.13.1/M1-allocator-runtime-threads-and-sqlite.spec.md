# SPEC: M1 — 跨平台 `mimalloc` 全局分配器、Tokio 线程上限与 SQLite 页缓存收敛

> **所属阶段**：`v4.13.1` 第 2 棒（后端 + `qaqh-client`，收官后端 `4.13.1`） · **前置要求**：`M0` 已在 `../qaqh-wt-v4.13.1-mem` 提交并通过全量门禁 · **下游交付**：后端 `4.13.1` 合入 `main`；前端开启 `M2`
> **总蓝图**：[V4_13_1_MEMORY_AND_RENDER_PLAN.md](../../V4_13_1_MEMORY_AND_RENDER_PLAN.md) · **架构 ADR**：[ADR-0057](../../../adr/0057-100h-memory-budget-o1-bounds-and-gpui-render-decoupling.md) §2.2

---

## 1. 勘察基线

1. **默认 glibc `ptmalloc2` 多 arena 碎片放大**：
   - 全仓无 `#[global_allocator]`；Linux 8 核宿主机下 `qaqh-daemon` 实际分裂出 8 个 25–39 MiB glibc arena（合计 283 MiB，其中 81 MiB 掉进 Swap），仅靠 `unload_idle_sessions` 偶发调用 `libc::malloc_trim(0)` 无法阻止长时单会话堆碎片攀升。
2. **Tokio 运行时线程无上限**：
   - `crates/qaqh-daemon/src/main.rs:86,121` 使用 `tokio::runtime::Runtime::new()`（8 worker + 默认 `max_blocking_threads = 512`），现场实测拉起 **44 个 `tokio-rt-worker`**；
   - `crates/qaqh-client/src/discovery.rs:324-333` 使用 `Builder::new_multi_thread().enable_all()`，在 `qaqh-gpui` 进程内仅为 1 条本地 UDS 连接拉起 **8 个 `qaqh-client`** 线程。
3. **SQLite 连接池与页缓存未收敛**：
   - `crates/qaqh-session/src/db/read_pool.rs:10`：`READ_POOL_CAPACITY = 4`（拆除 `projector.rs` 250ms 轮询后读并发大幅下降）；
   - `crates/qaqh-session/src/db/mod.rs:217-247` 与 `read_pool.rs:40-53` 未显式设置 `PRAGMA cache_size`，每连接默认 2 MiB（5 连接 = 10 MiB）且从未周期执行 `PRAGMA shrink_memory;`。

---

## 2. 冻结目标架构

### 2.1 `qaqh-daemon` 接入跨平台 `mimalloc` 全局分配器
- **依赖核验（宪法 #16）**：引入 `mimalloc` 前核对最新稳定版本与特性配置（默认构建带 `secure` 关闭以保性能，支持 Linux / Windows MSVC / macOS 三端无 autotools 编译）。
- 在 `crates/qaqh-daemon/Cargo.toml`（与根 `Cargo.toml` `[workspace.dependencies]`）引入 `mimalloc`（**仅限二进制入口 `qaqh-daemon` 注册 `#[global_allocator]`，绝不注册在库 crate 中以免污染下游消费者**）。
- 保留 `crates/qaqh-runtime/src/service/common.rs` 的 `release_freed_heap_memory()` 钩子（在 `mimalloc` 生效后，若 `mimalloc` crate 暴露 `mi_collect(false)` 则按需触发轻量回收，否则保持跨平台安全 no-op；严禁留死 `libc::malloc_trim` 与 `mimalloc` 混调误以为释放了 `mimalloc` 堆！）。
- **注意**：`qaqh-daemon` 60s 巡检尾部在系统空闲时可执行一次轻量化内存整理（SQLite `PRAGMA shrink_memory;` + 可选分配器轻回收），不再把内存回收绑死在 `idle_unload` 触发上。

### 2.2 显式收敛 `qaqh-daemon` 与 `qaqh-client` Tokio 运行时线程数
- `crates/qaqh-daemon/src/main.rs`：
  - 将 `run`（与 `acp`）的 `tokio::runtime::Runtime::new()` 替换为显式构建器辅助函数 `build_daemon_runtime()`：
    - `.worker_threads(std::thread::available_parallelism().map(|n| n.get().clamp(2, 4)).unwrap_or(2))`
    - `.max_blocking_threads(16)`
    - `.thread_keep_alive(Duration::from_secs(15))`
    - `.thread_name("qaqh-rt")`
  - 将 `status()` / `stop()` 等一次性短命 CLI 子命令改为 `Builder::new_current_thread().enable_all()`（免得执行一次 `qaqh-daemon status` 拉起 8 条线程）。
- `crates/qaqh-client/src/discovery.rs:324-333`：
  - `runtime()` 显式收紧为：
    - `.worker_threads(2)`
    - `.max_blocking_threads(4)`
    - `.thread_keep_alive(Duration::from_secs(15))`
    - `.thread_name("qaqh-client")`

### 2.3 SQLite 连接池与页缓存收敛
- `crates/qaqh-session/src/db/read_pool.rs:10`：`READ_POOL_CAPACITY` 从 `4` 收敛为 **`2`**（核对 `read_pool` 并发排队单测 `leases_queue_when_pool_is_exhausted_then_drain` 与新容量同步）。
- `crates/qaqh-session/src/db/mod.rs` & `read_pool.rs`：
  - 写连接与所有读连接打开时统一执行 `PRAGMA cache_size = -1024;`（单连接封顶 1 MiB 页缓存，1 写 + 2 读总计 `<= 3 MiB`）与 `PRAGMA temp_store = MEMORY;` 禁用或默认 FILE（避免大排序在堆上吃内存）；
  - 在 `crates/qaqh-session/src/db/maintenance.rs` 新增 `pub fn shrink_memory(conn: &Connection) -> Result<(), DbError>`（执行 `PRAGMA shrink_memory;`），并接入 `qaqh-daemon/src/server.rs` 60s 巡检。

---

## 3. 先立红灯反证测试（宪法 #12）

1. **`sqlite_connections_enforce_1mib_cache_size_and_pool_cap_2`**（`crates/qaqh-session/src/db/` 测试）：
   - 打开 `Db`，同时检查写连接和读池连接 `PRAGMA cache_size` 均等于 **`-1024`**，且第 3 个并发读租约必须排队等待前 2 个释放（旧实现 `cache_size == -2000`、容量 4，必红）。
2. **`daemon_and_client_runtime_builders_enforce_bounded_workers`**（`crates/qaqh-daemon` & `crates/qaqh-client` 单测）：
   - 验证 `qaqh-client` 运行时工作线程数 `<= 2`、`qaqh-daemon` 运行时工作线程数 `<= 4` 且 `status`/`stop` 用 `current_thread`。
3. **`mimalloc_smoke_and_burst_reclaim`**（`crates/qaqh-daemon` 集成测试或独立测试二进制，Linux）：
   - 分配 64 MiB 碎片化字符串块后全部 drop，等待短时衰减后校验进程 `VmRSS` 显著回落（证明分配器真归还物理页，不重演 glibc 永不归还）。

---

## 4. 允许修改白名单

- 根 `Cargo.toml`、`Cargo.lock`（添加 `mimalloc`；如同步封板 `v4.13.1`，按需更新版本位）
- `crates/qaqh-daemon/{Cargo.toml, src/main.rs, src/server.rs}`
- `crates/qaqh-client/src/discovery.rs`
- `crates/qaqh-session/src/db/{mod.rs, read_pool.rs, maintenance.rs}`
- `crates/qaqh-runtime/src/service/common.rs`
- `docs/v4.12-4.15/V4_13_1_MEMORY_AND_RENDER_PLAN.md`（仅回填 §五 `M1` 台账行）

---

## 5. 越界停机条件

1. `mimalloc` 在本机 Linux 编译与 `aws-lc-rs` / `rusqlite` 发生符号冲突或链接失败 → **立即停机汇报**（备选方案：仅在 `cfg(target_os = "linux")` 评估 `tikv-jemallocator` 或 `mimalloc` `override` feature 调整，禁止静默退回默认分配器假装完成）。
2. 收紧 `READ_POOL_CAPACITY = 2` 或 `worker_threads(2..=4)` 导致 `cross_root_isolation`（`L-01 < 20ms`）或 `v3_server::invariants::guard_02` 延迟退化 → **立即停机**并定位热点。

---

## 6. 机器验收脚本（本切片完工门禁，必全绿）

```bash
set -euo pipefail
export CARGO_TARGET_DIR=/home/qaqtam/项目/qaqh-backend/target

# 1. 静态核验：global_allocator 仅落在 qaqh-daemon；不再有裸 Runtime::new()
rg -n '#\[global_allocator\]' crates/qaqh-daemon/src/main.rs
! rg -n '#\[global_allocator\]' crates/ --glob '!crates/qaqh-daemon/**'
! rg -n 'tokio::runtime::Runtime::new\(\)' crates/qaqh-daemon/src/main.rs
rg -n 'READ_POOL_CAPACITY: usize = 2;' crates/qaqh-session/src/db/read_pool.rs

# 2. 编译与零告警
RUSTFLAGS="-D warnings" cargo check --locked -j2 --workspace --lib --bins
cargo check --locked -j2 --workspace --all-targets

# 3. 定向与关键集成测试
cargo test --locked -j2 -p qaqh-session -p qaqh-client
cargo test --locked -j2 -p qaqh-runtime --test cross_root_isolation -- --nocapture
cargo test --locked -j2 -p qaqh-daemon --bin qaqh-daemon -- --test-threads=1

# 4. 核验二进制已链接 mimalloc 符号（Linux）
nm -C "$CARGO_TARGET_DIR/debug/qaqh-daemon" 2>/dev/null | rg -m1 'mi_malloc' || true

# 5. 主仓干净确认
test -z "$(git -C /home/qaqtam/项目/qaqh-backend status --porcelain --untracked-files=no)"
```
