//! SIWC / DeepSeek 账号服务面（强类型直连）。
//!
//! v4.12 P6-1：原账号方法分发表以
//! `(&str, Value)` 做字符串路由，`v3_bridge` 还要先 `json!({...})` 再
//! `serde_json::from_value` 二次解码。这里把每条方法收口成
//! `QaqhService` 上的**强类型方法**：入参是 Rust 类型，出参是 `qaqh-siwc`
//! / `qaqh-dsaccount` 已经定义好的服务 DTO，零字符串方法表。
//!
//! 语义红线（与旧 `dispatch_account` 逐行对齐，勿"顺手简化"）：
//! - `ds_login_poll` 在 `SignedIn` 首次观测时触发
//!   [`QaqhService::sync_dsaccount_catalog_best_effort`]（远端目录 → providers）；
//! - `ds_models` 每次成功取回目录后触发
//!   [`QaqhService::reconcile_dsaccount_catalog`]；
//! - 两处副作用都**只记日志不阻断**返回值（原实现的 best-effort 口径）。
//!
//! `qaqh-siwc` / `qaqh-dsaccount` 的 manager 仍以 `serde_json::Value` 暴露
//! 状态（那是它们自己的边界，不在本切片改造范围）；本模块在**边界处**一次
//! 解码成强类型 DTO，之后一路类型化。

// DTO 真源就在这两个 crate（本模块只做 `&str` → 强类型路由与边界解码）；
// 逐字再导出，让 `v3_bridge` 只依赖一道门面而不必重复声明同样 18 个类型。
pub use qaqh_dsaccount::service::*;
pub use qaqh_siwc::service::*;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::error::{QaqhError, QaqhResult};

use super::QaqhService;

/// 已对账过的 DeepSeek 登录 attempt（进程级去重）。
///
/// 轮询 `dsaccount.sign_in.status` 是高频操作；只在状态首次翻到
/// `SignedIn` 时拉一次远端目录，避免每轮都打网络。
static RECONCILED_DS_ATTEMPT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

fn mark_ds_attempt_reconciled(attempt_id: Option<&str>) -> bool {
    let key = attempt_id.unwrap_or_default();
    let mut guard = RECONCILED_DS_ATTEMPT
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if guard.as_deref() == Some(key) {
        return false;
    }
    *guard = Some(key.to_string());
    true
}

/// manager 的 `Value` 边界 → 服务 DTO。解码失败即错误（Fail-Closed），
/// 绝不退化成"字段缺失就置空"。
fn account_dto<T: DeserializeOwned>(value: Value) -> QaqhResult<T> {
    serde_json::from_value(value)
        .map_err(|error| QaqhError::message(format!("invalid account DTO: {error}")))
}

impl QaqhService {
    // ── Sign in with ChatGPT ────────────────────────────────────────────────

    /// `siwc.status`。
    pub fn siwc_status(&self) -> QaqhResult<SiwcStatusResult> {
        account_dto(self.siwc()?.status())
    }

    /// `siwc.profiles`。
    pub fn siwc_profiles(&self) -> QaqhResult<SiwcProfilesResult> {
        account_dto(self.siwc()?.profiles())
    }

    /// `siwc.models`；`profile_id` 缺省 = 活动 profile。
    pub fn siwc_models(&self, profile_id: Option<&str>) -> QaqhResult<Vec<SiwcModel>> {
        let models = self
            .siwc()?
            .list_models(profile_id)
            .map_err(|error| QaqhError::message(error))?;
        Ok(models
            .into_iter()
            .map(|model| SiwcModel {
                slug: model.slug,
                display_name: model.display_name,
            })
            .collect())
    }

    /// `siwc.sign_in.start`（浏览器授权 URL 交宿主打开）。
    ///
    /// 入参就是线缆上的四个字段（`qaqh_siwc::SignInOptions` 在 crate 内构造）：
    /// `new_profile` 与 `reconsent` 的缺省折叠（`unwrap_or(false)`）是服务面
    /// 既有口径，不随搬迁改变。
    pub fn siwc_login_start(
        &self,
        profile_id: Option<String>,
        new_profile: bool,
        label: Option<String>,
        reconsent: bool,
    ) -> QaqhResult<SiwcSignInStartResult> {
        let start = self
            .siwc()?
            .begin_sign_in(qaqh_siwc::SignInOptions {
                profile_id,
                new_profile,
                label,
                reconsent,
            })
            .map_err(|error| QaqhError::message(error))?;
        Ok(SiwcSignInStartResult {
            flow_id: start.flow_id,
            authorize_url: start.authorize_url,
            redirect_uri: start.redirect_uri,
            expires_at_ms: start.expires_at_ms,
            usage_url: qaqh_siwc::SiwcManager::usage_url().to_string(),
        })
    }

