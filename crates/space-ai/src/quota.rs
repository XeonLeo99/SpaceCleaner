use crate::provider::{Currency, ModelPricing};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    /// Non-cached input, excluding both cache reads and writes.
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub estimated: bool,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub ttft_ms: Option<u64>,
    pub duration_ms: Option<u64>,
}

impl TokenUsage {
    pub fn total_input(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }
    pub fn total_tokens(&self) -> u64 {
        self.total_input().saturating_add(self.output_tokens)
    }

    pub fn cache_hit_percent(&self) -> Option<f64> {
        let total_in = self.total_input();
        if total_in == 0 {
            return None;
        }
        Some((self.cache_read_tokens as f64 / total_in as f64) * 100.0)
    }

    pub fn decode_tps(&self) -> Option<f64> {
        let dur = self.duration_ms?;
        let decode_ms = dur.saturating_sub(self.ttft_ms.unwrap_or(0));
        if decode_ms == 0 || self.output_tokens == 0 {
            return None;
        }
        Some(self.output_tokens as f64 / (decode_ms as f64 / 1000.0))
    }

    pub fn estimate_cost(&self, pricing: &ModelPricing) -> Option<f64> {
        if !pricing.enabled || self.estimated || self.cache_write_tokens > 0 {
            return None;
        }
        const MILLION: f64 = 1_000_000.0;
        Some(
            (self.input_tokens as f64 / MILLION) * pricing.input_per_million
                + (self.cache_read_tokens as f64 / MILLION) * pricing.cache_read_per_million
                + (self.output_tokens as f64 / MILLION) * pricing.output_per_million,
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestRecord {
    pub timestamp_secs: i64,
    pub provider_id: String,
    pub model: String,
    pub label: String,
    pub usage: TokenUsage,
    pub estimated_cost: Option<f64>,
    pub currency: Currency,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum QuotaSource {
    /// Last balance returned by the provider, independent of local estimates.
    RemoteBalance {
        remaining: f64,
        total: Option<f64>,
        refreshed_at_secs: i64,
    },
    /// User-defined local budget (`total_budget <= 0.0` means unlimited).
    LocalBudget {
        total_budget: f64,
        spent_total: f64,
    },
    Unconfigured,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum UsageRange {
    #[default]
    Session,
    Last24Hours,
    Last7Days,
    All,
}

impl UsageRange {
    pub const ALL: &'static [Self] =
        &[Self::Session, Self::Last24Hours, Self::Last7Days, Self::All];

    pub fn label(self) -> &'static str {
        match self {
            Self::Session => "本次会话",
            Self::Last24Hours => "近 24 小时",
            Self::Last7Days => "近 7 天",
            Self::All => "全部记录",
        }
    }

    pub fn includes(self, timestamp_secs: i64, now_secs: i64) -> bool {
        match self {
            Self::Session | Self::All => true,
            Self::Last24Hours => timestamp_secs >= now_secs.saturating_sub(86_400),
            Self::Last7Days => timestamp_secs >= now_secs.saturating_sub(7 * 86_400),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ModelUsageStat {
    pub model: String,
    pub requests: u32,
    pub unpriced_requests: u32,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub cache_hit_percent: Option<f64>,
    pub avg_ttft_ms: Option<u64>,
    pub avg_decode_tps: Option<f64>,
    pub peak_decode_tps: Option<f64>,
    pub cost: f64,
    pub currency: Option<Currency>,
}

#[derive(Clone, Debug, Default)]
pub struct UsageAnalytics {
    pub requests: u32,
    pub unpriced_requests: u32,
    pub has_estimated: bool,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cache_hit_percent: Option<f64>,
    pub avg_ttft_ms: Option<u64>,
    pub avg_decode_tps: Option<f64>,
    pub peak_decode_tps: Option<f64>,
    pub cost_by_currency: Vec<(Currency, f64)>,
    pub by_model: Vec<ModelUsageStat>,
}

impl UsageAnalytics {
    pub fn total_input(&self) -> u64 {
        self.input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens)
    }

    pub fn total_tokens(&self) -> u64 {
        self.total_input().saturating_add(self.output_tokens)
    }

    pub fn summarize(records: &[RequestRecord], now_secs: i64, range: UsageRange) -> Self {
        let mut out = Self::default();
        let mut ttft_sum = 0u128;
        let mut ttft_cnt = 0u64;
        let mut tps_sum = 0f64;
        let mut tps_cnt = 0u64;
        let mut cny_cost = 0f64;
        let mut has_cny = false;
        let mut usd_cost = 0f64;
        let mut has_usd = false;

        struct ModelAcc {
            requests: u32,
            unpriced: u32,
            input: u64,
            cache_read: u64,
            cache_write: u64,
            output: u64,
            reasoning: u64,
            ttft_sum: u128,
            ttft_cnt: u64,
            tps_sum: f64,
            tps_cnt: u64,
            peak_tps: Option<f64>,
            cost: f64,
            currency: Option<Currency>,
            mixed_currency: bool,
        }
        let mut models = std::collections::BTreeMap::<String, ModelAcc>::new();

        for rec in records
            .iter()
            .filter(|r| range.includes(r.timestamp_secs, now_secs))
        {
            out.requests = out.requests.saturating_add(1);
            out.has_estimated |= rec.usage.estimated;
            out.input_tokens = out.input_tokens.saturating_add(rec.usage.input_tokens);
            out.cache_read_tokens = out
                .cache_read_tokens
                .saturating_add(rec.usage.cache_read_tokens);
            out.cache_write_tokens = out
                .cache_write_tokens
                .saturating_add(rec.usage.cache_write_tokens);
            out.output_tokens = out.output_tokens.saturating_add(rec.usage.output_tokens);
            out.reasoning_tokens = out
                .reasoning_tokens
                .saturating_add(rec.usage.reasoning_tokens);

            if let Some(ttft) = rec.usage.ttft_ms.filter(|&v| v > 0) {
                ttft_sum += u128::from(ttft);
                ttft_cnt += 1;
            }
            let decode_tps = rec.usage.decode_tps();
            if let Some(tps) = decode_tps {
                tps_sum += tps;
                tps_cnt += 1;
                out.peak_decode_tps = Some(out.peak_decode_tps.map_or(tps, |p| p.max(tps)));
            }
            if let Some(cost) = rec.estimated_cost {
                match rec.currency {
                    Currency::Cny => {
                        cny_cost += cost;
                        has_cny = true;
                    }
                    Currency::Usd => {
                        usd_cost += cost;
                        has_usd = true;
                    }
                }
            } else {
                out.unpriced_requests = out.unpriced_requests.saturating_add(1);
            }

            let entry = models.entry(rec.model.clone()).or_insert_with(|| ModelAcc {
                requests: 0,
                unpriced: 0,
                input: 0,
                cache_read: 0,
                cache_write: 0,
                output: 0,
                reasoning: 0,
                ttft_sum: 0,
                ttft_cnt: 0,
                tps_sum: 0.0,
                tps_cnt: 0,
                peak_tps: None,
                cost: 0.0,
                currency: None,
                mixed_currency: false,
            });
            entry.requests = entry.requests.saturating_add(1);
            entry.input = entry.input.saturating_add(rec.usage.input_tokens);
            entry.cache_read = entry.cache_read.saturating_add(rec.usage.cache_read_tokens);
            entry.cache_write = entry
                .cache_write
                .saturating_add(rec.usage.cache_write_tokens);
            entry.output = entry.output.saturating_add(rec.usage.output_tokens);
            entry.reasoning = entry.reasoning.saturating_add(rec.usage.reasoning_tokens);
            if let Some(ttft) = rec.usage.ttft_ms.filter(|&v| v > 0) {
                entry.ttft_sum += u128::from(ttft);
                entry.ttft_cnt += 1;
            }
            if let Some(tps) = decode_tps {
                entry.tps_sum += tps;
                entry.tps_cnt += 1;
                entry.peak_tps = Some(entry.peak_tps.map_or(tps, |p| p.max(tps)));
            }
            if let Some(cost) = rec.estimated_cost {
                if entry.currency.is_some_and(|c| c != rec.currency) {
                    entry.mixed_currency = true;
                } else {
                    entry.currency = Some(rec.currency);
                    entry.cost += cost;
                }
            } else {
                entry.unpriced = entry.unpriced.saturating_add(1);
            }
        }

        let total_in = out.total_input();
        if total_in > 0 {
            out.cache_hit_percent = Some((out.cache_read_tokens as f64 / total_in as f64) * 100.0);
        }
        if ttft_cnt > 0 {
            out.avg_ttft_ms = Some((ttft_sum / u128::from(ttft_cnt)) as u64);
        }
        if tps_cnt > 0 {
            out.avg_decode_tps = Some(tps_sum / tps_cnt as f64);
        }
        if has_cny {
            out.cost_by_currency.push((Currency::Cny, cny_cost));
        }
        if has_usd {
            out.cost_by_currency.push((Currency::Usd, usd_cost));
        }

        out.by_model = models
            .into_iter()
            .map(|(model, m)| {
                let m_in = m
                    .input
                    .saturating_add(m.cache_read)
                    .saturating_add(m.cache_write);
                let total_tokens = m_in.saturating_add(m.output);
                ModelUsageStat {
                    model,
                    requests: m.requests,
                    unpriced_requests: m.unpriced,
                    input_tokens: m.input,
                    cache_read_tokens: m.cache_read,
                    output_tokens: m.output,
                    reasoning_tokens: m.reasoning,
                    total_tokens,
                    cache_hit_percent: (m_in > 0)
                        .then(|| (m.cache_read as f64 / m_in as f64) * 100.0),
                    avg_ttft_ms: (m.ttft_cnt > 0)
                        .then(|| (m.ttft_sum / u128::from(m.ttft_cnt)) as u64),
                    avg_decode_tps: (m.tps_cnt > 0).then(|| m.tps_sum / m.tps_cnt as f64),
                    peak_decode_tps: m.peak_tps,
                    cost: if m.mixed_currency { 0.0 } else { m.cost },
                    currency: if m.mixed_currency { None } else { m.currency },
                }
            })
            .collect();
        out.by_model
            .sort_by(|a, b| b.total_tokens.cmp(&a.total_tokens));
        out
    }
}

#[derive(Clone, Debug)]
pub struct QuotaSnapshot {
    pub currency: Currency,
    pub session_requests: u32,
    pub unpriced_requests: u32,
    pub has_estimated_usage: bool,
    pub session_input_tokens: u64,
    pub session_cache_read_tokens: u64,
    pub session_output_tokens: u64,
    pub session_reasoning_tokens: u64,
    pub session_cost: f64,
    pub is_unlimited: bool,
    pub remaining_amount: Option<f64>,
    pub total_amount: Option<f64>,
    pub remaining_ratio: Option<f32>,
    pub cache_hit_percent: Option<f64>,
    pub avg_decode_tps: Option<f64>,
    pub refreshed_at_secs: Option<i64>,
    pub source_label: &'static str,
}

impl QuotaSnapshot {
    pub fn format_session_cost(&self) -> String {
        if self.session_requests == 0 || self.session_requests == self.unpriced_requests {
            return "未估价".into();
        }
        let prefix = if self.unpriced_requests > 0 {
            "部分估算"
        } else {
            "估算"
        };
        format!(
            "{prefix} {}{:.6}",
            self.currency.symbol(),
            self.session_cost
        )
    }

    pub fn format_remaining(&self) -> String {
        if self.is_unlimited {
            return "无限".to_string();
        }
        match self.remaining_amount {
            Some(rem) => format!("{}{:.2}", self.currency.symbol(), rem.max(0.0)),
            None => "无限".to_string(),
        }
    }

    pub fn format_session_tokens(&self) -> String {
        let tokens = format_tokens(
            self.session_input_tokens
                .saturating_add(self.session_output_tokens),
        );
        if self.has_estimated_usage {
            format!("约 {tokens}")
        } else {
            tokens
        }
    }
}

pub fn format_tokens(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M tok", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K tok", n as f64 / 1_000.0)
    } else {
        format!("{n} tok")
    }
}

pub struct QuotaTracker {
    currency: Currency,
    source: QuotaSource,
    records: Vec<RequestRecord>,
    session_requests: u32,
    unpriced_requests: u32,
    has_estimated_usage: bool,
    session_input_tokens: u64,
    session_cache_read_tokens: u64,
    session_output_tokens: u64,
    session_cost: f64,
}

impl QuotaTracker {
    pub fn new(currency: Currency, source: QuotaSource) -> Self {
        Self {
            currency,
            source,
            records: Vec::new(),
            session_requests: 0,
            unpriced_requests: 0,
            has_estimated_usage: false,
            session_input_tokens: 0,
            session_cache_read_tokens: 0,
            session_output_tokens: 0,
            session_cost: 0.0,
        }
    }

    pub fn set_local_budget(&mut self, total_budget: f64, spent_total: f64) {
        self.source = QuotaSource::LocalBudget {
            total_budget: total_budget.max(0.0),
            spent_total: spent_total.max(0.0),
        };
    }

    pub fn update_remote_balance(
        &mut self,
        remaining: f64,
        total: Option<f64>,
        refreshed_at_secs: i64,
    ) {
        self.source = QuotaSource::RemoteBalance {
            remaining: remaining.max(0.0),
            total: total.map(|t| t.max(0.0)),
            refreshed_at_secs,
        };
    }

    pub fn record_request(
        &mut self,
        provider_id: impl Into<String>,
        model: impl Into<String>,
        label: impl Into<String>,
        usage: TokenUsage,
        pricing: &ModelPricing,
        timestamp_secs: i64,
    ) -> Option<f64> {
        let cost = usage.estimate_cost(pricing);
        self.session_requests = self.session_requests.saturating_add(1);
        self.has_estimated_usage |= usage.estimated;
        self.session_input_tokens = self
            .session_input_tokens
            .saturating_add(usage.total_input());
        self.session_cache_read_tokens = self
            .session_cache_read_tokens
            .saturating_add(usage.cache_read_tokens);
        self.session_output_tokens = self
            .session_output_tokens
            .saturating_add(usage.output_tokens);
        if let Some(amount) = cost {
            self.session_cost += amount;
            if let QuotaSource::LocalBudget { spent_total, .. } = &mut self.source {
                *spent_total += amount;
            }
        } else {
            self.unpriced_requests += 1;
        }

        self.records.push(RequestRecord {
            timestamp_secs,
            provider_id: provider_id.into(),
            model: model.into(),
            label: label.into(),
            usage,
            estimated_cost: cost,
            currency: self.currency,
        });
        cost
    }

    pub fn records(&self) -> &[RequestRecord] {
        &self.records
    }

    pub fn snapshot(&self) -> QuotaSnapshot {
        let (is_unlimited, remaining_amount, total_amount, refreshed_at_secs, source_label) =
            match &self.source {
                QuotaSource::RemoteBalance {
                    remaining,
                    total,
                    refreshed_at_secs,
                } => (
                    false,
                    Some(*remaining),
                    *total,
                    Some(*refreshed_at_secs),
                    "上次查询余额",
                ),
                QuotaSource::LocalBudget {
                    total_budget,
                    spent_total,
                } => {
                    if *total_budget <= 0.0 {
                        (true, None, None, None, "无上限")
                    } else {
                        (
                            false,
                            Some((*total_budget - *spent_total).max(0.0)),
                            Some(*total_budget),
                            None,
                            "本地预算剩余",
                        )
                    }
                }
                QuotaSource::Unconfigured => (true, None, None, None, "无上限"),
            };

        let remaining_ratio = if is_unlimited {
            Some(1.0)
        } else {
            match (remaining_amount, total_amount) {
                (Some(rem), Some(tot)) if tot > 0.0 => Some((rem / tot).clamp(0.0, 1.0) as f32),
                (Some(rem), None) if rem > 0.0 => Some(1.0),
                _ => None,
            }
        };

        let total_in = self.session_input_tokens;
        let cache_hit_percent = if total_in > 0 {
            Some((self.session_cache_read_tokens as f64 / total_in as f64) * 100.0)
        } else {
            None
        };
        let session_reasoning_tokens: u64 =
            self.records.iter().map(|r| r.usage.reasoning_tokens).sum();
        let (tps_sum, tps_cnt) = self
            .records
            .iter()
            .filter_map(|r| r.usage.decode_tps())
            .fold((0.0f64, 0u64), |(sum, cnt), v| (sum + v, cnt + 1));

        QuotaSnapshot {
            currency: self.currency,
            session_requests: self.session_requests,
            unpriced_requests: self.unpriced_requests,
            has_estimated_usage: self.has_estimated_usage,
            session_input_tokens: self.session_input_tokens,
            session_cache_read_tokens: self.session_cache_read_tokens,
            session_output_tokens: self.session_output_tokens,
            session_reasoning_tokens,
            session_cost: self.session_cost,
            is_unlimited,
            remaining_amount,
            total_amount,
            remaining_ratio,
            cache_hit_percent,
            avg_decode_tps: (tps_cnt > 0).then(|| tps_sum / tps_cnt as f64),
            refreshed_at_secs,
            source_label,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_never_change_remote_balance_or_charge_missing_usage() {
        let mut q = QuotaTracker::new(Currency::Usd, QuotaSource::Unconfigured);
        q.update_remote_balance(10., Some(20.), 1);
        let mut u = TokenUsage {
            input_tokens: 100000,
            cache_read_tokens: 50000,
            output_tokens: 30000,
            ..Default::default()
        };
        assert_eq!(
            q.record_request("relay", "a", "test", u, &ModelPricing::default(), 2),
            None
        );
        let rate = ModelPricing::parse(["2", "5", ""]).unwrap();
        assert!((q.record_request("relay", "b", "test", u, &rate, 3).unwrap() - 0.45).abs() < 1e-9);
        u.estimated = true;
        assert_eq!(q.record_request("relay", "b", "test", u, &rate, 4), None);
        let snap = q.snapshot();
        assert_eq!(snap.remaining_amount, Some(10.));
        assert_eq!(snap.unpriced_requests, 2);
        assert_eq!(snap.session_input_tokens, 450000);
        assert_eq!(snap.session_cache_read_tokens, 150000);
    }

    #[test]
    fn quota_tracker_supports_unlimited_zero_and_budget_deduction() {
        let unlimited = QuotaTracker::new(
            Currency::Cny,
            QuotaSource::LocalBudget {
                total_budget: 0.0,
                spent_total: 0.0,
            },
        );
        let usnap = unlimited.snapshot();
        assert!(usnap.is_unlimited);
        assert_eq!(usnap.format_remaining(), "无限");

        let mut tracker = QuotaTracker::new(
            Currency::Cny,
            QuotaSource::LocalBudget {
                total_budget: 50.0,
                spent_total: 10.0,
            },
        );
        let pricing = ModelPricing {
            enabled: true,
            input_per_million: 2.0,
            cache_read_per_million: 0.2,
            output_per_million: 8.0,
        };
        let usage = TokenUsage {
            input_tokens: 50_000,
            cache_read_tokens: 150_000,
            output_tokens: 10_000,
            reasoning_tokens: 2_000,
            ttft_ms: Some(400),
            duration_ms: Some(2_400),
            ..Default::default()
        };
        let cost = tracker.record_request(
            "deepseek",
            "deepseek-chat",
            "全盘诊断",
            usage,
            &pricing,
            100,
        );
        assert!((cost.unwrap() - 0.21).abs() < 1e-6);

        let snap = tracker.snapshot();
        assert!(!snap.is_unlimited);
        assert_eq!(snap.session_requests, 1);
        assert!((snap.session_cost - 0.21).abs() < 1e-6);
        assert!((snap.remaining_amount.unwrap() - 39.79).abs() < 1e-6);
        assert!((snap.cache_hit_percent.unwrap() - 75.0).abs() < 1e-6);
    }

    #[test]
    fn analytics_summarizes_models_cache_hit_speed_and_time_ranges() {
        let now = 1_000_000;
        let rec =
            |ts: i64, model: &str, inp: u64, cache: u64, out: u64, cost: f64, cur: Currency| {
                RequestRecord {
                    timestamp_secs: ts,
                    provider_id: "p".into(),
                    model: model.into(),
                    label: "诊断".into(),
                    usage: TokenUsage {
                        input_tokens: inp,
                        cache_read_tokens: cache,
                        output_tokens: out,
                        ttft_ms: Some(500),
                        duration_ms: Some(2500),
                        ..Default::default()
                    },
                    estimated_cost: Some(cost),
                    currency: cur,
                }
            };
        let records = vec![
            rec(
                now - 9 * 86_400,
                "old-model",
                1000,
                0,
                200,
                0.05,
                Currency::Usd,
            ),
            rec(
                now - 2 * 3_600,
                "deepseek-chat",
                200,
                800,
                100,
                0.01,
                Currency::Cny,
            ),
            rec(
                now - 60,
                "deepseek-chat",
                100,
                900,
                200,
                0.02,
                Currency::Cny,
            ),
        ];

        let day = UsageAnalytics::summarize(&records, now, UsageRange::Last24Hours);
        assert_eq!(day.requests, 2);
        assert_eq!(day.by_model.len(), 1);
        assert_eq!(day.by_model[0].model, "deepseek-chat");
        assert!((day.cache_hit_percent.unwrap() - 85.0).abs() < 1e-6);
        assert_eq!(day.avg_ttft_ms, Some(500));
        assert!((day.avg_decode_tps.unwrap() - 75.0).abs() < 1e-6);
        assert!((day.peak_decode_tps.unwrap() - 100.0).abs() < 1e-6);

        let all = UsageAnalytics::summarize(&records, now, UsageRange::All);
        assert_eq!(all.requests, 3);
        assert_eq!(all.cost_by_currency.len(), 2);
    }
}
