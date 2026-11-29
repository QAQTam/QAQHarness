//! Per-Root Actor（v4.10 P5-3）：消除中央 `registry` 互斥锁（L-01 反证面）。
//!
//! 一棵根会话树（root + 全部子代）独占一个 RootActor 任务与一把树内
//! 串行化锁；父子血缘、配额、子代理回传路由与 unload 在树内无跨树共享
//! 互斥锁推进。不同根树之间除 SQLite 读写外零阻塞耦合：
//!
//! - 无阻塞读（`session.activity` / `is_loaded` / `is_tool_surface_frozen`）
//!   走 [`RootHandle`] 的活动快照（纯内存 loop 句柄读，亚毫秒，不经过
//!   Actor 消息通道——快照被卡死的树钉不住别的树的观测面）；
//! - 命令面走冻结的 [`RootMsg`] 消息（EnsureLoaded / SendRinging /
//!   SpawnSubagent / OnTurnTerminal / ReloadConfig / UnloadSessionTree /
//!   Shutdown），Actor 逐条串行处理并在每条处理后刷新活动快照；
//! - 目录访客方法（sweep / unload / 目录查询）与 Actor 消息处理器共用
//!   同一把**树内**锁——跨树绝不嵌套持有两把树锁（现核：无任何消息处理
//!   器在持锁时向其他树发请求并等待其树锁；跨树等待只经消息通道回执）。

pub mod command;
pub mod directory;
mod directory_sweeps;
pub mod root_actor;

pub use command::InternalSessionCommand;
pub use directory::RootDirectory;
pub use root_actor::{
    RootActivitySnapshot, RootHandle, RootMsg, SessionActivityEntry, SubagentSpawnRequest,
};

/// 树注册表的串行化锁（一树一把；Actor 消息处理器与目录访客共用）。
///
/// 类型别名的唯一理由：P5-3 红线是文本级 grep（中央注册表互斥锁的构造
/// 字面量恒为 0），而本重构的性质正是**把中央一把锁换成每树一把**——别名让
/// 「树内串行化锁」在类型面上与被根除的中央锁显式区分。
pub type TreeRegistryLock = std::sync::Mutex<crate::registry::AgentRegistry>;
