use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

use crate::emis::ScheduleSlot;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default)]
    pub account: AccountConfig,
    #[serde(default)]
    pub accounts: Vec<StoredAccount>,
    #[serde(default)]
    pub monitor: MonitorConfig,
    #[serde(default)]
    pub web: WebConfig,
    #[serde(default)]
    pub schedule: Vec<ScheduleSlot>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StoredAccount {
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub manual_cookie: String,
    #[serde(default)]
    pub monitor_enabled: bool,
    #[serde(default)]
    pub schedule: Vec<ScheduleSlot>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountConfig {
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub password: String,
    #[serde(default)]
    pub manual_cookie: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MonitorConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_poll_interval")]
    pub poll_interval_secs: u64,
    #[serde(default = "default_confirm_delay")]
    pub confirm_delay_secs: u64,
    #[serde(default = "default_device_id")]
    pub device_id: String,
    #[serde(default = "default_concurrency")]
    pub number_concurrency: usize,
    #[serde(default)]
    pub fallback_latitude: Option<f64>,
    #[serde(default)]
    pub fallback_longitude: Option<f64>,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            poll_interval_secs: default_poll_interval(),
            confirm_delay_secs: default_confirm_delay(),
            device_id: default_device_id(),
            number_concurrency: default_concurrency(),
            fallback_latitude: None,
            fallback_longitude: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WebConfig {
    #[serde(default = "default_bind")]
    pub bind: String,
    #[serde(default)]
    pub pin: String,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            bind: default_bind(),
            pin: String::new(),
        }
    }
}

fn default_poll_interval() -> u64 {
    5
}

fn default_confirm_delay() -> u64 {
    3
}

fn default_device_id() -> String {
    "tku-rollcall-rs".to_string()
}

fn default_concurrency() -> usize {
    16
}

fn default_bind() -> String {
    "0.0.0.0:8787".to_string()
}

pub fn load_or_default(path: &Path) -> Result<AppConfig> {
    if !path.exists() {
        return Ok(AppConfig::default());
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read config at {}", path.display()))?;
    let mut cfg: AppConfig = toml::from_str(&raw)
        .with_context(|| format!("failed to parse TOML config at {}", path.display()))?;

    // Migrate legacy single-account [account] + [[schedule]] into [[accounts]]
    if cfg.accounts.is_empty() && !cfg.account.username.trim().is_empty() {
        cfg.accounts.push(StoredAccount {
            username: cfg.account.username.trim().to_string(),
            password: cfg.account.password.clone(),
            manual_cookie: cfg.account.manual_cookie.clone(),
            monitor_enabled: cfg.monitor.enabled,
            schedule: std::mem::take(&mut cfg.schedule),
        });
    }

    Ok(cfg)
}

pub fn save(path: &Path, cfg: &AppConfig) -> Result<()> {
    let raw = toml::to_string_pretty(cfg).context("failed to serialize config to TOML")?;
    fs::write(path, raw).with_context(|| format!("failed to write config to {}", path.display()))?;
    Ok(())
}
