//! 账号面的控制面调用（`ControlRequest::Account`）与结果落地。
//!
//! 这一层只做三件事：发请求、把回执按**预期变体**严格映射成 [`AccountOutcome`]、
//! 把结论写回 [`account::AccountState`] / [`account::AccountBook`]。所有判定
//!（何时轮询、何时算被顶掉、何时该 cancel）都在 `account` 模块的纯函数里。
//!
//! ## 不手抄形状、不解析 JSON
//!
//! 回执就是 `qaqh_protocol::account` 的强类型视图（经 `crate::protocol` 转出）。
//! 变体与 (档, 动作) 对不上时立刻报形状错误——**绝不**「猜字段名」或退化成
//! `Value` 手解：手抄/手解一份结构正是桌面端已经付过一次的代价。
//!
//! ## V2 服务面已退役
//!
//! `siwc.*` / `dsaccount.*` 的 `service_call` 路径（方法名 + 任意 JSON 参数）
//! 随 RingingV2 一起物理退场；`qaqh-client` 只剩 RingingV3 的控制面。
//! 账号域唯一入口是 [`AccountRequest`]，唯一的服务身份是 owner（daemon 侧
//! `require_owner`）。

use crate::protocol::{
    AccountRequest, AccountResponse, DsAccountModelView, DsAccountStatusView, DsBalanceView,
    DsSignInStartView, DsSignInStatusView, DsVerifyView, SiwcModelView, SiwcProfilesView,
    SiwcSignInStartView, SiwcSignInStatusView, SiwcSignOutView, SiwcStatusView,
};

use super::account::{self, AccountKind, AccountState, Flow, FlowOutcome, ModelOption, PollAction};
use super::*;

/// 一次账号域请求的用途（结果回来时的分派键）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountOp {
    Status,
    Profiles,
    Models,
    SignInStart,
    SignInPoll { id: String },
    SignInCancel,
    SignOut,
    Balance,
    Verify,
}

/// 账号域回执的**类型化**结论（每条动作只认自己那一种视图）。
#[derive(Debug)]
pub enum AccountOutcome {
    SiwcStatus(SiwcStatusView),
    SiwcProfiles(SiwcProfilesView),
    SiwcModels(Vec<SiwcModelView>),
    SiwcSignInStart(SiwcSignInStartView),
    SiwcSignInPoll {
        id: String,
        status: SiwcSignInStatusView,
    },
    SiwcSignedOut(SiwcSignOutView),
    DsStatus(DsAccountStatusView),
    DsModels(Vec<DsAccountModelView>),
    DsSignInStart(DsSignInStartView),
    DsSignInPoll {
        id: String,
        status: DsSignInStatusView,
    },
    DsSignedOut,
    SignedInCancelled,
    DsBalance(DsBalanceView),
    DsVerify(DsVerifyView),
}

/// 账号面后台结果。
#[derive(Debug)]
pub struct AccountResult {
    pub kind: AccountKind,
    pub op: AccountOp,
    pub result: Result<AccountOutcome, String>,
}

/// 把回执按 (档, 动作) 映射成类型化结论。
///
/// 这里的 `(kind, op)` 与回执变体是**一一对应**的：siwc 的动作只能回 siwc 视图，
/// 对不上就是形状错误（daemon 换了投影 / 请求串了档），必须报出来而不是猜一个。
fn account_outcome(
    kind: AccountKind,
    op: &AccountOp,
    response: AccountResponse,
) -> Result<AccountOutcome, String> {
    let outcome = match (kind, op, response) {
        (AccountKind::ChatGptPlan, AccountOp::Status, AccountResponse::SiwcStatus(view)) => {
            AccountOutcome::SiwcStatus(view)
        }
        (AccountKind::DeepSeekAccount, AccountOp::Status, AccountResponse::DsStatus(view)) => {
            AccountOutcome::DsStatus(view)
        }
        (AccountKind::ChatGptPlan, AccountOp::Profiles, AccountResponse::SiwcProfiles(view)) => {
            AccountOutcome::SiwcProfiles(view)
        }
        (AccountKind::ChatGptPlan, AccountOp::Models, AccountResponse::SiwcModels(items)) => {
            AccountOutcome::SiwcModels(items)
        }
        (AccountKind::DeepSeekAccount, AccountOp::Models, AccountResponse::DsModels(items)) => {
            AccountOutcome::DsModels(items)
        }
        (
            AccountKind::ChatGptPlan,
            AccountOp::SignInStart,
            AccountResponse::SiwcSignInStart(view),
        ) => AccountOutcome::SiwcSignInStart(view),
        (
            AccountKind::DeepSeekAccount,
            AccountOp::SignInStart,
            AccountResponse::DsSignInStart(view),
        ) => AccountOutcome::DsSignInStart(view),
        (
            AccountKind::ChatGptPlan,
            AccountOp::SignInPoll { id },
            AccountResponse::SiwcSignInPoll(status),
        ) => AccountOutcome::SiwcSignInPoll {
            id: id.clone(),
            status,
        },
        (
            AccountKind::DeepSeekAccount,
            AccountOp::SignInPoll { id },
            AccountResponse::DsSignInPoll(status),
        ) => AccountOutcome::DsSignInPoll {
            id: id.clone(),
            status,
        },
        (_, AccountOp::SignInCancel, AccountResponse::Ack) => AccountOutcome::SignedInCancelled,
        (AccountKind::ChatGptPlan, AccountOp::SignOut, AccountResponse::SiwcSignOut(view)) => {
            AccountOutcome::SiwcSignedOut(view)
        }
        (AccountKind::DeepSeekAccount, AccountOp::SignOut, AccountResponse::Ack) => {
            AccountOutcome::DsSignedOut
        }
        (AccountKind::DeepSeekAccount, AccountOp::Balance, AccountResponse::DsBalance(view)) => {
            AccountOutcome::DsBalance(view)
        }
        (AccountKind::DeepSeekAccount, AccountOp::Verify, AccountResponse::DsVerify(view)) => {
            AccountOutcome::DsVerify(view)
        }
        (kind, op, other) => {
            return Err(format!("账号回执形状不符（{kind:?} {op:?}）：{other:?}"));
        }
    };
    Ok(outcome)
}

