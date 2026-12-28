//! 会话上下文占用与请求缓存命中遥测（严格区分「单次请求上下文」与「回合累加用量」）。
//!
//! - 当前上下文占用与最近请求缓存命中：仅接受单次模型请求口径（实时 `ContextUsageObserved`
//!   或带有单轮 `usage` 的助手块），**严禁**回退读取回合累加和 `TurnSummary.usage`（否则在
//!   多轮工具调用后遇到 HTTP 429/取消等无正文 `Answer` 块终局时，会显示 N 轮累加和爆表）。
//! - 本会话累计命中：统计每次上报过缓存统计的单次请求；快照冷加载时对缺失块级用量的历史回合
//!   才按 `TurnSummary.usage` 补全累计分子/分母。

use std::collections::HashSet;

use qaqh_config_schema::profile::ProfilesDocument;
use qaqh_protocol::{BlockKind, BlockView, SessionSummary, TurnId, TurnSummary, UsageInfo};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheHitStats {
    pub hit_tokens: u64,
    pub total_tokens: u64,
    pub hit_pct: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionTelemetry {
    pub used_tokens: u64,
    pub context_window: Option<u32>,
    pub used_pct: Option<u8>,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub latest_cache: Option<CacheHitStats>,
    pub cumulative_cache: Option<CacheHitStats>,
    pub usage_requests: usize,
}

/// 增量遥测状态（O(1) 驻留，不受时间线滑窗裁剪影响）。
#[derive(Clone, Debug, Default)]
pub struct TelemetryState {
    /// 最近一次单轮请求上报的 `(model, UsageInfo)`。
    latest_request: Option<(Option<String>, UsageInfo)>,
    /// 本会话已观测到实时 `ContextUsageObserved` 事件（避免与 `TimelineAppended` 重复计账）。
    has_live_stream: bool,
    /// 快照基线期已通过块级 `usage` 计入的回合集合（用于无实时流时的 `TurnFinished` 补全）。
    turns_with_block_usage: HashSet<TurnId>,
    usage_requests: usize,
    cum_hit: u64,
    cum_total: u64,
}

impl TelemetryState {
    /// 快照重灌或时间线回滚后从权威窗口重建基线（`latest_request` 只读块级单轮口径，绝不读 `turn.usage`）。
    pub fn reset_from_snapshot(&mut self, entries: &[BlockView], turns: &[TurnSummary]) {
        self.latest_request = entries.iter().rev().find_map(|entry| match entry {
            BlockView {
                kind: BlockKind::Answer | BlockKind::Reasoning,
                model,
                usage: Some(usage),
                ..
            } => Some((model.clone(), usage.clone())),
            _ => None,
        });
        self.has_live_stream = false;
        self.turns_with_block_usage.clear();
        self.usage_requests = 0;
        self.cum_hit = 0;
        self.cum_total = 0;

        for entry in entries {
            if let BlockView {
                turn_id: Some(turn_id),
                kind: BlockKind::Answer | BlockKind::Reasoning,
                usage: Some(usage),
                ..
            } = entry
            {
                self.turns_with_block_usage.insert(turn_id.clone());
                self.accumulate_stats(usage);
            }
        }
        for turn in turns {
            if !self.turns_with_block_usage.contains(&turn.turn_id)
                && let Some(usage) = &turn.usage
            {
                self.accumulate_stats(usage);
            }
        }
    }

    /// 实时收到后端每轮单次请求用量观测（含纯工具调用无文本轮）。
    pub fn observe_request(&mut self, model: String, usage: UsageInfo) {
        self.has_live_stream = true;
        let model = (!model.is_empty()).then_some(model);
        self.latest_request = Some((model, usage.clone()));
        self.accumulate_stats(&usage);
    }

    /// 收到新落库助手块：仅在未启用实时 `ContextUsageObserved` 流时兜底消费（如合成单测/旧流）。
    pub fn observe_block(&mut self, block: &BlockView) {
        let BlockView {
            turn_id: Some(turn_id),
            kind: BlockKind::Answer | BlockKind::Reasoning,
            model,
            usage: Some(usage),
            ..
        } = block
        else {
            return;
        };
        if self.has_live_stream {
            return;
        }
        self.latest_request = Some((model.clone(), usage.clone()));
        self.turns_with_block_usage.insert(turn_id.clone());
        self.accumulate_stats(usage);
    }

    /// 回合终态到达：仅在无实时流且本回合没有任何块级用量时，把回合汇总计入累计缓存命中（绝不污染 `latest_request`）。
    pub fn note_turn_finished(&mut self, turn_id: &TurnId, usage: &UsageInfo) {
        if self.has_live_stream || self.turns_with_block_usage.contains(turn_id) {
            return;
        }
        self.accumulate_stats(usage);
    }

    /// 计算用于底栏展示的只读遥测快照。
    pub fn snapshot(
        &self,
        catalog: Option<&ProfilesDocument>,
        settings: Option<&SessionSummary>,
    ) -> Option<SessionTelemetry> {
        let (latest_model, latest_usage) = self.latest_request.as_ref()?;
        let context_window = resolve_context_window(catalog, settings, latest_model.as_deref());
        let used_tokens = usage_total_input(latest_usage);
        let used_pct = context_window.filter(|&window| window > 0).map(|window| {
            ((used_tokens as f64 / window as f64) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8
        });
        let latest_cache = usage_cache_stats(latest_usage);
        let cumulative_cache = (self.cum_total > 0).then(|| CacheHitStats {
            hit_tokens: self.cum_hit,
            total_tokens: self.cum_total,
            hit_pct: ((self.cum_hit as f64 / self.cum_total as f64) * 100.0)
                .round()
                .clamp(0.0, 100.0) as u8,
        });

        Some(SessionTelemetry {
            used_tokens,
            context_window,
            used_pct,
            input_tokens: latest_usage.input_tokens,
            output_tokens: latest_usage.output_tokens,
            reasoning_tokens: latest_usage.reasoning_tokens.unwrap_or_default(),
            latest_cache,
            cumulative_cache,
            usage_requests: self.usage_requests,
        })
    }

    fn accumulate_stats(&mut self, usage: &UsageInfo) {
        self.usage_requests += 1;
        if let Some(stats) = usage_cache_stats(usage) {
            self.cum_hit = self.cum_hit.saturating_add(stats.hit_tokens);
            self.cum_total = self.cum_total.saturating_add(stats.total_tokens);
        }
    }
}

fn resolve_context_window(
    catalog: Option<&ProfilesDocument>,
    settings: Option<&SessionSummary>,
    latest_model: Option<&str>,
) -> Option<u32> {
    let catalog = catalog?;
    let from_settings = settings
        .and_then(|s| s.model_selection.as_ref())
        .and_then(|sel| {
            catalog
                .providers
                .get(&sel.provider_id)
                .and_then(|provider| provider.models.get(&sel.model_id))
                .map(|model| model.context_window)
        })
        .filter(|&window| window > 0);
    from_settings.or_else(|| {
        let model_id = latest_model.filter(|id| !id.is_empty())?;
        catalog
            .providers
            .values()
            .find_map(|provider| provider.models.get(model_id))
            .map(|model| model.context_window)
            .filter(|&window| window > 0)
    })
}

/// 单次请求输入上下文总量(V3 `UsageInfo.input_tokens` 即权威口径)。
pub fn usage_total_input(usage: &UsageInfo) -> u64 {
    usage.input_tokens
}

/// 缓存命中率统计(仅在服务商明确上报 `cached_input_tokens` 时返回 `Some`,
/// 从而区分「0% 命中」与「未上报」)。
pub fn usage_cache_stats(usage: &UsageInfo) -> Option<CacheHitStats> {
    let hit = usage.cached_input_tokens?;
    let denom = usage.input_tokens;
    if denom == 0 {
        return None;
    }
    let hit_pct = ((hit as f64 / denom as f64) * 100.0)
        .round()
        .clamp(0.0, 100.0) as u8;
    Some(CacheHitStats {
        hit_tokens: hit,
        total_tokens: denom,
        hit_pct,
    })
}

#[cfg(test)]
mod tests {
    use qaqh_protocol::{
        BlockId, BlockKind, BlockView, ContentRef, TurnId, TurnSummary, TurnTerminal, UsageInfo,
    };

    use super::{CacheHitStats, TelemetryState, usage_cache_stats, usage_total_input};

    fn block_with_usage(
        id: &str,
        turn: &str,
        kind: BlockKind,
        usage: Option<UsageInfo>,
    ) -> BlockView {
        BlockView {
            block_id: BlockId::new(id).expect("block id"),
            turn_id: Some(TurnId::new(turn).expect("turn id")),
            ord: 1,
            kind,
            content: ContentRef::Inline { text: "ok".into() },
            tool_call_id: None,
            created_at_ms: 0,
            actor: None,
            purpose: None,
            model: Some("ernie-5.5".into()),
            usage,
            generated_ms: None,
            images: Vec::new(),
            attachments: Vec::new(),
            inter_agent: None,
            subagent_terminal: None,
        }
    }

    #[test]
    fn telemetry_usage_input_and_cache_stats_contract() {
        let unreported = UsageInfo {
            input_tokens: 1_200,
            output_tokens: 300,
            cached_input_tokens: None,
            reasoning_tokens: None,
        };
        assert_eq!(usage_total_input(&unreported), 1_200);
        assert_eq!(usage_cache_stats(&unreported), None);

        let zero_hit = UsageInfo {
            input_tokens: 1_000,
            output_tokens: 0,
            cached_input_tokens: Some(0),
            reasoning_tokens: None,
        };
        assert_eq!(usage_total_input(&zero_hit), 1_000);
        assert_eq!(
            usage_cache_stats(&zero_hit),
            Some(CacheHitStats {
                hit_tokens: 0,
                total_tokens: 1_000,
                hit_pct: 0,
            })
        );

        let high_hit = UsageInfo {
            input_tokens: 100_000,
            output_tokens: 0,
            cached_input_tokens: Some(85_000),
            reasoning_tokens: None,
        };
        assert_eq!(usage_total_input(&high_hit), 100_000);
        assert_eq!(
            usage_cache_stats(&high_hit),
            Some(CacheHitStats {
                hit_tokens: 85_000,
                total_tokens: 100_000,
                hit_pct: 85,
            })
        );
    }

    /// 宪法 #12 反证:多轮工具调用后遇到 HTTP 429 (`TurnFinished.usage` 为回合累加 721.4k)，
    /// `used_tokens` 与 `latest_cache` 必须保持最近单轮请求口径 (~60k)，绝不能被回合累加和污染；
    /// 同时每次工具调用后的 `ContextUsageObserved` 必须立即刷新最新值且不与 `TimelineAppended` 重复记账。
    #[test]
    fn tool_rounds_update_live_and_http_429_never_inflates_context_with_accrued_turn_usage() {
        let mut tel = TelemetryState::default();
        let turn_id = TurnId::new("turn_1").expect("turn id");

        // 第 1 轮工具调用 (Reasoning + ToolCall)：立即推送单轮 20k
        let u1 = UsageInfo {
            input_tokens: 20_000,
            output_tokens: 120,
            cached_input_tokens: Some(10_000),
            reasoning_tokens: Some(80),
        };
        tel.observe_request("ernie-5.5".into(), u1.clone());
        // 紧接着同轮 Reasoning 块落库，不得重复计入 usage_requests
        tel.observe_block(&block_with_usage(
            "blk_1",
            "turn_1",
            BlockKind::Reasoning,
            Some(u1),
        ));
        let snap1 = tel.snapshot(None, None).expect("snap1");
        assert_eq!(snap1.used_tokens, 20_000);
        assert_eq!(snap1.latest_cache.as_ref().map(|c| c.hit_pct), Some(50));
        assert_eq!(snap1.usage_requests, 1);

        // 第 2 轮静默工具调用 (无 Reasoning/Answer 块)：仍必须立即更新到 60k / 90%
        let u2 = UsageInfo {
            input_tokens: 60_000,
            output_tokens: 200,
            cached_input_tokens: Some(54_000),
            reasoning_tokens: Some(100),
        };
        tel.observe_request("ernie-5.5".into(), u2);
        let snap2 = tel.snapshot(None, None).expect("snap2");
        assert_eq!(snap2.used_tokens, 60_000);
        assert_eq!(snap2.latest_cache.as_ref().map(|c| c.hit_pct), Some(90));
        assert_eq!(snap2.usage_requests, 2);

        // 第 3 轮触发 HTTP 429，TurnFinished 带着全回合累加 721,352 到来：
        // 当前上下文必须保持 60,000，绝不能变成 721,352！
        let accrued = UsageInfo {
            input_tokens: 721_352,
            output_tokens: 2_784,
            cached_input_tokens: Some(659_968),
            reasoning_tokens: Some(752),
        };
        tel.note_turn_finished(&turn_id, &accrued);
        let snap3 = tel.snapshot(None, None).expect("snap3");
        assert_eq!(snap3.used_tokens, 60_000);
        assert_eq!(snap3.input_tokens, 60_000);
        assert_eq!(
            snap3.latest_cache.as_ref().map(|c| c.hit_tokens),
            Some(54_000)
        );
        assert_eq!(snap3.usage_requests, 2);

        // 历史冷快照重载：即使 blocks 只有 usage=None 且 turns[0].usage=721,352，也不得假报 721,352
        let legacy_blocks = vec![block_with_usage(
            "blk_old",
            "turn_1",
            BlockKind::Reasoning,
            None,
        )];
        let legacy_turns = vec![TurnSummary {
            turn_id,
            input_id: None,
            ordinal: 1,
            phase: None,
            terminal: Some(TurnTerminal::Failed {
                code: "provider_failed".into(),
                message: "HTTP 429".into(),
            }),
            usage: Some(accrued),
            started_at_ms: 0,
        }];
        tel.reset_from_snapshot(&legacy_blocks, &legacy_turns);
        assert!(
            tel.snapshot(None, None).is_none(),
            "缺失单轮块用量时严禁拿回合累加 usage_blob 充当上下文占用"
        );
    }
}