    /// `siwc.sign_in.status`（轮询）。
    pub fn siwc_login_poll(&self, flow_id: &str) -> QaqhResult<SiwcSignInStatusResult> {
        account_dto(
            self.siwc()?
                .sign_in_status(flow_id)
                .map_err(|error| QaqhError::message(error))?,
        )
    }

    /// `siwc.sign_in.cancel`。
    pub fn siwc_login_cancel(&self, flow_id: &str) -> QaqhResult<()> {
        self.siwc()?
            .cancel_sign_in(flow_id)
            .map_err(|error| QaqhError::message(error))
    }

    /// `siwc.profile.select`。
    pub fn siwc_profile_select(&self, profile_id: &str) -> QaqhResult<SiwcStatusResult> {
        account_dto(
            self.siwc()?
                .select_profile(profile_id)
                .map_err(|error| QaqhError::message(error))?,
        )
    }

    /// `siwc.sign_out`；`profile_id` 缺省 = 活动 profile。
    pub fn siwc_logout(&self, profile_id: Option<&str>) -> QaqhResult<SiwcSignOutResult> {
        account_dto(
            self.siwc()?
                .sign_out(profile_id)
                .map_err(|error| QaqhError::message(error))?,
        )
    }

    // ── DeepSeek 账号 ──────────────────────────────────────────────────────

    /// `dsaccount.status`。
    ///
    /// crate 的原始状态是 snake_case；服务面历来把它归一成 camelCase DTO，
    /// 这里逐字段搬运，键名与归一化口径都不变。
    pub fn ds_status(&self) -> QaqhResult<DsAccountStatusResult> {
        let raw = self.dsaccount()?.status();
        let field = |name: &str| raw.get(name).cloned().unwrap_or(Value::Null);
        let flow: DsAccountSignInStatusResult = account_dto(field("flow"))?;
        Ok(DsAccountStatusResult {
            signed_in: account_dto(field("signed_in"))?,
            account: account_dto(field("account"))?,
            storage_error: account_dto(field("storage_error"))?,
            inference_origin: account_dto(field("inference_origin"))?,
            usage_url: qaqh_dsaccount::protocol::USAGE_URL.to_string(),
            top_up_url: qaqh_dsaccount::protocol::TOP_UP_URL.to_string(),
            flow: DsAccountStatusFlow {
                attempt_id: flow.attempt_id,
                state: flow.state,
                authorize_url: flow.authorize_url,
                expires_at_ms: flow.expires_at_ms,
                error: flow.error,
            },
            revoke: account_dto(field("revoke"))?,
        })
    }

    /// `dsaccount.balance`。
    pub fn ds_balance(&self) -> QaqhResult<DsAccountBalanceResult> {
        let summary = self
            .dsaccount()?
            .balance()
            .map_err(|error| QaqhError::message(error.message()))?;
        let wallet = |wallets: &[qaqh_dsaccount::Wallet]| {
            wallets
                .iter()
                .map(|wallet| DsAccountWallet {
                    currency: wallet.currency.clone(),
                    balance: wallet.balance.clone(),
                    token_estimation: wallet.token_estimation.clone(),
                })
                .collect()
        };
        Ok(DsAccountBalanceResult {
            recharge: wallet(&summary.normal_wallets),
            bonus: wallet(&summary.bonus_wallets),
            total_cost: summary
                .total_costs
                .iter()
                .map(|cost| DsAccountTotalCost {
                    currency: cost.currency.clone(),
                    amount: cost.amount.clone(),
                })
                .collect(),
            has_usable_balance: summary.has_usable_balance(),
        })
    }