impl App {
    /// 账号卡片的共享动作入口；鼠标和快捷键都在这里重新检查可用性。
    pub fn account_action(&mut self, action: account::AccountAction) {
        use account::AccountAction as A;
        let Some(Overlay::Account(st)) = self.overlays.last() else {
            return;
        };
        if !st.action_enabled(&self.account, action) {
            return;
        }
        let kind = st.kind;
        let authorize_url = st.authorize_url.clone();
        match action {
            A::Login => self.start_account_sign_in(kind),
            A::Cancel => self.cancel_account_sign_in(kind),
            A::SignOut => self.sign_out_account(kind),
            A::Refresh => self.refresh_account(kind),
            A::RefreshModels => self.spawn_account_models(kind),
            A::OpenAuthorize => {
                if let Some(url) = authorize_url {
                    self.open_account_link(url);
                }
            }
            A::CopyAuthorize => {
                if let Some(url) = authorize_url {
                    match crate::terminal::clipboard::copy_osc52(&url) {
                        Ok(()) => self.toast(
                            NoticeLevel::Info,
                            "已发送授权链接到终端剪贴板（需终端支持 OSC 52）",
                        ),
                        Err(error) => self.toast(NoticeLevel::Error, format!("复制失败：{error}")),
                    }
                }
            }
            A::Usage => {
                let url = match kind {
                    AccountKind::ChatGptPlan => {
                        self.account.siwc.as_ref().map(|s| s.usage_url.clone())
                    }
                    AccountKind::DeepSeekAccount => {
                        self.account.ds.as_ref().map(|s| s.usage_url.clone())
                    }
                };
                if let Some(url) = url {
                    self.open_account_link(url);
                }
            }
            A::Balance => self.refresh_account_balance(),
            A::Verify => self.verify_account_credential(),
            A::TopUp => {
                if let Some(status) = &self.account.ds {
                    self.open_account_link(status.top_up_url.clone());
                }
            }
            A::SelectProfile(index) => {
                self.select_account_profile(index);
            }
            A::SelectModel(index) => {
                if let Some(model) = self.account.models_for(kind).get(index) {
                    let slug = model.value.clone();
                    self.save_config_model(slug);
                }
            }
            A::Close => {
                if st.flow == Flow::Starting {
                    if let Some(st) = self.account_overlay_mut(kind) {
                        st.close_when_started = true;
                        st.notice = Some("正在等待流程 id，收到后将取消并返回".into());
                    }
                    self.redraw_requested = true;
                    return;
                }
                if st.flow.is_pending() {
                    self.cancel_account_sign_in(kind);
                }
                self.overlays.pop();
            }
        }
        self.redraw_requested = true;
    }

    /// 打开账号面板（`kind` 由设置页按**当前生效的 credential** 给出）。
    pub fn open_account(&mut self, kind: AccountKind) {
        match self.overlays.last() {
            Some(Overlay::Account(st)) if st.kind == kind => {}
            Some(Overlay::Account(_)) => {
                self.replace_overlay(Overlay::Account(AccountState::new(kind)));
            }
            _ => self
                .overlays
                .push(Overlay::Account(AccountState::new(kind))),
        }
        self.refresh_account(kind);
    }

