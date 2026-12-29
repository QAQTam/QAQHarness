//! 连接相位、流告警账本与连接事件（自 `app/mod.rs` 按域拆出，行为不变）。

use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnPhase {
    Opening,
    Ready,
    /// 连接本身还在（session 已协商、可继续收发），但有流报了非致命问题
    /// （断开重连中 / v2 stream结束等）。
    ///
    /// 与 [`ConnPhase::Lost`] 是**两件事**：`Lost` 是「连不上 daemon，需要
    /// 手动重连」，这里是「daemon 还连着，某条流在自愈」。所以它不能复用
    /// `Ready`（告警会被静默丢弃，用户无从得知流有问题），也不能落到 `Lost`
    /// （会误导用户去按 Ctrl+R 重连一条健康的连接）。
    ReadyWithIssue,
    Lost,
}

impl ConnPhase {
    /// 结合「当前是否有流处于告警」重算相位（纯函数，便于回归测试）。
    ///
    /// 判据：
    /// - `Ready` 家族：有告警 → `ReadyWithIssue`，告警清空 → `Ready`。
    /// - `Lost` → 不变：失联的原因比流告警更重要，相位本身也已可见。
    /// - `Opening` → 不变：还没协商出 session，「连接中」已经表达了状态。
    pub fn with_stream_issues(&self, any_issue: bool) -> ConnPhase {
        match self {
            ConnPhase::Ready | ConnPhase::ReadyWithIssue => {
                if any_issue {
                    ConnPhase::ReadyWithIssue
                } else {
                    ConnPhase::Ready
                }
            }
            other => other.clone(),
        }
    }
}

/// 进程启动意图。
///
/// `New` 显示品牌首屏，用户提交后才创建会话；`Resume` 直接进入当前工作区的
/// 会话列表，不在首屏做任何隐式会话创建。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupIntent {
    New,
    Resume,
}

/// 「当前有哪些流在告警」的账本：流身份 → 最近一条告警文案。
///
/// **按流记账，而不是一个全局布尔**：某条 v2 stream断开的同时另一条频道流恰好
/// 重连成功，不能把前者的告警当成「一切正常」清掉（反向顺序下文案还会串成后者）。
///
/// 同一 `StreamKey` 重复告警只**覆盖**文案并把它挪到最新，不堆积条目。
#[derive(Debug, Clone, Default)]
pub struct StreamIssues {
    /// 最近告警在后的顺序（[`StreamIssues::latest`] 取末位）。
    order: Vec<StreamKey>,
    messages: HashMap<StreamKey, String>,
}

impl StreamIssues {
    /// 记一条告警；返回该流此前是否**不在**告警集合里。
    ///
    /// 返回值是**为可测性保留的观察值**：生产代码不看它（调用点只关心账本状态，
    /// 相位由 [`reconcile_conn`] 统一推导），测试用它断言「同一条流重复告警不算
    /// 新增」。不要把它当成「调用方需要知道是否新增」的契约。
    pub fn raise(&mut self, stream: StreamKey, message: String) -> bool {
        let already = self.messages.contains_key(&stream);
        if already {
            // 同一条流重复告警：只覆盖文案并挪到最新，顺序表里不堆积重复项。
            self.order.retain(|k| k != &stream);
        }
        self.order.push(stream.clone());
        self.messages.insert(stream, message);
        !already
    }

    /// 该流恢复：只移除**它自己**那条告警；返回它此前是否在告警集合里
    /// （同样是为可测性保留的观察值，生产代码不看）。
    pub fn clear(&mut self, stream: &StreamKey) -> bool {
        let existed = self.messages.remove(stream).is_some();
        if existed {
            self.order.retain(|k| k != stream);
        }
        existed
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }

    /// 最近一条告警文案（状态栏展示用）。
    pub fn latest(&self) -> Option<&str> {
        let stream = self.order.last()?;
        self.messages.get(stream).map(String::as_str)
    }
}

