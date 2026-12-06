//! `ADR-0053` 平等队友运行时:稳定逻辑成员与链头路由。
//!
//! 成员身份 = `(team_id, member_id, name)` 扁平三元组;会话链头
//! (`head_session_id`)随 handoff 原子推进。旧父权树词汇已物理退役。

pub(crate) mod router;

pub(crate) use router::{MemberIdentity, MemberRouter};