    /// 拉一次状态（siwc 另拉 profile 列表与模型目录，dsaccount 登录后拉余额）。
    pub fn refresh_account(&mut self, kind: AccountKind) {
        self.spawn_account_status(kind);
        match kind {
            AccountKind::ChatGptPlan => {
                self.spawn_account_profiles(kind);
                self.spawn_account_models(kind);
            }
            AccountKind::DeepSeekAccount => {
                // 补齐：DeepSeek 账号模式下拉取官方平台模型目录
                self.spawn_account_models(kind);
                // 余额只在已登录时才有意义；状态还没回来时先不猜。
                if self
                    .account
                    .ds
                    .as_ref()
                    .is_some_and(|status| status.signed_in)
                {
                    self.spawn_account_balance(kind);
                }
            }
        }
    }

    /// 开工登录：`**`.sign_in.start` → 记下流程 id → 用系统浏览器打开授权页。
    pub fn start_account_sign_in(&mut self, kind: AccountKind) {
        if let Some(st) = self.account_overlay_mut(kind)
            && (st.flow.is_pending() || st.flow == Flow::Starting)
        {
            self.toast(
                NoticeLevel::Info,
                "已有一次登录在进行中（先按 c 取消）".to_string(),
            );
            return;
        }
        if let Some(st) = self.account_overlay_mut(kind) {
            st.busy = Some("发起登录");
            st.error = None;
            st.notice = None;
            st.flow = Flow::Starting;
            st.close_when_started = false;
            st.authorize_url = None;
        }
        let request = match kind {
            AccountKind::ChatGptPlan => AccountRequest::SiwcSignInStart,
            AccountKind::DeepSeekAccount => AccountRequest::DsSignInStart {
                locale: self.account_locale(),
            },
        };
        self.spawn_account(kind, AccountOp::SignInStart, request);
    }

    /// `dsaccount.sign_in.start` 的界面语言（V3 必填项）。
    ///
    /// 取配置里的 `lang`（与桌面端同一词表），未设置时用 `zh`——daemon 自己的
    /// 默认文案也是简体中文，不传空串（空串会被它当成一个未知语言）。
    fn account_locale(&self) -> String {
        self.config
            .as_ref()
            .and_then(|config| config.lang.clone())
            .filter(|lang| !lang.trim().is_empty())
            .unwrap_or_else(|| "zh".to_string())
    }

    /// 取消进行中的登录。**超时路径也走这里**（协议硬要求，见 `account::PollAction`）。
    pub fn cancel_account_sign_in(&mut self, kind: AccountKind) {
        let pending = self
            .account_overlay_mut(kind)
            .and_then(|st| st.flow.pending_id().map(str::to_string));
        let Some(id) = pending else {
            // 没有本地流程 id 时**不要**瞎发 cancel：daemon 的 power 是「取消当前
            // 尝试」，而那个尝试可能不是本终端发起的（例如桌面端刚点了登录）。
            if let Some(st) = self.account_overlay_mut(kind) {
                st.notice = Some("没有本终端发起的登录流程（按 l 发起）".into());
            }
            return;
        };
        self.spawn_account_cancel(kind, id);
    }

    pub fn sign_out_account(&mut self, kind: AccountKind) {
        if let Some(st) = self.account_overlay_mut(kind) {
            st.busy = Some("登出");
            st.error = None;
        }
        let request = match kind {
            AccountKind::ChatGptPlan => AccountRequest::SiwcSignOut { profile_id: None },
            AccountKind::DeepSeekAccount => AccountRequest::DsSignOut,
        };
        self.spawn_account(kind, AccountOp::SignOut, request);
    }

    /// 切换活动 `siwc` profile。
    ///
    /// **RingingV3 账号域没有这条写口**：`AccountRequest` 只覆盖状态 / 目录 /
    /// 登录 / 登出（`v3_bridge::handle_account` 对通用 `Select` 一律
    /// `Unavailable`），V2 服务面的 `siwc.profile.select` 已随服务面退役。
    ///
    /// 因此这里**不伪造成功**：面板键位与鼠标命中照旧保留，但必须给出可见的
    /// 失败说明——静默改本地高亮或发一条注定被拒的命令都是撒谎。
    pub fn select_account_profile(&mut self, index: usize) {
        let who = self
            .account
            .profiles
            .as_ref()
            .and_then(|profiles| profiles.profiles.get(index))
            .map(|profile| profile.label.clone())
            .unwrap_or_else(|| format!("第 {} 个账户", index + 1));
        // 与后端**同一口径**的说明：`AccountRequest::Select` 在 `v3_bridge` 里返回
        // `Unavailable("generic account manager does not exist; use provider-specific
        // SIWC/DeepSeek account operations")`——V3 只有 per-provider 的账号动作，
        // 没有通用账号管理器。所以这里给用户的动作也必须是 per-provider 的：
        // 重新走该 provider 的登录流程，而不是「切换 provider」。
        let message = format!(
            "RingingV3 没有通用账号切换（{who}）：按 Enter 重新走该 provider 的登录授权"
        );
        if let Some(st) = self.account_overlay_mut(AccountKind::ChatGptPlan) {
            st.error = Some(message.clone());
        }
        self.toast(NoticeLevel::Error, message);
        self.redraw_requested = true;
    }

