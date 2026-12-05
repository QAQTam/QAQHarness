use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// 桌宠姿态（与情绪独立，支持自动跟随 RingingV2 或用户手动锁定）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pose {
    Idle,
    Gaming,
    Startled,
    Working,
    WaitingApproval,
    Handoff,
    Doze,
    Picked,
}

impl Pose {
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

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "idle" => Some(Self::Idle),
            "gaming" | "game" => Some(Self::Gaming),
            "startled" => Some(Self::Startled),
            "working" | "work" => Some(Self::Working),
            "waiting" | "waiting_approval" => Some(Self::WaitingApproval),
            "handoff" => Some(Self::Handoff),
            "doze" | "sleep" => Some(Self::Doze),
            "picked" | "pick" => Some(Self::Picked),
            _ => None,
        }
    }
}

/// 桌宠表情情绪。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mood {
    Normal,
    Happy,
    Worry,
    Sleepy,
}

/// 持久化配置（存放在 `%USERPROFILE%\.qaqh\pet-config.json`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct PetConfig {
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub scale: f32,
    pub show_balance: bool,
    pub always_on_top: bool,
    pub low_balance: f64,
    pub pack_id: String,
    pub mcp_port: u16,
    /// QAQH Electron 主程序路径（由设置页拉起时自动记录，供点击/双击唤回主窗）。
    pub shell_exe: Option<String>,
    /// 开发态启动 Electron 时附带的 app 目录参数；打包态为 None。
    pub shell_arg: Option<String>,
}

impl Default for PetConfig {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            scale: 1.0,
            show_balance: true,
            always_on_top: true,
            low_balance: 10.0,
            pack_id: "default".to_string(),
            mcp_port: 47832,
            shell_exe: None,
            shell_arg: None,
        }
    }
}

impl PetConfig {
    pub fn path() -> PathBuf {
        user_qaqh_dir().join("pet-config.json")
    }

    pub fn load() -> Self {
        let path = Self::path();
        match std::fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<Self>(&raw).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self) {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}

pub fn user_qaqh_dir() -> PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE") {
        return PathBuf::from(profile).join(".qaqh");
    }
    if let Ok(home) = std::env::var("HOME") {
        return PathBuf::from(home).join(".qaqh");
    }
    PathBuf::from(".qaqh")
}

/// DeepSeek 账户余额投影（来源于 RingingV2 `dsaccount.balance`，凭据留在 daemon）。
#[derive(Debug, Clone, Default, Serialize)]
pub struct BalanceSnapshot {
    pub connected: bool,
    pub signed_in: bool,
    pub currency: String,
    pub recharge_total: String,
    pub bonus_total: String,
    pub total_display: String,
    pub numeric_total: Option<f64>,
    pub has_usable_balance: bool,
    pub low_balance: bool,
    pub error: Option<String>,
}

/// 气泡台词。
#[derive(Debug, Clone)]
pub struct Bubble {
    pub text: String,
    pub expires_at: Instant,
}

/// 运行时对外共享只读状态（供 MCP `pet_control status` / `pet_balance` 读取）。
#[derive(Debug, Clone, Serialize)]
pub struct PublicStatus {
    pub pose: Pose,
    pub mood: Mood,
    pub locked_pose: Option<Pose>,
    pub daemon_connected: bool,
    pub watched_session: Option<String>,
    pub activity_label: String,
    pub pack_id: String,
    pub mcp_port: u16,
    pub balance: BalanceSnapshot,
}

/// 发往 UI 主线程的命令/事件。
#[derive(Debug, Clone)]
pub enum PetEvent {
    DaemonConnected(bool),
    WatchedSession(Option<String>),
    BalanceUpdated(BalanceSnapshot),
    WorkStarted { by_user: bool },
    WorkEnded { is_error: bool, summary: Option<String> },
    ActivityChanged { waiting_user: bool, running: bool, label: String },
    HandoffSealed { work_summary: String },
    ProviderRetrying { attempt: u32, max_attempts: u32 },
    StreamPhase { label: String },
    ToolActivity { tool_name: String },
    Say { text: String, seconds: u64 },
    SetPose { pose: Option<Pose> },
    Quit,
}

/// UI 主线程向后台 RingingV2 任务发的控制命令。
#[derive(Debug, Clone)]
pub enum BackendCmd {
    RefreshBalance,
}

