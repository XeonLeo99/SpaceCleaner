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

#[derive(Clone, Debug)]
pub struct QuotaSnapshot {
    pub currency: Currency,
    pub session_requests: u32,
    pub unpriced_requests: u32,
    pub has_estimated_usage: bool,
    pub session_input_tokens: u64,
    pub session_cache_read_tokens: u64,
    pub session_output_tokens: u64,
    pub session_cost: f64,
    pub is_unlimited: bool,
    pub remaining_amount: Option<f64>,
    pub total_amount: Option<f64>,
    pub remaining_ratio: Option<f32>,
    pub cache_hit_percent: Option<f64>,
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
        let (is_unlimited, remaining_amount, total_amount, source_label) = match &self.source {
            QuotaSource::RemoteBalance {
                remaining, total, ..
            } => (false, Some(*remaining), *total, "上次查询余额"),
            QuotaSource::LocalBudget {
                total_budget,
                spent_total,
            } => {
                if *total_budget <= 0.0 {
                    (true, None, None, "无上限")
                } else {
                    (
                        false,
                        Some((*total_budget - *spent_total).max(0.0)),
                        Some(*total_budget),
                        "本地预算剩余",
                    )
                }
            }
            QuotaSource::Unconfigured => (true, None, None, "无上限"),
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

        QuotaSnapshot {
            currency: self.currency,
            session_requests: self.session_requests,
            unpriced_requests: self.unpriced_requests,
            has_estimated_usage: self.has_estimated_usage,
            session_input_tokens: self.session_input_tokens,
            session_cache_read_tokens: self.session_cache_read_tokens,
            session_output_tokens: self.session_output_tokens,
            session_cost: self.session_cost,
            is_unlimited,
            remaining_amount,
            total_amount,
            remaining_ratio,
            cache_hit_percent,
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
}
