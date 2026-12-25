//! Atomic local config & usage persistence with Windows DPAPI API-key encryption.

use crate::provider::{PROVIDER_PRESETS, ProviderConfig};
use crate::quota::RequestRecord;
use crate::secrets::{protect_secret, unprotect_secret};
use anyhow::Result;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use space_core::elevation::app_data_dir;
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Density {
    Compact,
    #[default]
    Standard,
    Comfortable,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum PromptProfile {
    #[default]
    Balanced,
    Aggressive,
    Developer,
    Custom,
}

impl PromptProfile {
    pub const ALL: [Self; 4] = [
        Self::Balanced,
        Self::Aggressive,
        Self::Developer,
        Self::Custom,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Balanced => "均衡安全",
            Self::Aggressive => "C 盘激进瘦身",
            Self::Developer => "开发者专精",
            Self::Custom => "自定义",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Balanced => {
                "稳妥优先：聚焦可再生临时文件与常规缓存，重要目录与不确定项人工核对。"
            }
            Self::Aggressive => {
                "空间优先：重点识别大体积软件缓存、模型与日志，积极推荐跨盘建软链接（move_junction）。"
            }
            Self::Developer => {
                "保工程环境：保留源码、已装 SDK、WSL 与 Docker 核心数据，聚焦清理冗余构建缓存。"
            }
            Self::Custom => {
                "使用上方自定义的「系统角色与策略」Prompt 覆盖风格（仍自动保留安全红线与 JSON 动作协议）。"
            }
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PromptConfig {
    pub profile: PromptProfile,
    /// 自定义系统提示词；Custom 模式替换默认角色，其余模式作为补充策略。
    pub system_custom: String,
    /// 自定义清理中心「AI 深度体检」提示词；留空则使用默认深度体检指令。
    pub audit_prompt: String,
    /// 长期附带的个人偏好或保留清单。
    pub extra_context: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub drive_alerts: BTreeMap<String, u64>,
    pub planning: Option<PlanningDefaults>,
    pub density: Density,
    pub dark: bool,
    pub share_paths: bool,
    pub preview_first: bool,
    pub protected: Vec<PathBuf>,
    pub ignored: Vec<PathBuf>,
    pub budgets: BTreeMap<String, (f64, f64)>,
    pub tariffs: BTreeMap<String, crate::provider::ModelPricing>,
    pub prompt: PromptConfig,
}

/// Only user-approved structured defaults, never the question or a list of files.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PlanningDefaults {
    pub goal: String,
    pub strategy: usize,
    pub keep_days: u32,
    pub keep_development: bool,
    pub keep_models: bool,
    pub keep_software: Vec<String>,
}

pub fn account(p: &ProviderConfig) -> String {
    format!("{}|{}|{:?}", p.id, p.normalized_base(), p.currency)
}
pub fn tariff(p: &ProviderConfig) -> String {
    format!("{}|{}", account(p), p.model)
}

pub fn overlaps(p: &std::path::Path, blocked: &[PathBuf]) -> bool {
    if blocked.is_empty() {
        return false;
    }
    let norm = |s: &std::path::Path| {
        s.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_lowercase()
            + "\\"
    };
    let p = norm(p);
    blocked.iter().any(|b| {
        let b = norm(b);
        p.starts_with(&b) || b.starts_with(&p)
    })
}

const MAX_STORED_RECORDS: usize = 100;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedConfig {
    #[serde(default)]
    pub prefs: Preferences,
    pub active_preset_idx: usize,
    pub provider: ProviderConfig,
    /// Always stored encrypted via Windows DPAPI (`dpapi:...`).
    pub encrypted_api_key: String,
    pub spent_total: f64,
    pub recent_records: Vec<RequestRecord>,
    #[serde(default)]
    pub panel_widths: Option<(f32, f32)>,
    #[serde(default)]
    pub recent_paths: Vec<PathBuf>,
}

impl Default for PersistedConfig {
    fn default() -> Self {
        let mut provider = ProviderConfig::from_preset(&PROVIDER_PRESETS[0]);
        provider.budget_limit = Some(0.0);
        Self {
            prefs: Default::default(),
            active_preset_idx: 0,
            provider,
            encrypted_api_key: String::new(),
            spent_total: 0.0,
            recent_records: Vec::new(),
            panel_widths: None,
            recent_paths: Vec::new(),
        }
    }
}

impl PersistedConfig {
    fn migrate_provider(&mut self) {
        // Slot 4 was retired. Keep the user's endpoint, credentials, models and ledger.
        if self.provider.id == "siliconflow" {
            let previous = account(&self.provider);
            self.provider.id = "custom".into();
            self.provider.name = "自定义".into();
            self.provider.supports_remote_balance = false;
            let current = account(&self.provider);
            if let Some(budget) = self.prefs.budgets.remove(&previous) {
                self.prefs.budgets.insert(current.clone(), budget);
            }
            let prefix = format!("{previous}|");
            self.prefs.tariffs = std::mem::take(&mut self.prefs.tariffs)
                .into_iter()
                .map(|(id, rate)| {
                    let key = id
                        .strip_prefix(&prefix)
                        .map(|m| format!("{current}|{m}"))
                        .unwrap_or(id);
                    (key, rate)
                })
                .collect();
        }
        if let Some(idx) = PROVIDER_PRESETS
            .iter()
            .position(|p| p.id == self.provider.id)
        {
            self.active_preset_idx = idx;
        }
    }

    pub fn decrypt_api_key(&self) -> String {
        if self.encrypted_api_key.is_empty() {
            return String::new();
        }
        unprotect_secret(&self.encrypted_api_key).unwrap_or_default()
    }

    pub fn set_api_key_plaintext(&mut self, plaintext: &str) -> Result<()> {
        let trimmed = plaintext.trim();
        if trimmed.is_empty() {
            self.encrypted_api_key.clear();
        } else {
            self.encrypted_api_key = protect_secret(trimmed)?;
        }
        Ok(())
    }

    pub fn trim_records(&mut self) {
        if self.recent_records.len() > MAX_STORED_RECORDS {
            let drain_n = self.recent_records.len() - MAX_STORED_RECORDS;
            self.recent_records.drain(0..drain_n);
        }
    }
}

pub fn config_path() -> PathBuf {
    app_data_dir().join("config.json")
}

pub fn load_config() -> PersistedConfig {
    let path = config_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return PersistedConfig::default();
    };
    let mut cfg: PersistedConfig = serde_json::from_str(&raw).unwrap_or_default();
    cfg.migrate_provider();
    cfg
}

pub fn save_config(cfg: &PersistedConfig) -> Result<()> {
    let path = config_path();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("json.tmp");
    let data = serde_json::to_string_pretty(cfg)?;
    fs::write(&tmp, data)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

// Reports contain user paths and questions. Keep them out of the settings JSON.
pub fn write_private(name: &str, data: &impl Serialize) -> Result<()> {
    let root = app_data_dir();
    fs::create_dir_all(&root)?;
    let tmp = root.join(format!("{name}.tmp"));
    let bytes = protect_secret(&serde_json::to_string(data)?)?;
    let mut f = fs::File::create(&tmp)?;
    std::io::Write::write_all(&mut f, bytes.as_bytes())?;
    f.sync_all()?;
    drop(f);
    fs::rename(tmp, root.join(name))?;
    Ok(())
}
pub fn read_private<T: DeserializeOwned>(name: &str) -> Result<T> {
    let text = unprotect_secret(&fs::read_to_string(app_data_dir().join(name))?)?;
    Ok(serde_json::from_str(&text)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retired_preset_keeps_user_settings_and_does_not_enable_legacy_prices() {
        let mut data = serde_json::to_value(PersistedConfig::default()).unwrap();
        data["provider"]["id"] = serde_json::json!("siliconflow");
        data["provider"]["base_url"] = serde_json::json!("https://relay.example/v1");
        data["provider"]["pricing"]
            .as_object_mut()
            .unwrap()
            .remove("enabled");
        data["encrypted_api_key"] = serde_json::json!("encrypted-placeholder");
        let mut cfg: PersistedConfig = serde_json::from_value(data).unwrap();
        cfg.prefs.budgets.insert(account(&cfg.provider), (5., 1.));
        cfg.migrate_provider();
        assert_eq!(cfg.provider.id, "custom");
        assert_eq!(cfg.provider.base_url, "https://relay.example/v1");
        assert_eq!(cfg.encrypted_api_key, "encrypted-placeholder");
        assert_eq!(cfg.prefs.budgets[&account(&cfg.provider)], (5., 1.));
        assert!(!cfg.provider.pricing.enabled);
        assert!(!cfg.provider.supports_remote_balance);
    }
    #[test]
    fn policy_blocks_ancestors_and_children_not_siblings() {
        let protected = [PathBuf::from(r"D:\Data\Archive")];
        for p in ["D:/DATA/archive/logs", "d:/data", "D:/data/archive/"] {
            assert!(overlaps(std::path::Path::new(p), &protected));
        }
        assert!(!overlaps(
            std::path::Path::new("D:/Data/Archive2"),
            &protected
        ));
    }
}