/// 桌宠完整运行态（仅由 UI 线程独占读写，零锁竞争）。
pub struct PetState {
    pub config: PetConfig,
    pub pose: Pose,
    pub mood: Mood,
    pub locked_pose: Option<Pose>,
    pub daemon_connected: bool,
    pub watched_session: Option<String>,
    pub activity_label: String,
    pub balance: BalanceSnapshot,
    pub bubble: Option<Bubble>,
    pub startled_until: Option<Instant>,
    pub happy_until: Option<Instant>,
    pub handoff_until: Option<Instant>,
    pub sparkle_until: Option<Instant>,
    pub bounce_started: Option<Instant>,
    pub idle_since: Instant,
    pub last_interaction: Instant,
    pub started_at: Instant,
    pub blink_phase: f32,
    pub line_counter: usize,
}

impl PetState {
    pub fn new(config: PetConfig) -> Self {
        let now = Instant::now();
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
            startled_until: None,
            happy_until: None,
            handoff_until: None,
            sparkle_until: None,
            bounce_started: Some(now),
            idle_since: now,
            last_interaction: now,
            started_at: now,
            blink_phase: 0.0,
            line_counter: 0,
        }
    }

    pub fn say(&mut self, text: impl Into<String>, seconds: u64) {
        let text = text.into().trim().to_string();
        if text.is_empty() {
            return;
        }
        let secs = seconds.clamp(2, 30);
        self.bubble = Some(Bubble {
            text,
            expires_at: Instant::now() + Duration::from_secs(secs),
        });
    }

    pub fn next_idx(&mut self) -> usize {
        let i = self.line_counter;
        self.line_counter = self.line_counter.wrapping_add(1);
        i
    }

    pub fn trigger_bounce(&mut self, sparkle: bool) {
        let now = Instant::now();
        self.bounce_started = Some(now);
        self.last_interaction = now;
        if sparkle {
            self.sparkle_until = Some(now + Duration::from_millis(900));
        }
    }

    pub fn effective_pose(&self) -> Pose {
        if self.pose == Pose::Picked {
            return Pose::Picked;
        }
        if let Some(locked) = self.locked_pose {
            return locked;
        }
        self.pose
    }

    pub fn needs_active_fps(&self) -> bool {
        let now = Instant::now();
        self.bounce_started.is_some_and(|t| now.duration_since(t) < Duration::from_millis(550))
            || self.sparkle_until.is_some_and(|t| now < t)
            || self.startled_until.is_some_and(|t| now < t)
            || matches!(self.effective_pose(), Pose::WaitingApproval | Pose::Picked)
    }

    pub fn tick_timers(&mut self) {
        let now = Instant::now();
        if self.bubble.as_ref().is_some_and(|b| now >= b.expires_at) {
            self.bubble = None;
        }
        if self.startled_until.is_some_and(|t| now >= t) {
            self.startled_until = None;
            if self.pose == Pose::Startled {
                self.pose = Pose::Working;
            }
        }
        if self.happy_until.is_some_and(|t| now >= t) {
            self.happy_until = None;
            if self.mood == Mood::Happy {
                self.mood = if self.balance.low_balance {
                    Mood::Worry
                } else {
                    Mood::Normal
                };
            }
        }
        if self.handoff_until.is_some_and(|t| now >= t) {
            self.handoff_until = None;
            if self.pose == Pose::Handoff {
                self.pose = Pose::Idle;
            }
        }
        if self.sparkle_until.is_some_and(|t| now >= t) {
            self.sparkle_until = None;
        }
        // 自动节奏：空闲 2 分钟切掌机摸鱼，空闲 10 分钟打瞌睡
        if self.locked_pose.is_none() {
            let idle_dur = now.duration_since(self.idle_since).min(now.duration_since(self.last_interaction));
            if self.pose == Pose::Idle && idle_dur > Duration::from_secs(120) {
                self.pose = Pose::Gaming;
            } else if self.pose == Pose::Gaming && idle_dur > Duration::from_secs(600) {
                self.pose = Pose::Doze;
                self.mood = Mood::Sleepy;
            }
        }
        // 眨眼周期（每 4.2 秒眨一次，持续 150ms）
        let elapsed = now.duration_since(self.started_at).as_secs_f32();
        let cycle = elapsed % 4.2;
        self.blink_phase = if cycle > 4.05 { 1.0 } else { 0.0 };
    }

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