    pub fn refresh_account_balance(&mut self) {
        self.spawn_account_balance(AccountKind::DeepSeekAccount);
    }

    pub fn verify_account_credential(&mut self) {
        if let Some(st) = self.account_overlay_mut(AccountKind::DeepSeekAccount) {
            st.busy = Some("校验凭据");
            st.error = None;
        }
        self.spawn_account(
            AccountKind::DeepSeekAccount,
            AccountOp::Verify,
            AccountRequest::DsVerify,
        );
    }

    /// 「管理用量」/「充值」深链：一律用后端给的 URL，客户端不自己拼。
    pub fn open_account_link(&mut self, url: String) {
        if let Err(error) = browser::open(&url) {
            self.toast(NoticeLevel::Error, error);
        }
    }

    /// 「管理用量」页点击模型：`ConfigRequest::SetDefaultModel` 即时写。
    ///
    /// 全局默认模型的唯一写口是目录写面（设置草稿不再承载端点族字段），目录里
    /// 按 model_id 反查 provider 后落默认；查不到说明目录没登记该模型，显式
    /// 提示而不是静默丢命令。
    pub fn save_config_model(&mut self, model: String) {
        let Some((provider_id, model_id)) = self
            .provider_catalog
            .selections()
            .into_iter()
            .find(|(_, model_id)| *model_id == model)
        else {
            self.toast(
                NoticeLevel::Warn,
                format!("目录里找不到模型 {model}：请先在设置页登记后再切换"),
            );
            return;
        };
        self.apply_default_model(provider_id, model_id);
        self.toast(NoticeLevel::Info, format!("正在切换默认模型为: {model}"));
        self.redraw_requested = true;
    }

    // ───────────────────────── 发送 ─────────────────────────

    /// 账号域唯一出口：`ControlRequest::Account(..)` → 按 (档, 动作) 严格映射。
    ///
    /// 没有「通用服务调用」这一层了：请求是强类型枚举，回执必须命中本动作
    /// 预期的那个变体，否则报形状错误（Fail-Closed，绝不猜）。
    fn spawn_account(&self, kind: AccountKind, op: AccountOp, request: AccountRequest) {
        self.spawn_api(move |api, tx| async move {
            let result = match api.call(ControlRequest::Account(request)).await {
                Ok(ControlResponse::Account(response)) => account_outcome(kind, &op, response),
                Ok(other) => Err(format!("账号回执形状不符：{other:?}")),
                Err(error) => Err(error),
            };
            let _ = tx.send(AppMsg::Action(ActionResult::Account(AccountResult {
                kind,
                op,
                result,
            })));
        });
    }

    fn spawn_account_status(&self, kind: AccountKind) {
        let request = match kind {
            AccountKind::ChatGptPlan => AccountRequest::SiwcStatus,
            AccountKind::DeepSeekAccount => AccountRequest::DsStatus,
        };
        self.spawn_account(kind, AccountOp::Status, request);
    }

    fn spawn_account_profiles(&self, kind: AccountKind) {
        self.spawn_account(kind, AccountOp::Profiles, AccountRequest::SiwcProfiles);
    }

    pub(super) fn spawn_account_models(&self, kind: AccountKind) {
        let request = match kind {
            AccountKind::ChatGptPlan => AccountRequest::SiwcModels,
            AccountKind::DeepSeekAccount => AccountRequest::DsModels,
        };
        self.spawn_account(kind, AccountOp::Models, request);
    }

    fn spawn_account_balance(&self, kind: AccountKind) {
        self.spawn_account(kind, AccountOp::Balance, AccountRequest::DsBalance);
    }

    fn spawn_account_cancel(&self, kind: AccountKind, id: String) {
        // 两个档的标识类型不同（协议事实）：siwc 用 `flow_id`，dsaccount 用
        // `attempt_id`，且 dsaccount 的 id 必须是**当前**尝试。
        let request = match kind {
            AccountKind::ChatGptPlan => AccountRequest::SiwcSignInCancel { flow_id: id },
            AccountKind::DeepSeekAccount => AccountRequest::DsSignInCancel { attempt_id: id },
        };
        self.spawn_account(kind, AccountOp::SignInCancel, request);
    }

