//! 设置面板动作与配置读写（自 app/mod.rs 拆分，行为不变）。
//!
//! ## 三个写口（RingingV3 强类型面）
//!
//! - **应用设置**：草稿 [`ConfigPatch`] 序列化成 JSON 文本 →
//!   `ConfigRequest::PatchFull`（只发脏字段）。回读走 `ConfigRequest::LoadFull`
//!   → `ConfigResponse::FullDocument{raw}` → [`ConfigDto`]；解析失败**必须可见**
//!   （草稿保留，用户不会以为已经存进去了）。
//! - **模型目录**（provider/模型/默认模型）：`ConfigRequest::{UpsertProvider,
//!   UpsertProviderModel,DeleteProvider,DeleteProviderModel,SetDefaultModel}`，
//!   `expected_revision` 取 `provider_catalog()` 快照的修订号（CAS）。
//! - **TUI 本地项**（渲染模式等）：`local_config`，永不进后端写请求。

use crate::protocol::{ConfigPatch, JsonText};

use super::*;

impl App {
    pub(crate) fn load_local_settings(&mut self) {
        match crate::local_config::Store::discover() {
            Ok(store) => {
                match store.load() {
                    Ok(config) => self.local_config = config,
                    Err(error) => self.toast(
                        NoticeLevel::Error,
                        format!("本地配置 {}: {error}", store.path().display()),
                    ),
                }
                self.local_store = Some(store);
            }
            Err(error) => self.toast(NoticeLevel::Error, error),
        }
    }

    /// 设置页鼠标点击一行：先聚焦，再执行与 Enter 相同的语义。
    pub fn mouse_settings_row(&mut self, index: usize) {
        let Some(Overlay::Settings(mut st)) = self.overlays.last().cloned() else {
            return;
        };
        st.focus = index.min(settings::ROWS.len().saturating_sub(1));
        st.editing = None;
        let row = st.row();
        match row.kind {
            settings::FieldKind::Text
            | settings::FieldKind::Secret
            | settings::FieldKind::Number
            | settings::FieldKind::Float => {
                st.editing = st.start_edit(self.config.as_ref());
            }
            settings::FieldKind::Enum | settings::FieldKind::Toggle => {
                // 与键盘路径共用同一入口：换档后该重取的东西必须一起重取。
                self.settings_cycle(&mut st, 1);
            }
            settings::FieldKind::Port => {
                // 先提交设置状态，再导航；否则会覆盖刚压栈的账号卡片。
                self.replace_overlay(Overlay::Settings(st.clone()));
                self.settings_port_activate(&mut st);
                return;
            }
        }
        self.replace_overlay(Overlay::Settings(st));
    }

    /// 设置页字段循环的**唯一入口**（键盘 ←→/Enter 与鼠标共用）。
    ///
    /// 除了 `cycle` 本身，它还负责一件「跨档副作用」：凭据来源换档后，账号面
    /// 状态与模型目录必须重取（品牌口径：切账户后必须重取模型目录；换档同理）。
    /// 散落在各按键分支里就一定会漏一条路径。
    pub(super) fn settings_cycle(&mut self, st: &mut SettingsState, delta: i32) {
        let before = st.effective_credential();
        if let Err(error) = st.cycle(self.config.as_ref(), delta) {
            self.toast(NoticeLevel::Error, error);
            return;
        }
        let after = st.effective_credential();
        if before == after {
            return;
        }
        if let Some(kind) = account::AccountKind::from_credential(&after) {
            self.refresh_account(kind);
        }
        self.refresh_settings_account_summary();
    }

    /// 把账号快照写回设置页的「账号登录」行与模型候选（没有设置页时什么都不做）。
    pub(super) fn refresh_settings_account_summary(&mut self) {
        let credential = self
            .overlays
            .iter()
            .rev()
            .find_map(|overlay| match overlay {
                Overlay::Settings(st) => Some(st.effective_credential()),
                _ => None,
            });
        let Some(credential) = credential else {
            return;
        };
        let kind = account::AccountKind::from_credential(&credential);
        let summary = kind
            .map(|kind| self.account.summary(kind))
            .unwrap_or_default();
        for overlay in self.overlays.iter_mut() {
            if let Overlay::Settings(st) = overlay {
                st.account_summary = summary.clone();
            }
        }
    }

