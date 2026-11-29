//! 会话 owner(v4.10 P5-1 领域拆分):单个会话的业务顺序与生命周期唯一决定者。
//!
//! - **所有业务写与事件广播只在 owner 泵发生**:状态变更先提交、再发布,
//!   seq 分配单点化;事件面是 `qaqh_ringing_v3::SessionEvent`(零旧契约);
//! - 异步入口把"提交+发布"打包成请求闭包投递进泵,oneshot 等待回执;
//! - 执行路径经 [`ToolLifecycle`] 非阻塞上报工具生命周期与结构化效果;
//!   实时输出直接进入同一业务队列,广播有界,绝不让工具执行等慢 UI。
//!
//! owner 自身是宿主 tokio runtime 上的一个任务,不是每会话一条 OS 线程
//! (v4.4 P1-2 / L-31)。定序纪律:泵单线程串行消费信箱,"先落库、后 emit"
//! 原子完成。等回执的入口一律 `async fn`;只投递不等回执的方法
//! (`publish`、`queue_block`、各 delta、`ToolLifecycle::*`)保持同步签名。
//!
//! 模块拓扑:
//! - [`types`]:泵消息与结算载荷(`ToolSettlement` / `ExecSessionSettlement`);
//! - [`events`]:seq + 广播唯一出口(先入环、后广播);
//! - [`pump`]:业务顺序泵与 exec 输出合帧(ADR-0030);
//! - [`lifecycle`]:`SessionOwner` 公共 API(回合/块/交互/元数据);
//! - [`tool_lifecycle`]:执行路径侧同步句柄(`ToolLifecycle` / `ToolRun`);
//! - [`directory`]:`OwnerDirectory`(daemon 全局一份,每会话一个 owner)。

use qaqh_ringing_v3::{SessionEvent, SessionEventFrame};

pub use crate::replay_ring::{AttachResult, ReplaySlice};

mod blocks;
mod directory;
mod events;
mod lifecycle;
mod pump;
mod tool_lifecycle;
mod turns;
mod types;

pub use directory::{OwnerDirectory, SessionRunState};
pub use lifecycle::SessionOwner;
pub use tool_lifecycle::{ToolLifecycle, ToolRun, read_exec_output_log_range};
pub use types::{ExecSessionSettlement, ExecSessionUpsert, MetadataPatchError, ToolSettlement};

pub(crate) use pump::run_pump_loop;

/// 每会话事件缓冲;落后客户端经快照 + `seq` 水位重新同步(报告一 §194)。
pub(crate) const EVENT_CHANNEL_CAPACITY: usize = 1024;

/// V3 帧的规范别名(订阅面统一走这里,防止再次引入旧契约帧)。
pub type V3SessionEventFrame = SessionEventFrame;

/// 外部生产者的公共事件出口直接复用 V3 事件类型(spec §1.3 冻结)。
pub type V3SessionEvent = SessionEvent;