    fn spawn_account_poll(&self, kind: AccountKind, id: String) {
        // dsaccount 的轮询在 daemon 侧查「本机当前尝试」，但请求仍要带
        // `attempt_id`：它是本终端的幂等凭据，回执里的 id 要与它比对才能认出
        // 「被顶掉」。
        let request = match kind {
            AccountKind::ChatGptPlan => AccountRequest::SiwcSignInPoll { flow_id: id.clone() },
            AccountKind::DeepSeekAccount => AccountRequest::DsSignInPoll { attempt_id: id.clone() },
        };
        self.spawn_account(kind, AccountOp::SignInPoll { id }, request);
    }

    // ───────────────────────── tick 轮询 ─────────────────────────

    /// 每拍 tick 调用：按纯函数判定是否该轮询/超时。
    pub(super) fn tick_account(&mut self) {
        let Some(Overlay::Account(st)) = self.overlays.last().cloned() else {
            return;
        };
        let now = account::now_ms();
        match account::next_poll(&st.flow, st.last_poll_ms, now) {
            PollAction::None => {}
            PollAction::Poll { id } => {
                if let Some(state) = self.account_overlay_mut(st.kind) {
                    state.last_poll_ms = now;
                }
                self.spawn_account_poll(st.kind, id);
            }
            PollAction::Timeout { id } => {
                // 超时也要 cancel：留一个进行中的流程会把下一次登录挡在
                // `connection_busy` 上（spec §3.1）。
                self.spawn_account_cancel(st.kind, id);
                if let Some(state) = self.account_overlay_mut(st.kind) {
                    state.flow = Flow::Failed {
                        code: "expired".into(),
                        message: "登录超时未完成（浏览器里没有完成授权）".into(),
                    };
                    state.error = Some("登录超时未完成（已自动取消本次流程）".into());
                    state.busy = None;
                }
                self.toast(NoticeLevel::Warn, "登录超时，已取消本次流程".to_string());
                self.redraw_requested = true;
            }
        }
    }

    // ───────────────────────── 结果 ─────────────────────────

    pub(super) fn handle_account_result(&mut self, result: AccountResult) {
        let AccountResult { kind, op, result } = result;
        // 轮询响应只属于它发起时的流程，不能覆盖取消/重试后的新状态。
        if let AccountOp::SignInPoll { id } = &op
            && !self
                .account_overlay_mut(kind)
                .is_some_and(|st| st.flow.pending_id() == Some(id.as_str()))
        {
            return;
        }
        // 状态/目录的后台读取可能晚于动作返回，不能清掉在途动作的忙碌标记。
        if matches!(
            op,
            AccountOp::SignInStart
                | AccountOp::SignInCancel
                | AccountOp::SignOut
                | AccountOp::Verify
        ) && let Some(st) = self.account_overlay_mut(kind)
        {
            st.busy = None;
        }
        let outcome = match result {
            Ok(outcome) => outcome,
            Err(error) => {
                if op == AccountOp::SignInStart
                    && self
                        .account_overlay_mut(kind)
                        .is_some_and(|st| st.close_when_started)
                {
                    self.overlays.pop();
                    self.toast(NoticeLevel::Error, format!("{}: {error}", kind.title()));
                    self.redraw_requested = true;
                    return;
                }
                self.account_failed(kind, error);
                return;
            }
        };
        match outcome {
            AccountOutcome::SiwcStatus(view) => self.apply_siwc_status(view),
            AccountOutcome::DsStatus(view) => self.apply_ds_status(view),
            AccountOutcome::SiwcProfiles(view) => {
                self.account.profiles = Some(view);
                self.redraw_requested = true;
            }
            AccountOutcome::SiwcModels(items) => {
                let models = items
                    .into_iter()
                    .map(|model| ModelOption {
                        value: model.slug.clone(),
                        label: format!("{} ({})", model.display_name, model.slug),
                    })
                    .collect();
                self.store_account_models(kind, models);
            }
            AccountOutcome::DsModels(items) => {
                // 平台条目只有 id 是稳定键（`raw` 是上游原样 JSON，不在这里解读）。
                let models = items
                    .into_iter()
                    .filter_map(|model| model.id)
                    .map(|id| ModelOption {
                        label: id.clone(),
                        value: id,
                    })
                    .collect();
                self.store_account_models(kind, models);
            }
            AccountOutcome::SiwcSignInStart(view) => self.apply_siwc_sign_in_start(view),
            AccountOutcome::DsSignInStart(view) => self.apply_ds_sign_in_start(view),
            AccountOutcome::SiwcSignInPoll { id, status } => {
                let Some(st) = self.account_overlay_mut(kind) else {
                    return;
                };
                let outcome = account::apply_siwc_flow(&mut st.flow, &id, &status);
                self.finish_flow(kind, outcome);
            }
            AccountOutcome::DsSignInPoll { id, status } => {
                let Some(st) = self.account_overlay_mut(kind) else {
                    return;
                };
                let outcome = account::apply_ds_flow(&mut st.flow, &id, &status);
                self.finish_flow(kind, outcome);
            }
            AccountOutcome::SignedInCancelled => {
                if let Some(st) = self.account_overlay_mut(kind) {
                    if st.flow.is_pending() || st.flow == Flow::Starting {
                        st.flow = Flow::Idle;
                    }
                    st.notice = Some("已取消本次登录".into());
                    st.error = None;
                }
                self.spawn_account_status(kind);
                self.redraw_requested = true;
            }
            AccountOutcome::SiwcSignedOut(view) => self.apply_siwc_sign_out(view),
            AccountOutcome::DsSignedOut => self.apply_ds_sign_out(),
            AccountOutcome::DsBalance(view) => {
                self.account.balance = Some(view);
                self.redraw_requested = true;
            }
            AccountOutcome::DsVerify(view) => self.apply_verify(view),
        }
        // 设置页的「账号登录」行与模型候选跟着快照走（设置页可能正压在下面）。
        self.refresh_settings_account_summary();
    }