    /// 配置落地（`ConfigRequest::LoadFull` 回执）后的补课：设置页先打开、
    /// 配置后到的那条路径。
    ///
    /// 只在这两个面板之一开着时才去取账号状态——否则每次配置刷新都顺手打三个
    /// 网络请求，而用户根本没在看账号。
    pub(super) fn after_config_loaded(&mut self) {
        self.refresh_settings_account_summary();
        let credential = self
            .effective_credential();
        let Some(kind) = account::AccountKind::from_credential(&credential) else {
            return;
        };
        let watching = matches!(
            self.overlays.last(),
            Some(Overlay::Settings(_)) | Some(Overlay::Account(_))
        );
        if !watching {
            return;
        }
        let missing = match kind {
            account::AccountKind::ChatGptPlan => self.account.siwc.is_none(),
            account::AccountKind::DeepSeekAccount => self.account.ds.is_none(),
        };
        if missing {
            self.refresh_account(kind);
        } else if self.account.models_for(kind).is_empty() {
            self.spawn_account_models(kind);
        }
    }

    pub fn fetch_config(&mut self) {
        self.spawn_api(move |api, tx| async move {
            let result = load_config_dto(&api).await;
            let _ = tx.send(AppMsg::Action(ActionResult::ConfigLoaded(result)));
        });
    }

    /// provider 目录快照：`session.create` 强制 `model_selection`（backend-v3），
    /// 目录是它的唯一权威来源。Ready / 创建失败时刷新。
    pub fn fetch_provider_catalog(&mut self) {
        if self.runtime.client_opt().is_none() {
            return;
        }
        self.spawn_api(move |api, tx| async move {
            let result = api.provider_catalog().await;
            let _ = tx.send(AppMsg::Action(ActionResult::ProviderCatalog(result)));
        });
    }

    /// 新会话的 `model_selection`（backend-v3 强制项）。
    ///
    /// 来源优先级（对齐 electron `model-config.ts`：先目录默认，再回退）：
    /// 1. `QAQH_MODEL_SELECTION=provider/model` 环境变量（显式覆盖）；
    /// 2. 目录的 `default_model_selection`（设置页「默认模型」写入）；
    /// 3. 目录里第一个（字典序）启用模型。
    ///
    /// 目录为空（全新 daemon 未配置任何 provider）时返回 `None`：daemon 会以
    /// 「请选择服务商和模型」拒绝创建，调用方据此提示去设置页配置。
    pub fn default_model_selection(&self) -> Option<crate::protocol::ModelSelection> {
        if let Ok(raw) = std::env::var("QAQH_MODEL_SELECTION") {
            let raw = raw.trim();
            if let Some((provider_id, model_id)) = raw.split_once('/')
                && !provider_id.is_empty() && !model_id.is_empty() {
                    return Some(crate::protocol::ModelSelection {
                        provider_id: provider_id.to_owned(),
                        model_id: model_id.to_owned(),
                        options: Default::default(),
                    });
                }
            log::warn!("QAQH_MODEL_SELECTION 格式应为 provider/model，收到 {raw:?}（忽略）");
        }
        if let Some(selection) = self.provider_catalog.default_model_selection.clone() {
            return Some(selection);
        }
        let (provider_id, model_id) = self.provider_catalog.first_enabled_selection()?;
        Some(crate::protocol::ModelSelection {
            provider_id,
            model_id,
            options: Default::default(),
        })
    }

    /// 上下文窗口分母：provider 目录里当前生效模型的 `context_window`
    /// （daemon `UpsertProviderModel` 的同源定义；缺省 383k 由后端兜）。
    ///
    /// v2 conversation 投影上的 `context_limit` 已随后端 Info 面板一起删除；
    /// `ConfigDto.context_length` 也在 lts 端点族清理中退役——目录一个 daemon
    /// 一份，不在 `SessionState` 上留 per-session 副本（副本会引出「忘了刷某
    /// 个会话」这类不一致）。
    pub fn context_limit(&self) -> Option<u32> {
        self.effective_selection()
            .and_then(|(provider_id, model_id)| {
                self.provider_catalog
                    .providers
                    .get(&provider_id)?
                    .models
                    .get(&model_id)
                    .map(|model| model.context_window)
            })
            .filter(|limit| *limit > 0)
    }