    /// `dsaccount.bonuses`。
    pub fn ds_bonuses(&self) -> QaqhResult<Vec<DsAccountBonus>> {
        let bonuses = self
            .dsaccount()?
            .bonuses()
            .map_err(|error| QaqhError::message(error.message()))?;
        Ok(bonuses
            .into_iter()
            .map(|bonus| DsAccountBonus {
                order_id: bonus.order_id,
                campaign: bonus.campaign,
                amount: bonus.amount,
                currency: bonus.currency,
                granted_at: bonus.granted_at,
                expires_at: bonus.expires_at,
                message: bonus.msg,
            })
            .collect())
    }

    /// `dsaccount.sign_in.start`；`port` 缺省 = crate 的默认回环端口。
    pub fn ds_login_start(
        &self,
        locale: Option<&str>,
        port: Option<u64>,
    ) -> QaqhResult<DsAccountSignInStartResult> {
        let locale = qaqh_dsaccount::Locale::from_ui_language(locale.unwrap_or("zh"));
        let port = port
            .map(|port| u16::try_from(port).unwrap_or(0))
            .unwrap_or(qaqh_dsaccount::protocol::DEFAULT_CALLBACK_PORT);
        let start = self
            .dsaccount()?
            .sign_in_start(locale, qaqh_dsaccount::auth::LOGIN_SOURCE_DESKTOP, port)
            .map_err(|error| QaqhError::message(error.message()))?;
        Ok(DsAccountSignInStartResult {
            attempt_id: start.attempt_id,
            authorize_url: start.authorize_url,
            redirect_uri: start.redirect_uri,
            expires_in: start.expires_in,
        })
    }

    /// `dsaccount.sign_in.status`（轮询）。
    ///
    /// 首次观测到 `SignedIn` 时补一次远端目录同步——这条副作用是旧实现的
    /// 语义，删了前端就再也拉不到账号模型目录。
    pub async fn ds_login_poll(&self) -> QaqhResult<DsAccountSignInStatusResult> {
        let flow: DsAccountSignInStatusResult = account_dto(self.dsaccount()?.sign_in_status())?;
        if matches!(flow.state, DsAccountFlowState::SignedIn)
            && mark_ds_attempt_reconciled(flow.attempt_id.as_deref())
        {
            self.sync_dsaccount_catalog_best_effort().await;
        }
        Ok(flow)
    }

    /// `dsaccount.sign_in.cancel`。
    pub fn ds_login_cancel(&self, attempt_id: &str) -> QaqhResult<()> {
        self.dsaccount()?
            .sign_in_cancel(attempt_id)
            .map_err(|error| QaqhError::message(error.message()))
    }

    /// `dsaccount.sign_out`。
    pub fn ds_logout(&self) -> QaqhResult<()> {
        self.dsaccount()?
            .sign_out()
            .map_err(|error| QaqhError::message(error.message()))
    }

    /// `dsaccount.bonus.ack`。
    pub fn ds_bonus_ack(&self, order_id: &str) -> QaqhResult<()> {
        self.dsaccount()?
            .ack_bonus(order_id)
            .map_err(|error| QaqhError::message(error.message()))
    }

    /// `dsaccount.models`；成功取回后把目录原子收敛进 `providers.toml`。
    /// 远端 HTTP 请求 + 本地凭据读写跑在阻塞线程池，避免在 Tokio worker
    /// 内触发 `block_in_place` / `current_thread` 饥饿。
    pub async fn ds_models(&self) -> QaqhResult<Vec<DsAccountModel>> {
        let manager = self.dsaccount()?.clone();
        let origin = manager.config().inference_origin.clone();
        let catalog = tokio::task::spawn_blocking(move || manager.models())
            .await
            .map_err(|error| QaqhError::message(format!("dsaccount.models task: {error}")))?
            .map_err(|error| QaqhError::message(error.message()))?;
        let data = catalog
            .get("data")
            .cloned()
            .unwrap_or_else(|| Value::Array(Vec::new()));
        let models: Vec<DsAccountModel> = account_dto(data)?;
        self.reconcile_dsaccount_catalog(&origin, &models).await;
        Ok(models)
    }

    /// `dsaccount.verify`。
    pub fn ds_verify(&self) -> QaqhResult<DsAccountVerifyResult> {
        account_dto(self.dsaccount()?.verify())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, OnceLock};
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use crate::service::QaqhService;