    fn apply_siwc_status(&mut self, status: SiwcStatusView) {
        self.account.siwc = Some(status);
        self.redraw_requested = true;
    }

    fn apply_ds_status(&mut self, status: DsAccountStatusView) {
        let signed_in = status.signed_in;
        self.account.ds = Some(status);
        if signed_in {
            self.spawn_account_balance(AccountKind::DeepSeekAccount);
            if self
                .account
                .models_for(AccountKind::DeepSeekAccount)
                .is_empty()
            {
                self.spawn_account_models(AccountKind::DeepSeekAccount);
            }
        }
        self.redraw_requested = true;
    }

    /// 账号面板的模型快照。
    ///
    /// backend-v3：账号模型目录不再进设置页（provider 目录是唯一权威），
    /// 这里只喂账号面板的展示快照，档位隔离由 `AccountBook::store_models` 保证。
    fn store_account_models(&mut self, kind: AccountKind, models: Vec<ModelOption>) {
        self.account.store_models(kind, models);
        self.redraw_requested = true;
    }

    fn apply_siwc_sign_in_start(&mut self, start: SiwcSignInStartView) {
        let now = account::now_ms();
        let kind = AccountKind::ChatGptPlan;
        if let Some(st) = self.account_overlay_mut(kind) {
            st.started(start.flow_id.clone(), start.expires_at_ms, now);
            st.authorize_url = Some(start.authorize_url.clone());
        }
        self.finish_sign_in_start(kind, &start.authorize_url);
        self.redraw_requested = true;
    }

    fn apply_ds_sign_in_start(&mut self, start: DsSignInStartView) {
        let now = account::now_ms();
        let kind = AccountKind::DeepSeekAccount;
        // `expires_in` 是**秒**（siwc 是毫秒，别混）。
        let deadline = now.saturating_add(start.expires_in.saturating_mul(1_000));
        if let Some(st) = self.account_overlay_mut(kind) {
            st.started(start.attempt_id.clone(), deadline, now);
            st.authorize_url = Some(start.authorize_url.clone());
        }
        self.finish_sign_in_start(kind, &start.authorize_url);
        self.redraw_requested = true;
    }

    fn finish_sign_in_start(&mut self, kind: AccountKind, url: &str) {
        if self
            .account_overlay_mut(kind)
            .is_some_and(|st| st.close_when_started)
        {
            self.cancel_account_sign_in(kind);
            self.overlays.pop();
        } else {
            self.open_authorize_url(url);
        }
    }

    fn open_authorize_url(&mut self, url: &str) {
        match browser::open(url) {
            Ok(()) => self.toast(
                NoticeLevel::Info,
                "已在浏览器打开授权页，完成后回到终端等待".to_string(),
            ),
            Err(error) => {
                // 浏览器打不开**不**等于登录失败：daemon 的流程仍在等回调，
                // 用户可以手动复制 URL。失败必须可见（B1）。
                if let Some(st) = self.overlays.last_mut().and_then(|o| match o {
                    Overlay::Account(st) => Some(st),
                    _ => None,
                }) {
                    st.error = Some(format!("{error}（可复制授权链接手动打开：{url}）"));
                }
                self.redraw_requested = true;
            }
        }
    }

