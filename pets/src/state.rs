//! 跨平台桌宠状态机（零 Ringing 依赖：只吃强类型信号，不认识协议类型）。
//!
//! 所有时间推进都通过显式 now 注入，因此整套状态跃迁可在无图形环境（CI 无头）完整反证。

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::config::PetConfig;
use crate::menu::Menu;

/// 活跃演出帧间隔：弹跳 / 星星 / 抓包 / 掌机动画。
pub const FRAME_ACTIVE: Duration = Duration::from_millis(33);
/// 温和帧间隔：干活呼吸 / 待审批敲玻璃 / 气泡过渡。
pub const FRAME_CALM: Duration = Duration::from_millis(250);
/// 待机唤醒间隔：只为眨眼，长周期唤醒（闲置 CPU ≈ 0）。
pub const FRAME_IDLE: Duration = Duration::from_millis(4_200);

const STARTLED_HOLD: Duration = Duration::from_millis(1_200);
const HANDOFF_HOLD: Duration = Duration::from_secs(8);
const HAPPY_HOLD: Duration = Duration::from_secs(4);
const SPARKLE_HOLD: Duration = Duration::from_millis(900);
const BOUNCE_HOLD: Duration = Duration::from_millis(550);
const GAMING_AFTER: Duration = Duration::from_secs(120);
const DOZE_AFTER: Duration = Duration::from_secs(600);

/// 桌宠姿态（与情绪独立；locked_pose 非空时表示用户手动锁定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pose {
    /// 待机。
    Idle,
    /// 摸鱼打掌机。
    Gaming,
    /// 被抓包（惊吓 1.2s）。
    Startled,
    /// 干活。
    Working,
    /// 待审批。
    WaitingApproval,
    /// 已封箱交接。
    Handoff,
    /// 打瞌睡。
    Doze,
    /// 被拎起拖动中。
    Picked,
}

impl Pose {
    /// 中文标签（菜单与徽章共用）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "待机",
            Self::Gaming => "摸鱼中",
            Self::Startled => "被抓包!",
            Self::Working => "干活中",
            Self::WaitingApproval => "待审批!",
            Self::Handoff => "已封箱",
            Self::Doze => "打瞌睡",
            Self::Picked => "被拎起",
        }
    }

    /// 菜单项 / CLI 解析（大小写不敏感）。
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "idle" => Some(Self::Idle),
            "gaming" | "game" => Some(Self::Gaming),
            "startled" => Some(Self::Startled),
            "working" | "work" => Some(Self::Working),
            "waiting" | "waiting_approval" | "approval" => Some(Self::WaitingApproval),
            "handoff" => Some(Self::Handoff),
            "doze" | "sleep" => Some(Self::Doze),
            "picked" => Some(Self::Picked),
            _ => None,
        }
    }

    /// 可手动锁定的姿态（Picked / Startled 是纯演出态，不给锁）。
    pub fn lockable(self) -> bool {
        !matches!(self, Self::Picked | Self::Startled)
    }
}

/// 桌宠表情情绪。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mood {
    /// 平常。
    Normal,
    /// 开心。
    Happy,
    /// 担心（低余额 / 回合报错）。
    Worry,
    /// 困（打瞌睡）。
    Sleepy,
}

/// 余额投影（凭据始终留在 daemon，桌宠只见展示字符串）。
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct BalanceSnapshot {
    /// 是否已登录。
    pub signed_in: bool,
    /// 展示币种。
    pub currency: String,
    /// 充值钱包合计。
    pub recharge_total: String,
    /// 赠金钱包合计。
    pub bonus_total: String,
    /// 总计展示串。
    pub total_display: String,
    /// 总计数值（解析失败为 None）。
    pub numeric_total: Option<f64>,
    /// 服务端判定余额是否可用。
    pub has_usable_balance: bool,
    /// 是否低于本地阈值。
    pub low_balance: bool,
}

/// 气泡台词。
#[derive(Debug, Clone, PartialEq)]
pub struct Bubble {
    /// 文本。
    pub text: String,
    /// 过期时刻。
    pub expires_at: Instant,
}

/// 运行时对外只读状态（回环 MCP 只读它）。
#[derive(Debug, Clone, Serialize)]
pub struct PublicStatus {
    /// 生效姿态。
    pub pose: Pose,
    /// 情绪。
    pub mood: Mood,
    /// 手动锁定姿态。
    pub locked_pose: Option<Pose>,
    /// daemon 是否已连上。
    pub daemon_connected: bool,
    /// 正在观察的会话 id。
    pub watched_session: Option<String>,
    /// 活动标签。
    pub activity_label: String,
    /// 皮肤包 id。
    pub pack_id: String,
    /// MCP 端口。
    pub mcp_port: u16,
    /// 余额投影。
    pub balance: BalanceSnapshot,
}