/// 由「当前有哪些流在告警」重算可见的连接指示（纯函数，便于回归测试）。
///
/// 返回 `(相位, conn_error)`：
/// - 相位由 [`ConnPhase::with_stream_issues`] 给出；
/// - `Lost` 相位下 `conn_error` **原样保留**——那是「为什么失联」，比「某条流在
///   重连」重要，不能被流告警覆盖（失联分支靠它给用户原因）；
/// - 其余相位下 `conn_error` 恒等于账本里最近一条告警（没有告警就是 `None`），
///   所以某条流恢复后不会残留它自己的旧文案。
pub fn reconcile_conn(
    phase: &ConnPhase,
    issues: &StreamIssues,
    conn_error: Option<String>,
) -> (ConnPhase, Option<String>) {
    let phase = phase.with_stream_issues(!issues.is_empty());
    let error = if phase == ConnPhase::Lost {
        conn_error
    } else {
        issues.latest().map(str::to_owned)
    };
    (phase, error)
}

impl App {
    pub(super) fn handle_runtime(&mut self, msg: RuntimeMsg) {
        match msg {
            RuntimeMsg::Conn(ev) => self.handle_conn(ev),
            RuntimeMsg::SessionEvent { session_id, frame } => {
                self.handle_event_frame(session_id, *frame)
            }
            RuntimeMsg::SessionStreamOpen { session_id } => {
                // 规范顺序 open -> snapshot -> subscribe：流只从快照 `seq` 起放
                // replay，快照本身不进流。故每次流建立/重连都重取快照，补齐
                // 「流未连上期间」写入的交互/状态。
                self.spawn_bootstrap(session_id);
            }
        }
    }

    /// 手动重连（状态栏 `R` 与 `/remote` 页共用）。
    pub(super) fn request_reconnect(&mut self) {
        let runtime = self.runtime.clone();
        let tx = self.msg_tx.clone();
        tokio::spawn(async move {
            if let Err(error) = runtime.rebuild().await {
                let _ = tx.send(AppMsg::Action(ActionResult::RemoteReconnect {
                    result: Err(error),
                }));
            }
        });
    }

    pub(super) fn handle_conn(&mut self, ev: ConnEvent) {
        match ev {
            ConnEvent::Opening => {
                self.conn_phase = ConnPhase::Opening;
            }
            ConnEvent::Ready {
                epoch,
                epoch_changed,
            } => {
                self.conn_phase = ConnPhase::Ready;
                if self.epoch != epoch {
                    self.epoch = epoch.clone();
                }
                self.conn_error = None;
                // 新连接（首次握手 / 手动重连 / daemon 重启）：所有流都随旧客户端
                // 作废，告警账本整体清空——否则旧代遗留的告警会永久挂在状态栏上
                // （那条流再也不会发 `Recovered` 来撤自己）。
                self.stream_issues = StreamIssues::default();
                // 重拉配置（设置页读模型）与 provider 目录：目录是 `session.create`
                // 的 model_selection 与上下文分母的唯一权威来源。
                self.fetch_config();
                self.fetch_provider_catalog();
                // 重 open：重新取全部 open 会话与在跟踪子代理的快照并 re-baseline。
                let mut session_ids = self.tabs.clone();
                session_ids.extend(self.subagent_session_ids.iter().cloned());
                for session_id in session_ids {
                    self.spawn_bootstrap(session_id);
                }
                if epoch_changed {
                    self.toast(NoticeLevel::Warn, "daemon 重启：已重建连接并恢复会话");
                }
            }
            ConnEvent::Lost(reason) => {
                self.conn_phase = ConnPhase::Lost;
                self.conn_error = Some(reason);
            }
            ConnEvent::StreamIssue { stream, error } => {
                // 按流记账：只把**这条**流标成告警，相位/文案由账本统一推导。
                self.stream_issues.raise(stream, error);
                self.reconcile_conn_view();
            }
            ConnEvent::StreamRecovered { stream } => {
                // 只撤这条流自己的告警——别的流仍在自愈时必须继续显示告警，
                // 否则「A 流断开 + B 流重连成功」会把 A 的告警静默吞掉。
                self.stream_issues.clear(&stream);
                self.reconcile_conn_view();
            }
        }
    }

    /// 依据流告警账本刷新相位与 `conn_error`（唯一入口，规则见 [`reconcile_conn`]）。
    pub(super) fn reconcile_conn_view(&mut self) {
        let (phase, error) = reconcile_conn(
            &self.conn_phase,
            &self.stream_issues,
            self.conn_error.take(),
        );
        self.conn_phase = phase;
        self.conn_error = error;
    }
}