    async fn isolated_ds_service(
        data_dir: &std::path::Path,
        manager: qaqh_dsaccount::DsAccountManager,
    ) -> QaqhService {
        let owners = Arc::new(
            qaqh_session::owner::OwnerDirectory::open(data_dir.join("qaqh.db"))
                .expect("open owners db"),
        );
        let service = QaqhService {
            roots: Arc::new(OnceLock::new()),
            shells: Arc::new(crate::shell::ShellRegistry::new()),
            hub: OnceLock::new(),
            owners: Arc::clone(&owners),
            siwc: OnceLock::new(),
            dsaccount: OnceLock::new(),
        };
        let tool_hosts = crate::tool_hosts::SessionToolHosts::from_service(&service);
        let trusted_folders = Arc::new(qaqh_workspace::TrustedFolderStore::load_default());
        let directory = Arc::new(crate::actors::RootDirectory::new(
            owners,
            Arc::new(qaqh_agent_runtime::ExecSessionManager::new()),
            trusted_folders,
            tool_hosts,
        ));
        let _ = service.roots.set(directory);
        service
            .dsaccount
            .set(manager)
            .unwrap_or_else(|_| panic!("fresh OnceLock"));
        service
    }

    async fn spawn_in_process_models_server() -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("bind local models server");
        let port = listener.local_addr().expect("local addr").port();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let body = r#"{"data":[{"id":"deepseek-flash","metadata":{"name":"DeepSeek Flash","context_window":131072,"max_output_tokens":32768}}]}"#;
                let reply = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(reply.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    /// 反证：若 `ds_models` 或 `sync_dsaccount_catalog_best_effort` 直接在 Tokio
    /// worker 上同步调用 `manager.models()`（内部 `block_in_place` / `thread::spawn().join()`），
    /// 在 `current_thread` runtime 下会把唯一的 runtime 线程同步堵死，导致同 runtime
    /// 上的本地服务器（及其他异步任务）永远无法被轮询而超时死锁。
    #[tokio::test(flavor = "current_thread")]
    async fn ds_models_and_sync_do_not_block_current_thread_runtime() {
        let _env_guard = crate::test_env::ENV_LOCK.lock().await;
        let tmp = tempfile::tempdir().expect("tempdir");
        let prev_data_dir = std::env::var_os("QAQH_DATA_DIR");
        let prev_home = std::env::var_os("HOME");
        // SAFETY: 持有进程级 `ENV_LOCK`。
        #[allow(unsafe_code)]
        unsafe {
            std::env::set_var("QAQH_DATA_DIR", tmp.path().join(".qaqh"));
            std::env::set_var("HOME", tmp.path());
        }

        let (origin, server_task) = spawn_in_process_models_server().await;
        let store = qaqh_dsaccount::AccountStore::new(tmp.path().join("ds-account.json"));
        let account = qaqh_dsaccount::StoredAccount::new(
            "u-test",
            "Test User",
            Some("deepseek".into()),
            Some("CNY".into()),
            origin.clone(),
            "test-token",
        )
        .expect("stored account");
        store.save(&account).expect("save stored account");

        let config = qaqh_dsaccount::DsClientConfig {
            platform_origin: origin.clone(),
            inference_origin: origin.clone(),
            ..qaqh_dsaccount::DsClientConfig::default()
        };
        let manager = qaqh_dsaccount::DsAccountManager::new(store, config);
        let service = isolated_ds_service(tmp.path(), manager).await;

        let models = tokio::time::timeout(Duration::from_secs(3), service.ds_models())
            .await
            .expect("ds_models must not starve current_thread runtime")
            .expect("ds_models succeeds");
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "deepseek-flash");

        // 同样验证 `ds_login_poll` 触发的 `sync_dsaccount_catalog_best_effort` 不阻塞单线程 runtime。
        tokio::time::timeout(
            Duration::from_secs(3),
            service.sync_dsaccount_catalog_best_effort(),
        )
        .await
        .expect("sync_dsaccount_catalog_best_effort must not starve current_thread runtime");

        server_task.abort();
        // SAFETY: 仍持有进程级 `ENV_LOCK`，恢复环境变量。
        #[allow(unsafe_code)]
        unsafe {
            match prev_data_dir {
                Some(v) => std::env::set_var("QAQH_DATA_DIR", v),
                None => std::env::remove_var("QAQH_DATA_DIR"),
            }
            match prev_home {
                Some(v) => std::env::set_var("HOME", v),
                None => std::env::remove_var("HOME"),
            }
        }
    }
}