/// 后台 tokio 任务 → UI 主线程的跨平台信号。
///
/// 该枚举刻意不认识任何协议类型：ringing.rs 负责把 RingingV3 强类型事件翻译到这里，
/// 平台层只做投影，从而保证状态机可无头单测（红→绿反证矩阵 #1 / #2 / #5）。
#[derive(Debug, Clone, PartialEq)]
pub enum PetEvent {
    /// daemon 连接状态变化。
    DaemonConnected(bool),
    /// 当前观察的会话变化。
    WatchedSession(Option<String>),
    /// 余额刷新。
    Balance(BalanceSnapshot),
    /// 回合开始。
    TurnStarted {
        /// 是否由用户输入触发。
        by_user: bool,
    },
    /// 回合结束。
    TurnFinished {
        /// 是否失败终态。
        is_error: bool,
        /// 失败说明。
        summary: Option<String>,
    },
    /// 交互待审批。
    InteractionRequested {
        /// 交互摘要（如工具名）。
        detail: Option<String>,
    },
    /// 交接封箱。
    HandoffSealed {
        /// 交接摘要。
        summary: Option<String>,
    },
    /// 活动状态变更。
    Activity {
        /// 是否在等用户。
        waiting_user: bool,
        /// 是否在跑回合。
        running: bool,
        /// 展示标签。
        label: String,
    },
    /// Provider 重试提示。
    ProviderRetrying {
        /// 当前尝试次数。
        attempt: u32,
        /// 最大次数。
        max_attempts: u32,
    },
    /// 让桌宠说一句。
    Say {
        /// 台词。
        text: String,
        /// 展示秒数。
        seconds: u64,
    },
    /// 强制设置/清除手动锁定姿态。
    SetPose(Option<Pose>),
    /// 退出流程（仅平台层消费，状态机不改变姿态）。
    Quit,
}

/// UI 主线程 → 后台任务的命令。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackendCmd {
    /// 立即刷新余额。
    RefreshBalance,
}

/// 桌宠完整运行态（仅 UI 主线程独占读写，零锁竞争）。
#[derive(Debug)]
pub struct PetState {
    /// 持久化配置。
    pub config: PetConfig,
    /// 自动姿态（可能被 locked_pose 覆盖）。
    pub pose: Pose,
    /// 情绪。
    pub mood: Mood,
    /// 手动锁定姿态。
    pub locked_pose: Option<Pose>,
    /// daemon 连接状态。
    pub daemon_connected: bool,
    /// 观察中的会话。
    pub watched_session: Option<String>,
    /// 活动标签。
    pub activity_label: String,
    /// 余额投影。
    pub balance: BalanceSnapshot,
    /// 当前气泡。
    pub bubble: Option<Bubble>,
    /// 右键菜单（None = 收起）。
    pub menu: Option<Menu>,
    /// 抓包惊吓到期时刻。
    pub startled_until: Option<Instant>,
    /// 封箱姿态到期时刻。
    pub handoff_until: Option<Instant>,
    /// 开心到期时刻。
    pub happy_until: Option<Instant>,
    /// 星星特效到期时刻。
    pub sparkle_until: Option<Instant>,
    /// 弹跳开始时刻。
    pub bounce_started: Option<Instant>,
    /// 进入空闲的时刻。
    pub idle_since: Instant,
    /// 最近一次用户交互时刻。
    pub last_interaction: Instant,
    /// 进程启动时刻（眨眼与呼吸相位基准）。
    pub started_at: Instant,
    /// 台词轮换游标。
    pub line_counter: usize,
}

impl PetState {
    /// 新建运行态（带一句欢迎气泡）。
    pub fn new(config: PetConfig, now: Instant) -> Self {
        Self {
            config,
            pose: Pose::Idle,
            mood: Mood::Normal,
            locked_pose: None,
            daemon_connected: false,
            watched_session: None,
            activity_label: "离线".to_string(),
            balance: BalanceSnapshot::default(),
            bubble: Some(Bubble {
                text: "星灵 Astra 已就绪✦ 右键可切换姿态或刷新余额。".to_string(),
                expires_at: now + Duration::from_secs(6),
            }),
            menu: None,
            startled_until: None,
            handoff_until: None,
            happy_until: None,
            sparkle_until: None,
            bounce_started: Some(now),
            idle_since: now,
            last_interaction: now,
            started_at: now,
            line_counter: 0,
        }
    }

    /// 下一句台词游标。
    pub fn next_idx(&mut self) -> usize {
        let index = self.line_counter;
        self.line_counter = self.line_counter.wrapping_add(1);
        index
    }