    fn finish_flow(&mut self, kind: AccountKind, outcome: FlowOutcome) {
        match outcome {
            FlowOutcome::Continue => {
                self.redraw_requested = true;
            }
            FlowOutcome::Completed { .. } => {
                let who = kind.title();
                if let Some(st) = self.account_overlay_mut(kind) {
                    st.notice = Some(format!("{who} 登录成功"));
                    st.error = None;
                }
                self.toast(NoticeLevel::Info, format!("{who} 登录成功"));
                // 登录成功后状态/目录/余额全部可能变了：整组重取。
                self.account.siwc = None;
                self.account.profiles = None;
                self.account.ds = None;
                self.refresh_account(kind);
            }
            FlowOutcome::Failed { code, message } => {
                if let Some(st) = self.account_overlay_mut(kind) {
                    st.error = Some(format!("{code}: {message}"));
                }
                self.toast(NoticeLevel::Error, format!("登录失败：{message}"));
                self.spawn_account_status(kind);
            }
            FlowOutcome::Superseded => {
                // 「被新登录顶掉」不是错误：停止轮询、不要 cancel 旧 id。
                if let Some(st) = self.account_overlay_mut(kind) {
                    st.notice = Some("本次登录已被新的登录流程取代（已停止等待）".into());
                }
                self.redraw_requested = true;
            }
        }
    }

    fn apply_siwc_sign_out(&mut self, result: SiwcSignOutView) {
        let kind = AccountKind::ChatGptPlan;
        let message = if result.revoked {
            "已登出".to_string()
        } else {
            // 远端撤销未确认：本地已清，不要吓唬用户「登出失败」。
            "已登出（远端撤销未确认，可在 ChatGPT 设置里断开）".to_string()
        };
        if let Some(st) = self.account_overlay_mut(kind) {
            st.notice = Some(message.clone());
        }
        self.toast(NoticeLevel::Info, message);
        self.clear_account_snapshots(kind);
    }

    fn apply_ds_sign_out(&mut self) {
        let kind = AccountKind::DeepSeekAccount;
        if let Some(st) = self.account_overlay_mut(kind) {
            st.notice = Some("已登出".into());
        }
        self.toast(NoticeLevel::Info, "DeepSeek 账号已登出".to_string());
        self.clear_account_snapshots(kind);
    }

    /// 登出后快照全部作废（包括另一档的 profile 表：它属于同一个服务身份），
    /// 然后整组重取本档状态。
    fn clear_account_snapshots(&mut self, kind: AccountKind) {
        self.account.siwc = None;
        self.account.profiles = None;
        self.account.ds = None;
        self.account.balance = None;
        self.refresh_account(kind);
    }

    fn apply_verify(&mut self, verify: DsVerifyView) {
        if verify.valid {
            if let Some(st) = self.account_overlay_mut(AccountKind::DeepSeekAccount) {
                st.notice = Some("凭据有效".into());
                st.error = None;
            }
            self.redraw_requested = true;
            return;
        }
        let reason = verify.reason.unwrap_or_else(|| "凭据无效".into());
        if let Some(st) = self.account_overlay_mut(AccountKind::DeepSeekAccount) {
            st.error = Some(reason.clone());
        }
        self.toast(
            NoticeLevel::Error,
            if verify.cleared {
                format!("{reason}（本地凭据已清除，请重新登录）")
            } else {
                reason
            },
        );
        self.account.ds = None;
        self.account.balance = None;
        self.spawn_account_status(AccountKind::DeepSeekAccount);
        self.redraw_requested = true;
    }

    /// 调用失败落地。
    ///
    /// 「被顶掉」**不**走这里：它是结构化判据（`SiwcSignInStatusView.error` 的
    /// `code` / `requires_reauth`），在 `account::apply_siwc_flow` 里判定。这里的
    /// 错误是传输/权限层的（`ApiCtx::call` 只给文本），因此照原样可见地报出来，
    /// 并保留流程（终态只由回执决定，不由一次失败的网络读决定）。
    fn account_failed(&mut self, kind: AccountKind, error: String) {
        // 轮询每秒一拍：同一条错误不该每拍弹一次 toast（把用户的提示栏刷成瀑布）。
        let repeated = self
            .account_overlay_mut(kind)
            .and_then(|st| st.error.clone())
            .is_some_and(|previous| previous == error);
        if let Some(st) = self.account_overlay_mut(kind) {
            st.error = Some(error.clone());
            // 「开工」失败没有 id 可轮询：退回 Idle，用户按 l 可重试。
            if st.flow == Flow::Starting {
                st.flow = Flow::Idle;
            }
        }
        if !repeated {
            self.toast(NoticeLevel::Error, format!("{}: {error}", kind.title()));
        }
        self.redraw_requested = true;
    }

    /// 账号卡片自由滚动（滚轮/PgUp/PgDn；焦点跟随由绘制层收口）。
    pub fn account_scroll(&mut self, up: bool, lines: usize) {
        if let Some(Overlay::Account(st)) = self.overlays.last_mut() {
            st.scroll = if up {
                st.scroll.saturating_sub(lines)
            } else {
                st.scroll.saturating_add(lines)
            };
            self.redraw_requested = true;
        }
    }