    /// 当前生效的模型选择：目录默认优先，缺省回退首个启用模型。
    fn effective_selection(&self) -> Option<(String, String)> {
        self.provider_catalog
            .default_selection()
            .or_else(|| self.provider_catalog.first_enabled_selection())
    }

    /// 当前生效的凭据来源（App 级）：provider 目录权威（v3 起 ConfigDto
    /// 不再承载端点族字段）。取默认/首个启用 provider 的 credential；
    /// 目录空折叠为 `api_key`。
    pub fn effective_credential(&self) -> String {
        self.effective_selection()
            .and_then(|(provider_id, _)| {
                self.provider_catalog
                    .providers
                    .get(&provider_id)
                    .map(|entry| entry.credential.clone())
            })
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "api_key".to_string())
    }

    /// 设置保存：把设置页草稿作为 Merge Patch 发送（只发脏字段）。
    pub(super) fn save_settings(&mut self, st: &mut SettingsState) {
        if self.settings_saving {
            return;
        }
        if !st.has_changes() {
            self.toast(NoticeLevel::Info, "设置无改动");
            return;
        }
        if let Err(e) = st.draft.validate() {
            self.toast(NoticeLevel::Error, format!("校验失败：{e}"));
            return;
        }
        if let Some(on) = st.performance_draft {
            let local = crate::local_config::LocalConfig {
                performance_mode: on,
            };
            let result = self
                .local_store
                .as_ref()
                .ok_or_else(|| "TUI 本地配置目录不可用".to_string())
                .and_then(|store| store.save(local));
            if let Err(error) = result {
                self.toast(NoticeLevel::Error, format!("本地配置保存失败：{error}"));
                return;
            }
            self.local_config = local;
            st.local_loaded = local;
            st.performance_draft = None;
            // 即时停止在途缓动，保持正文与命中位置一致。
            for session in self.sessions.values_mut() {
                session.scroll.tween = None;
            }
            self.redraw_requested = true;
            self.toast(NoticeLevel::Info, "TUI 本地设置已保存（仅本地文件）");
        }
        // 本地-only 保存到此结束：不 spawn API，不发 PatchFull，不回读配置。
        if st.draft.is_empty() {
            return;
        }
        // 草稿 → 补丁 JSON 文本。序列化失败是**代码错误**（ConfigPatch 全是
        // Option 标量/嵌套结构），但也不能吞：回滚 saving 标记并可见报错。
        let patch = match serde_json::to_string(&st.draft) {
            Ok(patch) => patch,
            Err(error) => {
                self.toast(NoticeLevel::Error, format!("设置序列化失败：{error}"));
                return;
            }
        };
        self.settings_saving = true;
        self.spawn_api(move |api, tx| async move {
            let result = patch_full(&api, JsonText::new(patch), "设置").await;
            let _ = tx.send(AppMsg::Action(ActionResult::ConfigWrite {
                label: "设置",
                result,
            }));
        });
    }

    /// 端口字段回车：即时走各自的单写口（不进草稿）。
    ///
    /// 目录分区（模型/默认模型/新增/删除）在这里发 `ConfigRequest` 目录命令——
    /// `expected_revision` CAS 由 `catalog_write` 用 `provider_catalog()` 快照的
    /// 修订号统一携带。
    pub(super) fn settings_port_activate(&mut self, st: &mut SettingsState) {
        match st.row().id {
            settings::FieldId::PermissionLevel => {
                self.toast(NoticeLevel::Info, "聚焦权限级别后按 1-4 即时生效");
            }
            settings::FieldId::Account => {
                // 入口对两档账号额度有意义；api_key 档没有登录这件事，说明白。
                match account::AccountKind::from_credential(
                    &st.effective_credential(),
                ) {
                    Some(kind) => self.open_account(kind),
                    None => self.toast(
                        NoticeLevel::Info,
                        "当前凭据来源是 api_key（BYOK），无需登录".to_string(),
                    ),
                }
            }
            settings::FieldId::DefaultModel => {
                // 回退链与展示一致：循环状态 → 目录当前默认 → 首个启用模型。
                // 未按过 ←→ 的 Enter 是「把展示值设为默认」（幂等）。
                let sel = st
                    .catalog_draft
                    .default_model_sel
                    .clone()
                    .or_else(|| {
                        st.catalog
                            .default_selection()
                            .map(|(p, m)| format!("{p}/{m}"))
                    })
                    .or_else(|| {
                        st.catalog
                            .first_enabled_selection()
                            .map(|(p, m)| format!("{p}/{m}"))
                    });
                let Some(sel) = sel else {
                    self.toast(NoticeLevel::Warn, "目录为空：先新增 provider 与模型");
                    return;
                };
                let Some((provider_id, model_id)) = sel.split_once('/') else {
                    return;
                };
                self.apply_default_model(provider_id.to_owned(), model_id.to_owned());
            }
            settings::FieldId::AddModelApply => {
                let Some(provider_id) = st.catalog_draft.add_model_target(&st.catalog) else {
                    self.toast(NoticeLevel::Warn, "目录为空：先保存一个 provider");
                    return;
                };
                let model_id = st.catalog_draft.add_model_id.trim().to_string();
                if model_id.is_empty() {
                    self.toast(NoticeLevel::Warn, "模型 ID 不能为空（先在「模型 ID」行回车输入）");
                    return;
                }
                let context = st
                    .catalog_draft
                    .add_model_context
                    // 缺省分母对齐 lts `qaqh-profile::default_context_window`（383k）。
                    .unwrap_or(383_000)
                    .min(u32::MAX as u64) as u32;
                let max_tokens = st
                    .catalog_draft
                    .add_model_max_tokens
                    .unwrap_or(8_192)
                    .min(u32::MAX as u64) as u32;
                self.apply_add_model(provider_id, model_id, context, max_tokens);
            }
            settings::FieldId::NewProviderApply => {
                let id = st.catalog_draft.new_provider_id.trim().to_string();
                if id.is_empty() {
                    self.toast(NoticeLevel::Warn, "provider ID 不能为空");
                    return;
                }
                let name = {
                    let n = st.catalog_draft.new_provider_name.trim();
                    if n.is_empty() { id.clone() } else { n.to_string() }
                };
                let base_url = st.catalog_draft.new_provider_base_url.trim().to_string();
                if base_url.is_empty() {
                    self.toast(NoticeLevel::Warn, "Base URL 不能为空");
                    return;
                }
                let wire = st
                    .catalog_draft
                    .new_provider_wire
                    .clone()
                    .unwrap_or_else(|| "chat".into());
                let credential = st
                    .catalog_draft
                    .new_provider_credential
                    .clone()
                    .unwrap_or_else(|| "api_key".into());
                let api_key = st.catalog_draft.new_provider_api_key.trim().to_string();
                self.apply_new_provider(id, name, base_url, wire, credential, api_key);
            }
            settings::FieldId::DeleteModelApply => {
                let Some(sel) = st
                    .catalog_draft
                    .delete_model_sel
                    .clone()
                    .or_else(|| settings::CatalogDraft::delete_candidates(&st.catalog).first().cloned())
                else {
                    self.toast(NoticeLevel::Warn, "目录为空：没有可删除的模型");
                    return;
                };
                let Some((provider_id, model_id)) = sel.split_once('/') else {
                    return;
                };
                // 默认模型引用预检（electron registry.ts 同款：默认指向的模型不可删）。
                if let Some((dp, dm)) = st.catalog.default_selection()
                    && dp == provider_id
                    && dm == model_id
                {
                    self.toast(
                        NoticeLevel::Warn,
                        format!("{sel} 是全局默认模型：先把默认切到别的模型再删除"),
                    );
                    return;
                }
                self.apply_delete_model(provider_id.to_owned(), model_id.to_owned());
            }
            _ => {}
        }
    }

    /// 端口字段 ←→：候选循环全部在 `SettingsState::cycle` 内消费（目录快照在
    /// state 上）；权限级别的数字快捷键走 App 层按键路径。
    pub(super) fn settings_port_cycle(&mut self, _st: &mut SettingsState, _delta: i32) {}

    // ─────────────── 模型目录写口（五种目录请求都带 expected_revision）───────────────

    /// 目录写口统一出口。
    ///
    /// 请求里已经带好 `expected_revision`（CAS 基线由调用方从目录快照取），这里
    /// 只负责：写成功 → 回读权威配置 → 重拉目录。任何一步失败都原样上抛，
    /// `ConfigWrite` 处理器负责 toast（不吞）。
    pub(super) fn catalog_write(&mut self, request: ConfigRequest, label: &'static str) {
        self.spawn_api(move |api, tx| async move {
            let result = match api.config(request).await {
                Ok(ConfigResponse::Stored) => load_config_dto(&api)
                    .await
                    .map_err(|error| format!("已写入，但配置回读失败（保留草稿）：{error}")),
                Ok(other) => Err(format!("{label} 回执形状不符：{other:?}")),
                Err(error) => Err(error),
            };
            let written = result.is_ok();
            let _ = tx.send(AppMsg::Action(ActionResult::ConfigWrite {
                label,
                result,
            }));
            if !written {
                // 写没落地，目录不会变：不做无意义的回读。
                return;
            }
            // 目录变了：重拉（`ConfigWrite` 处理器对非「设置」标签只补配置，
            // 目录的唯一权威是 `provider_catalog()`）。
            let catalog = api.provider_catalog().await;
            let _ = tx.send(AppMsg::Action(ActionResult::ProviderCatalog(catalog)));
        });
    }

    /// 全局默认模型：`ConfigRequest::SetDefaultModel`（不再依赖 default_profile）。
    pub fn apply_default_model(&mut self, provider_id: String, model_id: String) {
        let request = ConfigRequest::SetDefaultModel {
            selection: crate::protocol::ModelSelection {
                provider_id,
                model_id,
                options: Default::default(),
            },
            expected_revision: self.provider_catalog.revision,
        };
        self.catalog_write(request, "默认模型");
    }

    /// 手动添加/更新模型（v3 已删预置目录，模型定义由用户声明）。
    pub fn apply_add_model(
        &mut self,
        provider_id: String,
        model_id: String,
        context_window: u32,
        max_output_tokens: u32,
    ) {
        let model = qaqh_config::profile::ModelDef {
            enabled: true,
            display_name: Some(model_id.clone()),
            context_window,
            max_output_tokens,
            ..Default::default()
        };
        // 线缆要求 `ModelDef` 载荷自带 `id`（daemon 以它作目录键，见
        // `v3_bridge` 的 `UpsertProviderModel`）。
        let mut payload = match serde_json::to_value(&model) {
            Ok(payload) => payload,
            Err(error) => {
                self.toast(NoticeLevel::Error, format!("模型定义序列化失败：{error}"));
                return;
            }
        };
        let Some(map) = payload.as_object_mut() else {
            self.toast(NoticeLevel::Error, "模型定义不是 JSON 对象".to_string());
            return;
        };
        map.insert("id".into(), serde_json::Value::String(model_id));
        let model = match serde_json::to_string(&payload) {
            Ok(model) => model,
            Err(error) => {
                self.toast(NoticeLevel::Error, format!("模型定义序列化失败：{error}"));
                return;
            }
        };
        let request = ConfigRequest::UpsertProviderModel {
            provider_id,
            model: JsonText::new(model),
            expected_revision: self.provider_catalog.revision,
        };
        self.catalog_write(request, "添加模型");
    }

    /// 新增/更新 provider（BYOK 密钥走 SecretWrite：空 = Keep）。
    pub fn apply_new_provider(
        &mut self,
        id: String,
        name: String,
        base_url: String,
        wire: String,
        credential: String,
        api_key: String,
    ) {
        // wire/credential 是目录字段的**规范名**（词表见 `settings::{WIRE_PROTOCOLS,
        // CREDENTIALS}`）；本地先拦，脏值不发到 daemon。
        if !settings::WIRE_PROTOCOLS.contains(&wire.as_str()) {
            self.toast(NoticeLevel::Error, format!("未知 wire 拼写: {wire:?}"));
            return;
        }
        if !settings::CREDENTIALS.contains(&credential.as_str()) {
            self.toast(NoticeLevel::Error, format!("未知凭据来源: {credential:?}"));
            return;
        }
        // 密钥：空 = Keep（不动已存密钥），非空 = Set（覆盖）。
        // `SecretWrite` 是 `{operation, value}` 的强类型枚举（qaqh-engine 的
        // `ProviderUpsertDto` 字段），明文只在这一条写请求里经过。
        let secret = if api_key.is_empty() {
            serde_json::json!({ "operation": "keep" })
        } else {
            serde_json::json!({ "operation": "set", "value": api_key })
        };
        let payload = serde_json::json!({
            "id": id,
            "name": name,
            "base_url": base_url,
            "wire": wire,
            "credential": credential,
            "headers": {},
            "compat": serde_json::Value::Null,
            "api_key": secret,
        });
        let provider = match serde_json::to_string(&payload) {
            Ok(provider) => provider,
            Err(error) => {
                self.toast(NoticeLevel::Error, format!("provider 序列化失败：{error}"));
                return;
            }
        };
        let request = ConfigRequest::UpsertProvider {
            provider: JsonText::new(provider),
            expected_revision: self.provider_catalog.revision,
        };
        self.catalog_write(request, "保存 provider");
    }

    /// 删除模型（默认引用预检在端口激活处完成）。
    pub fn apply_delete_model(&mut self, provider_id: String, model_id: String) {
        let request = ConfigRequest::DeleteProviderModel {
            provider_id,
            model_id,
            expected_revision: self.provider_catalog.revision,
        };
        self.catalog_write(request, "删除模型");
    }

    pub fn set_permission_level(&mut self, level: u8) {
        // `ConfigDto.permission_level` 是**唯一**入口（值域 1..=4，含
        // `sandbox-run`）：独立写口 `ConfigSetPermissionLevel` 已退役，统一走
        // 全量补丁（与草稿同一条事务 + 同一次 reload 广播）。
        let patch = ConfigPatch {
            permission_level: Some(u64::from(level)),
            ..Default::default()
        };
        let patch = match serde_json::to_string(&patch) {
            Ok(patch) => patch,
            Err(error) => {
                self.toast(NoticeLevel::Error, format!("权限级别序列化失败：{error}"));
                return;
            }
        };
        self.spawn_api(move |api, tx| async move {
            let result = patch_full(&api, JsonText::new(patch), "权限级别").await;
            let _ = tx.send(AppMsg::Action(ActionResult::ConfigWrite {
                label: "权限级别",
                result,
            }));
        });
    }

    pub fn toggle_settings(&mut self) {
        let open = self
            .overlays
            .last()
            .is_some_and(|o| matches!(o, Overlay::Settings(_)));
        if open {
            self.overlays.pop();
        } else {
            if self.config.is_none() {
                self.fetch_config();
            }
            // 目录快照进设置页（模型目录分区的候选来源），同时拉一次最新的
            // ——目录分区是即时写，快照越新，CAS 冲突越少。
            self.fetch_provider_catalog();
            self.overlays.push(Overlay::Settings(SettingsState {
                local_loaded: self.local_config,
                catalog: self.provider_catalog.clone(),
                ..SettingsState::default()
            }));
            self.refresh_settings_account_summary();
            // 账号档：打开设置页就顺手把状态/目录刷一次（本地 daemon，代价可忽略）。
            // 没有这一下，「账号登录」行会一直停在「回车打开账号面板」直到用户点进去。
            let credential = self
                .effective_credential();
            if let Some(kind) = account::AccountKind::from_credential(&credential) {
                self.refresh_account(kind);
            }
        }
    }
}