    /// 说一句（空串忽略，时长钳制 2~30s）。
    pub fn say(&mut self, text: impl Into<String>, seconds: u64, now: Instant) {
        let text = text.into().trim().to_string();
        if text.is_empty() {
            return;
        }
        self.bubble = Some(Bubble {
            text,
            expires_at: now + Duration::from_secs(seconds.clamp(2, 30)),
        });
    }

    /// 触发弹跳（可选星星特效）。
    pub fn trigger_bounce(&mut self, sparkle: bool, now: Instant) {
        self.bounce_started = Some(now);
        self.last_interaction = now;
        if sparkle {
            self.sparkle_until = Some(now + SPARKLE_HOLD);
        }
    }

    /// 生效姿态：拖动 > 手动锁定 > 自动。
    pub fn effective_pose(&self) -> Pose {
        if self.pose == Pose::Picked {
            return Pose::Picked;
        }
        self.locked_pose.unwrap_or(self.pose)
    }

    /// 应用一条跨平台信号（状态机唯一入口）。
    pub fn apply(&mut self, event: PetEvent, now: Instant) {
        match event {
            PetEvent::DaemonConnected(connected) => {
                self.daemon_connected = connected;
                if connected {
                    if self.activity_label == "离线" {
                        self.activity_label = "待机".to_string();
                    }
                } else {
                    self.watched_session = None;
                    self.activity_label = "离线".to_string();
                    if !matches!(self.effective_pose(), Pose::Picked) {
                        self.pose = Pose::Idle;
                    }
                }
            }
            PetEvent::WatchedSession(session) => {
                self.watched_session = session;
            }
            PetEvent::Balance(balance) => {
                self.balance = balance;
                if self.locked_pose.is_none() {
                    self.mood = if self.balance.low_balance {
                        Mood::Worry
                    } else {
                        Mood::Normal
                    };
                }
            }
            PetEvent::TurnStarted { by_user } => {
                let _ = by_user;
                self.idle_since = now;
                self.activity_label = "思考中…".to_string();
                if self.locked_pose.is_some() {
                    return;
                }
                if self.effective_pose() == Pose::Gaming {
                    self.pose = Pose::Startled;
                    self.startled_until = Some(now + STARTLED_HOLD);
                    self.mood = Mood::Worry;
                } else {
                    self.pose = Pose::Working;
                    self.mood = Mood::Normal;
                }
                self.trigger_bounce(true, now);
            }
            PetEvent::TurnFinished { is_error, summary } => {
                if !is_error {
                    self.idle_since = now;
                }
                self.activity_label = if is_error {
                    "回合失败".to_string()
                } else {
                    "待机".to_string()
                };
                if self.locked_pose.is_some() {
                    return;
                }
                self.pose = Pose::Idle;
                if is_error {
                    self.mood = Mood::Worry;
                } else {
                    self.mood = Mood::Happy;
                    self.happy_until = Some(now + HAPPY_HOLD);
                }
                if let Some(summary) = summary
                    && is_error
                {
                    self.say(summary, 8, now);
                }
            }
            PetEvent::InteractionRequested { detail } => {
                self.activity_label = "待审批!".to_string();
                if self.locked_pose.is_some() {
                    return;
                }
                self.pose = Pose::WaitingApproval;
                self.handoff_until = None;
                let text = match detail {
                    Some(detail) if !detail.trim().is_empty() => {
                        format!("敲玻璃！Agent 正在等你审批：{detail}")
                    }
                    _ => "敲玻璃！Agent 正在等你审批或回答哦~".to_string(),
                };
                self.say(text, 12, now);
                self.trigger_bounce(true, now);
            }
            PetEvent::HandoffSealed { summary } => {
                self.activity_label = "已封箱".to_string();
                if self.locked_pose.is_some() {
                    return;
                }
                self.pose = Pose::Handoff;
                self.startled_until = None;
                self.handoff_until = Some(now + HANDOFF_HOLD);
                self.mood = Mood::Happy;
                let text = match summary {
                    Some(summary) if !summary.trim().is_empty() => {
                        format!("已封箱交接✦ 上下文打包完毕：{summary}")
                    }
                    _ => "已封箱交接✦ 上下文打包完毕，新会话接棒~".to_string(),
                };
                self.say(text, 10, now);
                self.trigger_bounce(true, now);
            }
            PetEvent::Activity {
                waiting_user,
                running,
                label,
            } => {
                self.activity_label = label;
                if self.locked_pose.is_some() {
                    return;
                }
                if waiting_user {
                    self.pose = Pose::WaitingApproval;
                    self.handoff_until = None;
                } else if running {
                    if matches!(self.effective_pose(), Pose::Startled | Pose::Handoff) {
                        return;
                    }
                    self.pose = Pose::Working;
                    self.idle_since = now;
                } else {
                    if matches!(self.effective_pose(), Pose::Startled | Pose::Handoff) {
                        return;
                    }
                    if self.effective_pose() != Pose::Idle {
                        self.idle_since = now;
                    }
                    self.pose = Pose::Idle;
                }
            }
            PetEvent::ProviderRetrying {
                attempt,
                max_attempts,
            } => {
                self.activity_label = format!("重试 {attempt}/{max_attempts}");
            }
            PetEvent::Say { text, seconds } => {
                self.say(text, seconds, now);
            }
            PetEvent::SetPose(pose) => {
                self.locked_pose = pose.filter(|pose| pose.lockable());
                if let Some(locked) = self.locked_pose {
                    self.pose = locked;
                }
            }
            PetEvent::Quit => {}
        }
    }