    fn account_overlay_mut(&mut self, kind: AccountKind) -> Option<&mut AccountState> {
        match self.overlays.last_mut() {
            Some(Overlay::Account(st)) if st.kind == kind => Some(st),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use account::AccountAction as A;

    #[tokio::test]
    async fn account_close_during_start_cancels_after_id_without_opening_browser() {
        for kind in [AccountKind::ChatGptPlan, AccountKind::DeepSeekAccount] {
            let (mut app, _rx) = App::new_for_test();
            let mut state = AccountState::new(kind);
            state.flow = Flow::Starting;
            app.overlays.push(Overlay::Account(state));
            app.account_action(A::Close);
            assert!(
                matches!(app.overlays.last(), Some(Overlay::Account(st)) if st.close_when_started)
            );
            match kind {
                AccountKind::ChatGptPlan => {
                    app.apply_siwc_sign_in_start(SiwcSignInStartView {
                        flow_id: "mine".into(),
                        authorize_url: "https://example.com/auth".into(),
                        redirect_uri: "http://127.0.0.1:1234/callback".into(),
                        expires_at_ms: u64::MAX,
                        usage_url: "https://example.com/usage".into(),
                    });
                }
                AccountKind::DeepSeekAccount => {
                    app.apply_ds_sign_in_start(DsSignInStartView {
                        attempt_id: "mine".into(),
                        authorize_url: "https://example.com/auth".into(),
                        redirect_uri: "http://127.0.0.1:1234/callback".into(),
                        expires_in: 60,
                    });
                }
            };
            assert!(app.overlays.is_empty());
            assert!(
                !app.toasts
                    .iter()
                    .any(|toast| toast.text.contains("已在浏览器"))
            );
        }
    }

    #[test]
    fn account_actions_reject_stale_or_disabled_targets() {
        let (mut app, _rx) = App::new_for_test();
        let mut state = AccountState::new(AccountKind::ChatGptPlan);
        state.flow = Flow::Starting;
        app.overlays.push(Overlay::Account(state));
        // 不需 runtime；若禁用动作漏过判据，就会尝试 spawn 并 panic。
        for action in [A::Login, A::Cancel, A::SignOut, A::SelectProfile(999)] {
            app.account_action(action);
        }
        assert!(
            matches!(app.overlays.last(), Some(Overlay::Account(st)) if st.flow == Flow::Starting)
        );
        app.overlays.clear();
        app.account_action(A::Login);
        assert!(app.overlays.is_empty());
    }

    #[test]
    fn account_background_responses_do_not_clear_busy_or_finish_a_new_flow() {
        let (mut app, _rx) = App::new_for_test();
        let kind = AccountKind::ChatGptPlan;
        let mut state = AccountState::new(kind);
        state.flow = Flow::Starting;
        state.busy = Some("发起登录");
        app.overlays.push(Overlay::Account(state));
        app.handle_account_result(AccountResult {
            kind,
            op: AccountOp::Profiles,
            result: Ok(AccountOutcome::SiwcProfiles(SiwcProfilesView {
                active: None,
                profiles: Vec::new(),
                pending: Vec::new(),
            })),
        });
        assert!(
            matches!(app.overlays.last(), Some(Overlay::Account(st)) if st.busy == Some("发起登录"))
        );
        app.handle_account_result(AccountResult {
            kind,
            op: AccountOp::SignInPoll { id: "old".into() },
            result: Ok(AccountOutcome::SiwcSignInPoll {
                id: "old".into(),
                status: SiwcSignInStatusView {
                    flow_id: "old".into(),
                    state: crate::protocol::SiwcFlowState::Completed,
                    expires_at_ms: None,
                    profile_id: Some("old-profile".into()),
                    error: None,
                },
            }),
        });
        assert!(
            matches!(app.overlays.last(), Some(Overlay::Account(st)) if st.flow == Flow::Starting)
        );
    }

    #[test]
    fn account_close_during_start_failure_returns_to_previous_page() {
        let (mut app, _rx) = App::new_for_test();
        let kind = AccountKind::ChatGptPlan;
        let mut state = AccountState::new(kind);
        state.flow = Flow::Starting;
        app.overlays.push(Overlay::Settings(Default::default()));
        app.overlays.push(Overlay::Account(state));
        app.account_action(A::Close);
        app.handle_account_result(AccountResult {
            kind,
            op: AccountOp::SignInStart,
            result: Err("connection failed".into()),
        });
        assert!(matches!(app.overlays.as_slice(), [Overlay::Settings(_)]));
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.text.contains("connection failed"))
        );
    }
}