/// `ConfigRequest::LoadFull` → 权威 [`ConfigDto`]。
///
/// 解析失败**原样上抛**（`ConfigLoaded(Err)` / `ConfigWrite{result: Err}` 都会
/// toast 出来）：配置读模型解析不了就是故障，绝不回落到「空配置」——
/// 空配置会让设置页把每一项都显示成默认值，用户照着改就是把真实配置写坏。
async fn load_config_dto(api: &ApiCtx) -> Result<ConfigDto, String> {
    match api.config(ConfigRequest::LoadFull).await? {
        ConfigResponse::FullDocument { raw } => serde_json::from_str::<ConfigDto>(raw.as_str())
            .map_err(|error| format!("配置文档解析失败：{error}")),
        other => Err(format!("配置回执形状不符：{other:?}")),
    }
}

/// 全量补丁写口：`PatchFull` 生效后**回读**权威文档。
///
/// 回读失败仍然报错（草稿保留），绝不把「写进去了但没读回来」当成功：
/// 前端读模型与磁盘不一致时，用户看到的每一个值都可能是旧的。
async fn patch_full(
    api: &ApiCtx,
    patch: JsonText,
    label: &'static str,
) -> Result<ConfigDto, String> {
    match api.config(ConfigRequest::PatchFull { patch }).await? {
        ConfigResponse::Stored => {}
        other => return Err(format!("{label} 回执形状不符：{other:?}")),
    }
    load_config_dto(api)
        .await
        .map_err(|error| format!("已写入，但配置回读失败（保留草稿）：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn saved_snapshot_clears_draft() {
        let (mut app, _rx) = App::new_for_test();
        let mut st = SettingsState::default();
        st.draft.session_idle_unload_secs = Some(42);
        app.overlays.push(Overlay::Settings(st));
        app.settings_saving = true;
        app.handle(AppMsg::Action(ActionResult::ConfigWrite {
            label: "设置",
            result: Ok(ConfigDto::default()),
        }));
        let Some(Overlay::Settings(st)) = app.overlays.last() else {
            panic!("settings")
        };
        assert!(st.draft.is_empty());
        assert!(!app.settings_saving);
    }

    #[tokio::test]
    async fn failed_settings_readback_keeps_draft() {
        let (mut app, _rx) = App::new_for_test();
        let mut st = SettingsState::default();
        st.draft.session_idle_unload_secs = Some(42);
        app.overlays.push(Overlay::Settings(st));
        app.settings_saving = true;
        app.handle(AppMsg::Action(ActionResult::ConfigWrite {
            label: "设置",
            result: Err("已写入，但配置回读失败（保留草稿）：配置文档解析失败".into()),
        }));
        let Some(Overlay::Settings(st)) = app.overlays.last() else {
            panic!("settings")
        };
        assert_eq!(st.draft.session_idle_unload_secs, Some(42));
        assert!(!app.settings_saving);
    }

    #[tokio::test]
    async fn account_settings_mouse_and_keyboard_keep_the_new_overlay() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let row = settings::ROWS
            .iter()
            .position(|r| r.id == settings::FieldId::Account)
            .unwrap();
        for mouse in [false, true] {
            let (mut app, _rx) = App::new_for_test();
            let st = SettingsState {
                // v3：凭据来源由 provider 目录权威承载（目录默认选择指向账号档）。
                catalog: serde_json::from_value(serde_json::json!({
                    "default_model_selection": {"provider_id": "acct", "model_id": "m1", "options": {}},
                    "providers": {
                        "acct": {"name": "Acct", "base_url": "", "wire": "chat",
                                 "credential": "chatgpt_plan", "models": {}}
                    }
                }))
                .expect("目录 fixture 可解析"),
                focus: row,
                ..SettingsState::default()
            };
            app.overlays.push(Overlay::Settings(st));
            if mouse {
                app.mouse_settings_row(row);
            } else {
                app.handle(AppMsg::Key(KeyEvent::new(
                    KeyCode::Enter,
                    KeyModifiers::NONE,
                )));
            }
            assert!(matches!(
                app.overlays.as_slice(),
                [Overlay::Settings(_), Overlay::Account(_)]
            ));
            app.account_action(account::AccountAction::Close);
            assert!(matches!(
                app.overlays.last(),
                Some(Overlay::Settings(_))
            ), "返回必须回到设置");
        }
    }

    #[tokio::test]
    async fn f10_render_choice_can_be_saved_without_control_comma() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let root = std::env::temp_dir().join(format!("qaqh-f10-{}", uuid::Uuid::new_v4()));
        let (mut app, mut rx) = App::new_for_test();
        app.config = Some(ConfigDto::default());
        app.local_store = Some(crate::local_config::Store::for_test(&root));
        let press =
            |app: &mut App, code| app.handle(AppMsg::Key(KeyEvent::new(code, KeyModifiers::NONE)));
        press(&mut app, KeyCode::F(10));
        let row = settings::ROWS
            .iter()
            .position(|row| row.id == settings::FieldId::PerformanceMode)
            .unwrap();
        for _ in 0..row {
            press(&mut app, KeyCode::Down);
        }
        let Some(Overlay::Settings(st)) = app.overlays.last() else {
            panic!("F10 must open settings")
        };
        assert_eq!(st.row().label, "渲染");
        assert_eq!(st.display(app.config.as_ref(), st.row().id), "动效模式");
        press(&mut app, KeyCode::Right);
        let Some(Overlay::Settings(st)) = app.overlays.last() else {
            panic!("settings")
        };
        assert_eq!(st.display(app.config.as_ref(), st.row().id), "性能模式");
        assert!(st.draft.is_empty());
        press(&mut app, KeyCode::Char('s'));
        assert!(app.local_config.performance_mode);
        press(&mut app, KeyCode::F(10));
        press(&mut app, KeyCode::F(10));
        let Some(Overlay::Settings(st)) = app.overlays.last() else {
            panic!("settings")
        };
        assert_eq!(
            st.display(app.config.as_ref(), settings::FieldId::PerformanceMode),
            "性能模式"
        );
        for _ in 0..row {
            press(&mut app, KeyCode::Down);
        }
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Esc);
        assert!(
            app.local_config.performance_mode,
            "Esc discards the unsaved choice"
        );
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err(), "本地渲染选择不得调用 daemon");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn performance_only_save_is_local_and_sends_no_runtime_message() {
        let root = std::env::temp_dir().join(format!("qaqh-settings-{}", uuid::Uuid::new_v4()));
        let (mut app, mut rx) = App::new_for_test();
        app.local_store = Some(crate::local_config::Store::for_test(&root));
        let mut st = SettingsState {
            focus: settings::ROWS
                .iter()
                .position(|r| r.id == settings::FieldId::PerformanceMode)
                .unwrap(),
            ..SettingsState::default()
        };
        st.cycle(None, 1).unwrap();
        assert!(st.draft.is_empty(), "本地配置不能污染 daemon patch");
        assert!(st.has_changes());
        app.save_settings(&mut st);
        assert!(app.local_config.performance_mode);
        assert!(!app.settings_saving);
        assert!(!st.has_changes());
        assert_eq!(
            app.local_store.as_ref().unwrap().load().unwrap(),
            app.local_config
        );
        tokio::task::yield_now().await;
        assert!(
            rx.try_recv().is_err(),
            "不得发送 PatchFull / LoadFull 请求"
        );
        // 再次保存可以原子替换既有文件。
        st.cycle(None, 1).unwrap();
        app.save_settings(&mut st);
        assert!(!app.local_config.performance_mode);
        assert!(
            !app.local_store
                .as_ref()
                .unwrap()
                .load()
                .unwrap()
                .performance_mode
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn local_save_failure_keeps_draft_and_runtime_mode() {
        let (mut app, mut rx) = App::new_for_test();
        let mut st = SettingsState {
            performance_draft: Some(true),
            ..SettingsState::default()
        };
        app.save_settings(&mut st);
        assert!(!app.local_config.performance_mode);
        assert_eq!(st.performance_draft, Some(true));
        assert!(app.toasts.back().unwrap().text.contains("本地配置保存失败"));
        tokio::task::yield_now().await;
        assert!(rx.try_recv().is_err());
    }
}