    /// 推进时钟（无事件也会走到这里，因此必须零分配、零 IO）。
    pub fn tick(&mut self, now: Instant) {
        if self
            .bubble
            .as_ref()
            .is_some_and(|bubble| now >= bubble.expires_at)
        {
            self.bubble = None;
        }
        if self.startled_until.is_some_and(|until| now >= until) {
            self.startled_until = None;
            if self.pose == Pose::Startled {
                self.pose = Pose::Working;
            }
        }
        if self.happy_until.is_some_and(|until| now >= until) {
            self.happy_until = None;
            if self.mood == Mood::Happy {
                self.mood = if self.balance.low_balance {
                    Mood::Worry
                } else {
                    Mood::Normal
                };
            }
        }
        if self.handoff_until.is_some_and(|until| now >= until) {
            self.handoff_until = None;
            if self.pose == Pose::Handoff {
                self.pose = Pose::Idle;
                self.idle_since = now;
            }
        }
        if self.sparkle_until.is_some_and(|until| now >= until) {
            self.sparkle_until = None;
        }
        if self
            .bounce_started
            .is_some_and(|started| now.saturating_duration_since(started) >= BOUNCE_HOLD)
        {
            self.bounce_started = None;
        }
        if self.locked_pose.is_none()
            && self.handoff_until.is_none()
            && self.startled_until.is_none()
        {
            let idle = now
                .saturating_duration_since(self.idle_since)
                .min(now.saturating_duration_since(self.last_interaction));
            if self.pose == Pose::Idle && idle > GAMING_AFTER {
                self.pose = Pose::Gaming;
                self.mood = Mood::Normal;
            } else if self.pose == Pose::Gaming && idle > DOZE_AFTER {
                self.pose = Pose::Doze;
                self.mood = Mood::Sleepy;
            }
        }
    }

    /// 眨眼进度（1 = 闭眼）。0.15s 闭眼 / 4.2s 周期。
    pub fn blink_phase(&self, now: Instant) -> f32 {
        let elapsed = now.saturating_duration_since(self.started_at).as_secs_f32();
        if elapsed % 4.2 > 4.05 { 1.0 } else { 0.0 }
    }

    /// 下一帧调度（红→绿反证矩阵 #5）：None = 停止定时器，只等事件唤醒。
    pub fn next_frame_delay(&self, now: Instant) -> Option<Duration> {
        if self
            .bounce_started
            .is_some_and(|started| now.saturating_duration_since(started) < BOUNCE_HOLD)
            || self.sparkle_until.is_some_and(|until| now < until)
            || self.startled_until.is_some_and(|until| now < until)
        {
            return Some(FRAME_ACTIVE);
        }
        if self.bubble.is_some() {
            return Some(FRAME_CALM);
        }
        match self.effective_pose() {
            Pose::Gaming => Some(FRAME_ACTIVE),
            Pose::Picked
            | Pose::WaitingApproval
            | Pose::Working
            | Pose::Startled
            | Pose::Handoff => Some(FRAME_CALM),
            Pose::Doze => None,
            Pose::Idle => Some(FRAME_IDLE),
        }
    }

    /// 对外只读投影。
    pub fn to_public_status(&self) -> PublicStatus {
        PublicStatus {
            pose: self.effective_pose(),
            mood: self.mood,
            locked_pose: self.locked_pose,
            daemon_connected: self.daemon_connected,
            watched_session: self.watched_session.clone(),
            activity_label: self.activity_label.clone(),
            pack_id: self.config.pack_id.clone(),
            mcp_port: self.config.mcp_port,
            balance: self.balance.clone(),
        }
    }
}

#[cfg(test)]
mod tests;
